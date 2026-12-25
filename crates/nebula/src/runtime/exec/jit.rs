use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cranelift_codegen::ir::{
    condcodes::{FloatCC, IntCC},
    types, AbiParam, BlockArg, InstBuilder, MemFlagsData, UserFuncName,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, Linkage, Module};

use crate::lang::compile::{Instr, Op};
use crate::runtime::core::model::{BuildDic, ExecCtx};
use crate::runtime::render::template::Seg;
use crate::runtime::core::value::{Val, Value};

pub(crate) const MAX_ARGS: usize = 8;

const HOT_CALLS: u32 = 256;

const HOT_LOOP: i64 = 4096;

const HOT_CALL_LOOP: i64 = 256;

const LOOP_CHUNK: i64 = 1 << 20;

const MAX_JIT_FUNCS: u64 = 1024;

const MAX_PER_DIC: u32 = 128;

const COMPILES_PER_SEC: u32 = 1024;

const SKIP_RETRY_CALLS: u32 = 512;

static ENABLED: AtomicBool = AtomicBool::new(true);

static COMPILED: AtomicUsize = AtomicUsize::new(0);
static LAST_COMPILE_NS: AtomicUsize = AtomicUsize::new(0);
static TOTAL_COMPILE_NS: AtomicUsize = AtomicUsize::new(0);

static SKIPPED_QUOTA: AtomicUsize = AtomicUsize::new(0);
static SKIPPED_CAP: AtomicUsize = AtomicUsize::new(0);
static SKIPPED_BUDGET: AtomicUsize = AtomicUsize::new(0);
static INELIGIBLE: AtomicUsize = AtomicUsize::new(0);
static DEOPTS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, Default)]
pub struct JitStats {
    pub enabled: bool,
    pub compiled: usize,
    pub max_total: u64,
    pub max_per_dic: u32,
    pub last_compile_ns: u64,
    pub total_compile_ns: u64,
    pub skipped_quota: usize,
    pub skipped_cap: usize,
    pub skipped_budget: usize,
    pub ineligible: usize,
    /// 已编译代码因 guard / 范围不符退回解释器的次数。
    pub deopts: usize,
}

/// 读取 JIT 运行指标（已编译数、额度 / 预算放弃次数、开关状态）。
pub fn stats() -> JitStats {
    JitStats {
        enabled: enabled(),
        compiled: COMPILED.load(Ordering::Relaxed),
        max_total: MAX_JIT_FUNCS,
        max_per_dic: MAX_PER_DIC,
        last_compile_ns: LAST_COMPILE_NS.load(Ordering::Relaxed) as u64,
        total_compile_ns: TOTAL_COMPILE_NS.load(Ordering::Relaxed) as u64,
        skipped_quota: SKIPPED_QUOTA.load(Ordering::Relaxed),
        skipped_cap: SKIPPED_CAP.load(Ordering::Relaxed),
        skipped_budget: SKIPPED_BUDGET.load(Ordering::Relaxed),
        ineligible: INELIGIBLE.load(Ordering::Relaxed),
        deopts: DEOPTS.load(Ordering::Relaxed),
    }
}

/// 打开 / 关闭 JIT。关闭后既有原生代码也不再执行（一律回退解释器）， 供不可信执行场景在入口处统一关闭。
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// 当前是否启用 JIT。
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn record_compile_cost(started: Instant) {
    let ns = started.elapsed().as_nanos() as usize;
    LAST_COMPILE_NS.store(ns, Ordering::Relaxed);
    TOTAL_COMPILE_NS.fetch_add(ns, Ordering::Relaxed);
    COMPILED.fetch_add(1, Ordering::Relaxed);
}

#[derive(Default)]
pub struct JitState {
    calls: AtomicU32,
    retry_at: AtomicU32,
    compiling: AtomicBool,
    code: OnceLock<Option<Arc<JitFunc>>>,
}

impl std::fmt::Debug for JitState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JitState")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FuncVersion {
    registry: u64,
    dic: u64,
}

fn func_version(ctx: &ExecCtx) -> FuncVersion {
    FuncVersion {
        registry: crate::runtime::registry::generation(),
        dic: ctx.dic.func_generation(),
    }
}

#[derive(Clone, Copy, Debug)]
enum JitCall {
    Float(unsafe extern "C" fn(*const f64, *mut f64) -> i32),
}

#[derive(Debug)]
pub(crate) struct JitFunc {
    call: JitCall,
    params: Vec<usize>,
    /// 需要确认函数帧 / 包级不存在同名变量的本地槽（避免 JIT 写本地而解释器写外层）。
    locals: Vec<u32>,
    version: FuncVersion,
}

/// 数值是否为可精确往返 f64 的安全整数。
fn is_safe_jit_result(v: f64) -> bool {
    v.is_finite()
        && v.fract() == 0.0
        && v.abs() <= crate::runtime::core::value::number::MAX_SAFE_INT
}

/// 读取 JIT 数值参数：Number 或数字文本必须落在安全整数范围。
fn value_to_jit_f64(v: &Value) -> Option<f64> {
    let n = crate::runtime::core::value::number::as_number_coerced(v)?;
    if !crate::runtime::core::value::number::is_safe_int(&n) {
        return None;
    }
    crate::runtime::core::value::number::to_i64(&n).map(|i| i as f64)
}

impl JitFunc {
    /// 从函数帧读取参数并调用原生代码；任一步不满足（缺参 / 非安全整数 / 溢出）返回 None。
    fn invoke(&self, funcv: &Val) -> Option<String> {
        match self.call {
            JitCall::Float(f) => {
                let mut args = [0f64; MAX_ARGS];
                for (i, &pi) in self.params.iter().enumerate() {
                    args[i] = value_to_jit_f64(&self.arg(funcv, pi)?)?;
                }
                let mut out = 0f64;
                if unsafe { f(args.as_ptr(), &mut out) } != 0 {
                    return None;
                }
                if !is_safe_jit_result(out) {
                    return None;
                }
                crate::runtime::core::value::number::from_f64(out)
                    .map(|n| crate::runtime::core::value::number::fmt(&n))
            }
        }
    }

    /// 读取函数帧里的命名参数。
    fn arg(&self, funcv: &Val, pi: usize) -> Option<Value> {
        let id = crate::runtime::dict::runner::param_id(pi);
        if id != 0 {
            funcv.get_raw_id(id)
        } else {
            funcv.get_raw(&format!("参数{}", pi))
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum JitLoopFunc {
    Int(unsafe extern "C" fn(i64, i64, *mut i64) -> i32),
    Float(unsafe extern "C" fn(f64, i64, *mut f64) -> i32),
}

#[derive(Debug)]
pub(crate) struct JitLoop {
    f: JitLoopFunc,
    kind: LoopKind,
    target_id: u32,
    loop_var_id: u32,
    version: FuncVersion,
}

#[derive(Debug)]
enum LoopKind {
    Int { v_type: i8, arg: i64 },
    Expr { ops: Vec<JitOp> },
    Call { ops: Vec<JitOp> },
}

enum Compile<T> {
    Ready(T),
    Ineligible,
    Skipped,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JitOp {
    /// 浮点常量（存 IEEE-754 位模式，保持 `Eq` / `Copy`）。
    ConstF(u64),
    Var(usize),
    FAdd,
    FSub,
    FMul,
    FDiv,
    FNeg,
}

/// 发射一个浮点运算；返回 false 表示指令不适用于浮点程序。
fn emit_float_op(
    b: &mut FunctionBuilder,
    stack: &mut Vec<cranelift_codegen::ir::Value>,
    op: JitOp,
) -> bool {
    match op {
        JitOp::FNeg => {
            let Some(a) = stack.pop() else {
                return false;
            };
            let v = b.ins().fneg(a);
            stack.push(v);
        }
        JitOp::FAdd | JitOp::FSub | JitOp::FMul | JitOp::FDiv => {
            let Some(rhs) = stack.pop() else {
                return false;
            };
            let Some(lhs) = stack.pop() else {
                return false;
            };
            let v = match op {
                JitOp::FAdd => b.ins().fadd(lhs, rhs),
                JitOp::FSub => b.ins().fsub(lhs, rhs),
                JitOp::FMul => b.ins().fmul(lhs, rhs),
                _ => b.ins().fdiv(lhs, rhs),
            };
            stack.push(v);
        }
        _ => return false,
    }
    true
}

pub(crate) struct JitProgram {
    pub vars: Vec<u32>,
    pub ops: Vec<JitOp>,
}

struct NumericProgram {
    vars: Vec<u32>,
    ops: Vec<JitOp>,
}

#[derive(Debug, Default)]
pub struct JitBudget {
    used: AtomicU32,
}

impl JitBudget {
    /// 本词库已编译的代码块数量。
    pub fn used(&self) -> u32 {
        self.used.load(Ordering::Relaxed)
    }

    /// 是否还有配额（在持有全局编译锁时调用，保证检查与记账串行）。
    fn has_room(&self) -> bool {
        self.used() < MAX_PER_DIC
    }

    fn charge(&self) {
        self.used.fetch_add(1, Ordering::Relaxed);
    }
}

struct Engine {
    module: JITModule,
    next: u64,
    window_start: Instant,
    window_compiles: u32,
}

impl Engine {
    /// 每秒编译预算是否还有余量（跨窗口自动重置）。
    fn budget_ok(&mut self) -> bool {
        if self.window_start.elapsed() >= Duration::from_secs(1) {
            self.window_start = Instant::now();
            self.window_compiles = 0;
        }
        self.window_compiles < COMPILES_PER_SEC
    }

    fn charge(&mut self) {
        self.window_compiles = self.window_compiles.saturating_add(1);
    }
}

static ENGINE: OnceLock<Option<Mutex<Engine>>> = OnceLock::new();

fn engine() -> Option<&'static Mutex<Engine>> {
    ENGINE
        .get_or_init(|| {
            if std::mem::size_of::<usize>() != 8 {
                return None;
            }
            let mut flags = settings::builder();
            flags.set("use_colocated_libcalls", "false").ok()?;
            flags.set("is_pic", "false").ok()?;
            let isa = cranelift_native::builder()
                .ok()?
                .finish(settings::Flags::new(flags))
                .ok()?;
            let module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
            Some(Mutex::new(Engine {
                module,
                next: 0,
                window_start: Instant::now(),
                window_compiles: 0,
            }))
        })
        .as_ref()
}

/// 编译一个「参数 → 结果」的纯浮点函数；浮点没有溢出回退，状态恒为 0。
fn compile_num_float(
    ctx: &ExecCtx,
    ops: &[JitOp],
    argc: usize,
    budget: &JitBudget,
) -> Compile<unsafe extern "C" fn(*const f64, *mut f64) -> i32> {
    let Some(eng) = engine() else {
        return Compile::Skipped;
    };
    let Ok(mut eng) = eng.lock() else {
        return Compile::Skipped;
    };
    if !enabled() || ctx.stop() {
        return Compile::Skipped;
    }
    if eng.next >= MAX_JIT_FUNCS {
        SKIPPED_CAP.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !budget.has_room() {
        SKIPPED_QUOTA.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !eng.budget_ok() {
        SKIPPED_BUDGET.fetch_add(1, Ordering::Relaxed);
        return Compile::Skipped;
    }
    eng.charge();
    let started = Instant::now();
    let cfg = eng.module.target_config();
    let name = format!("nebula_jit_numf_{}", eng.next);
    eng.next += 1;

    let mut sig = eng.module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I32));

    let id = match eng.module.declare_function(&name, Linkage::Local, &sig) {
        Ok(id) => id,
        Err(_) => return ineligible(),
    };
    let mut cctx = eng.module.make_context();
    cctx.func.signature = sig;
    cctx.func.name = UserFuncName::user(0, id.as_u32());
    {
        let mut fctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut cctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let (args_ptr, out_ptr) = {
            let p = b.block_params(entry);
            (p[0], p[1])
        };

        let mut stack: Vec<cranelift_codegen::ir::Value> = Vec::with_capacity(8);
        for op in ops {
            match *op {
                JitOp::ConstF(bits) => {
                    let v = b.ins().f64const(f64::from_bits(bits));
                    stack.push(v);
                }
                JitOp::Var(i) => {
                    if i >= argc {
                        return ineligible();
                    }
                    let v = b
                        .ins()
                        .load(types::F64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                    stack.push(v);
                }
                other => {
                    if !emit_float_op(&mut b, &mut stack, other) {
                        return ineligible();
                    }
                }
            }
        }
        let Some(result) = stack.pop() else {
            return ineligible();
        };
        b.ins().store(MemFlagsData::new(), result, out_ptr, 0);
        let status = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[status]);
        b.seal_all_blocks();
        b.finalize(cfg);
    }
    if eng.module.define_function(id, &mut cctx).is_err() {
        eng.module.clear_context(&mut cctx);
        return ineligible();
    }
    eng.module.clear_context(&mut cctx);
    if eng.module.finalize_definitions().is_err() {
        return ineligible();
    }
    let ptr = eng.module.get_finalized_function(id);
    if ptr.is_null() {
        return ineligible();
    }
    budget.charge();
    record_compile_cost(started);
    Compile::Ready(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(*const f64, *mut f64) -> i32>(ptr)
    })
}

/// MIR 降级出的纯数值 JIT 指令（局部槽在原生代码内用 SSA 值表示）。
#[derive(Clone, Copy, Debug)]
enum MirJitOp {
    ConstF(u64),
    Load(u32),
    Store(u32),
    Neg,
    Add,
    Sub,
    Mul,
    Out(u32),
}

struct MirJitProgram {
    ops: Vec<MirJitOp>,
    /// 按参数位置升序排列的参数槽 ID。
    param_slots: Vec<u32>,
    /// 与 param_slots 对齐的 1-based 参数序号（供 JitFunc::invoke 读取参数N）。
    param_positions: Vec<usize>,
    /// 非参数局部槽 ID（调用前需要确认外层没有同名变量）。
    local_slots: Vec<u32>,
}

fn mir_numeric_program(
    entry: &Arc<BuildDic>,
    env: Arc<crate::lang::lower::FoldEnv>,
) -> Option<MirJitProgram> {
    // 调试器挂载时字节码带调试折叠差异，禁用 MIR JIT，保持原解释路径。
    if crate::toolkit::debug::attached() {
        return None;
    }
    let instrs = entry.compiled_instrs(env);
    let func = crate::runtime::exec::mir::compile_prefix(&instrs)?;
    if !func.complete {
        return None;
    }
    let mut param_map: HashMap<u32, usize> = HashMap::new();
    for i in 1..=MAX_ARGS {
        let id = crate::runtime::dict::runner::param_id(i);
        if id != 0 {
            param_map.insert(id, i);
        }
    }
    let mut ops: Vec<MirJitOp> = Vec::new();
    let mut defined: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut used_params: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut out_slot: Option<u32> = None;
    let mut out_index: Option<usize> = None;

    let check_slot = |id: u32,
                          defined: &std::collections::HashSet<u32>,
                          used: &mut std::collections::BTreeSet<usize>|
     -> bool {
        if let Some(&pos) = param_map.get(&id) {
            used.insert(pos);
            true
        } else {
            defined.contains(&id)
        }
    };

    for op in &func.ops {
        match &op.kind {
            crate::runtime::exec::mir::MirOpKind::Push(c) => {
                let crate::runtime::exec::mir::MirConst::Number(n) = c else {
                    return None;
                };
                let i = crate::runtime::core::value::number::to_safe_i64(n)?;
                ops.push(MirJitOp::ConstF((i as f64).to_bits()));
            }
            crate::runtime::exec::mir::MirOpKind::Load(id) => {
                if !check_slot(*id, &defined, &mut used_params) {
                    return None;
                }
                ops.push(MirJitOp::Load(*id));
            }
            crate::runtime::exec::mir::MirOpKind::UnaryNeg => ops.push(MirJitOp::Neg),
            crate::runtime::exec::mir::MirOpKind::Binary(bin) => {
                ops.push(match bin {
                    crate::runtime::exec::mir::MirBinOp::Add => MirJitOp::Add,
                    crate::runtime::exec::mir::MirBinOp::Sub => MirJitOp::Sub,
                    crate::runtime::exec::mir::MirBinOp::Mul => MirJitOp::Mul,
                    _ => return None,
                });
            }
            crate::runtime::exec::mir::MirOpKind::Store { id } => {
                if *id == 0 || param_map.contains_key(id) {
                    return None;
                }
                defined.insert(*id);
                ops.push(MirJitOp::Store(*id));
            }
            crate::runtime::exec::mir::MirOpKind::CopySlot { .. } => return None,
            crate::runtime::exec::mir::MirOpKind::AssignConst { id, value } => {
                let crate::runtime::exec::mir::MirConst::Number(n) = value else {
                    return None;
                };
                let i = crate::runtime::core::value::number::to_safe_i64(n)?;
                if *id == 0 || param_map.contains_key(id) {
                    return None;
                }
                defined.insert(*id);
                ops.push(MirJitOp::ConstF((i as f64).to_bits()));
                ops.push(MirJitOp::Store(*id));
            }
            crate::runtime::exec::mir::MirOpKind::AssignInt { id, op: bin, arg } => {
                if !defined.contains(id) {
                    return None;
                }
                let arg_i = crate::runtime::core::value::number::to_safe_i64(
                    &bigdecimal::BigDecimal::from(*arg),
                )?;
                let jit_bin = match bin {
                    crate::runtime::exec::mir::MirBinOp::Add => MirJitOp::Add,
                    crate::runtime::exec::mir::MirBinOp::Sub => MirJitOp::Sub,
                    crate::runtime::exec::mir::MirBinOp::Mul => MirJitOp::Mul,
                    _ => return None,
                };
                ops.push(MirJitOp::Load(*id));
                ops.push(MirJitOp::ConstF((arg_i as f64).to_bits()));
                ops.push(jit_bin);
                ops.push(MirJitOp::Store(*id));
            }
            crate::runtime::exec::mir::MirOpKind::OutSlot { id, .. } => {
                if out_slot.is_some() || !defined.contains(id) {
                    return None;
                }
                out_slot = Some(*id);
                out_index = Some(ops.len());
                ops.push(MirJitOp::Out(*id));
            }
        }
    }
    let out_idx = out_index?;
    if out_idx + 1 != ops.len() {
        return None;
    }
    let _ = out_slot?;
    let mut param_slots: Vec<u32> = Vec::new();
    let mut param_positions: Vec<usize> = Vec::new();
    for pos in used_params {
        let Some((&slot, _)) = param_map.iter().find(|(_, &p)| p == pos) else {
            return None;
        };
        param_slots.push(slot);
        param_positions.push(pos);
    }
    let mut local_slots: Vec<u32> = defined
        .into_iter()
        .filter(|id| !param_map.contains_key(id))
        .collect();
    local_slots.sort_unstable();
    Some(MirJitProgram {
        ops,
        param_slots,
        param_positions,
        local_slots,
    })
}

/// 编译 MIR 纯数值函数：参数经 args 指针传入，局部槽为 SSA 值，结果写入 out_ptr。
fn compile_mir_native(
    ctx: &ExecCtx,
    prog: &MirJitProgram,
    budget: &JitBudget,
) -> Compile<unsafe extern "C" fn(*const f64, *mut f64) -> i32> {
    let Some(eng) = engine() else {
        return Compile::Skipped;
    };
    let Ok(mut eng) = eng.lock() else {
        return Compile::Skipped;
    };
    if !enabled() || ctx.stop() {
        return Compile::Skipped;
    }
    if eng.next >= MAX_JIT_FUNCS {
        SKIPPED_CAP.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !budget.has_room() {
        SKIPPED_QUOTA.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !eng.budget_ok() {
        SKIPPED_BUDGET.fetch_add(1, Ordering::Relaxed);
        return Compile::Skipped;
    }
    eng.charge();
    let started = Instant::now();
    let cfg = eng.module.target_config();
    let name = format!("nebula_jit_mirf_{}", eng.next);
    eng.next += 1;

    let mut sig = eng.module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I32));

    let id = match eng.module.declare_function(&name, Linkage::Local, &sig) {
        Ok(id) => id,
        Err(_) => return ineligible(),
    };
    let mut cctx = eng.module.make_context();
    cctx.func.signature = sig;
    cctx.func.name = UserFuncName::user(0, id.as_u32());
    {
        let mut fctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut cctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let (args_ptr, out_ptr) = {
            let p = b.block_params(entry);
            (p[0], p[1])
        };
        let mut env: HashMap<u32, cranelift_codegen::ir::Value> = HashMap::new();
        let mut stack: Vec<cranelift_codegen::ir::Value> = Vec::with_capacity(8);
        let mut out_val: Option<cranelift_codegen::ir::Value> = None;
        for op in &prog.ops {
            match *op {
                MirJitOp::ConstF(bits) => {
                    stack.push(b.ins().f64const(f64::from_bits(bits)));
                }
                MirJitOp::Load(slot) => {
                    if let Some(v) = env.get(&slot) {
                        stack.push(*v);
                    } else if let Some(pos) =
                        prog.param_slots.iter().position(|s| *s == slot)
                    {
                        let v = b.ins().load(
                            types::F64,
                            MemFlagsData::new(),
                            args_ptr,
                            (pos as i32) * 8,
                        );
                        stack.push(v);
                    } else {
                        return ineligible();
                    }
                }
                MirJitOp::Store(slot) => {
                    let Some(v) = stack.pop() else {
                        return ineligible();
                    };
                    env.insert(slot, v);
                }
                MirJitOp::Neg => {
                    let Some(a) = stack.pop() else {
                        return ineligible();
                    };
                    stack.push(b.ins().fneg(a));
                }
                MirJitOp::Add | MirJitOp::Sub | MirJitOp::Mul => {
                    let Some(rhs) = stack.pop() else {
                        return ineligible();
                    };
                    let Some(lhs) = stack.pop() else {
                        return ineligible();
                    };
                    let v = match op {
                        MirJitOp::Add => b.ins().fadd(lhs, rhs),
                        MirJitOp::Sub => b.ins().fsub(lhs, rhs),
                        _ => b.ins().fmul(lhs, rhs),
                    };
                    stack.push(v);
                }
                MirJitOp::Out(slot) => {
                    let v = env.get(&slot).copied().or_else(|| {
                        prog.param_slots
                            .iter()
                            .position(|s| *s == slot)
                            .map(|pos| {
                                b.ins().load(
                                    types::F64,
                                    MemFlagsData::new(),
                                    args_ptr,
                                    (pos as i32) * 8,
                                )
                            })
                    });
                    let Some(v) = v else {
                        return ineligible();
                    };
                    out_val = Some(v);
                }
            }
        }
        let Some(result) = out_val else {
            return ineligible();
        };
        b.ins().store(MemFlagsData::new(), result, out_ptr, 0);
        let status = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[status]);
        b.seal_all_blocks();
        b.finalize(cfg);
    }
    if eng.module.define_function(id, &mut cctx).is_err() {
        eng.module.clear_context(&mut cctx);
        return ineligible();
    }
    eng.module.clear_context(&mut cctx);
    if eng.module.finalize_definitions().is_err() {
        return ineligible();
    }
    let ptr = eng.module.get_finalized_function(id);
    if ptr.is_null() {
        return ineligible();
    }
    budget.charge();
    record_compile_cost(started);
    Compile::Ready(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(*const f64, *mut f64) -> i32>(ptr)
    })
}

/// 编译循环：整数域走溢出回退，浮点域直接返回结果。
fn compile_loop_native(ctx: &ExecCtx, kind: &LoopKind, budget: &JitBudget) -> Compile<JitLoopFunc> {
    if matches!(kind, LoopKind::Expr { .. } | LoopKind::Call { .. }) {
        return compile_loop_float(ctx, kind, budget);
    }
    let Some(eng) = engine() else {
        return Compile::Skipped;
    };
    let Ok(mut eng) = eng.lock() else {
        return Compile::Skipped;
    };
    if !enabled() || ctx.stop() {
        return Compile::Skipped;
    }
    if eng.next >= MAX_JIT_FUNCS {
        SKIPPED_CAP.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !budget.has_room() {
        SKIPPED_QUOTA.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !eng.budget_ok() {
        SKIPPED_BUDGET.fetch_add(1, Ordering::Relaxed);
        return Compile::Skipped;
    }
    eng.charge();
    let started = Instant::now();
    let cfg = eng.module.target_config();
    let name = format!("nebula_jit_loop_{}", eng.next);
    eng.next += 1;

    let mut sig = eng.module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I32));

    let id = match eng.module.declare_function(&name, Linkage::Local, &sig) {
        Ok(id) => id,
        Err(_) => return ineligible(),
    };
    let mut cctx = eng.module.make_context();
    cctx.func.signature = sig;
    cctx.func.name = UserFuncName::user(0, id.as_u32());
    {
        let mut fctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut cctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let (init, n, out_ptr) = {
            let p = b.block_params(entry);
            (p[0], p[1], p[2])
        };
        let zero_i64 = b.ins().iconst(types::I64, 0);
        let zero_flag = b.ins().iconst(types::I8, 0);
        let loop_block = b.create_block();
        b.append_block_param(loop_block, types::I64);
        b.append_block_param(loop_block, types::I64);
        b.append_block_param(loop_block, types::I8);
        let done_block = b.create_block();
        b.append_block_param(done_block, types::I64);
        b.append_block_param(done_block, types::I8);

        let has_iter = b.ins().icmp(IntCC::SignedGreaterThan, n, zero_i64);
        let then_args = [
            BlockArg::Value(init),
            BlockArg::Value(zero_i64),
            BlockArg::Value(zero_flag),
        ];
        let else_args = [BlockArg::Value(init), BlockArg::Value(zero_flag)];
        b.ins()
            .brif(has_iter, loop_block, &then_args, done_block, &else_args);

        b.switch_to_block(loop_block);
        let (acc, i, ov) = {
            let p = b.block_params(loop_block);
            (p[0], p[1], p[2])
        };
        let LoopKind::Int { v_type, arg } = kind else {
            return ineligible();
        };
        let c = b.ins().iconst(types::I64, *arg);
        let (next, next_ov) = {
            let (res, ov1) = match *v_type {
                1 => b.ins().ssub_overflow(acc, c),
                7 => b.ins().smul_overflow(acc, c),
                _ => b.ins().sadd_overflow(acc, c),
            };
            (res, b.ins().bor(ov, ov1))
        };
        let one = b.ins().iconst(types::I64, 1);
        let i2 = b.ins().iadd(i, one);
        let more = b.ins().icmp(IntCC::SignedLessThan, i2, n);
        let more_then = [
            BlockArg::Value(next),
            BlockArg::Value(i2),
            BlockArg::Value(next_ov),
        ];
        let more_else = [BlockArg::Value(next), BlockArg::Value(next_ov)];
        b.ins()
            .brif(more, loop_block, &more_then, done_block, &more_else);

        b.switch_to_block(done_block);
        let (final_v, final_ov) = {
            let p = b.block_params(done_block);
            (p[0], p[1])
        };
        b.ins().store(MemFlagsData::new(), final_v, out_ptr, 0);
        let status = b.ins().uextend(types::I32, final_ov);
        b.ins().return_(&[status]);
        b.seal_all_blocks();
        b.finalize(cfg);
    }
    if eng.module.define_function(id, &mut cctx).is_err() {
        eng.module.clear_context(&mut cctx);
        return ineligible();
    }
    eng.module.clear_context(&mut cctx);
    if eng.module.finalize_definitions().is_err() {
        return ineligible();
    }
    let ptr = eng.module.get_finalized_function(id);
    if ptr.is_null() {
        return ineligible();
    }
    budget.charge();
    record_compile_cost(started);
    Compile::Ready(JitLoopFunc::Int(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(i64, i64, *mut i64) -> i32>(ptr)
    }))
}

/// 编译浮点循环：f(init: f64, n: i64, out: *mut f64) -> 0。
fn compile_loop_float(ctx: &ExecCtx, kind: &LoopKind, budget: &JitBudget) -> Compile<JitLoopFunc> {
    let Some(eng) = engine() else {
        return Compile::Skipped;
    };
    let Ok(mut eng) = eng.lock() else {
        return Compile::Skipped;
    };
    if !enabled() || ctx.stop() {
        return Compile::Skipped;
    }
    if eng.next >= MAX_JIT_FUNCS {
        SKIPPED_CAP.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !budget.has_room() {
        SKIPPED_QUOTA.fetch_add(1, Ordering::Relaxed);
        return Compile::Ineligible;
    }
    if !eng.budget_ok() {
        SKIPPED_BUDGET.fetch_add(1, Ordering::Relaxed);
        return Compile::Skipped;
    }
    let ops = match kind {
        LoopKind::Expr { ops, .. } | LoopKind::Call { ops, .. } => ops,
        LoopKind::Int { .. } => return ineligible(),
    };
    eng.charge();
    let started = Instant::now();
    let cfg = eng.module.target_config();
    let name = format!("nebula_jit_loopf_{}", eng.next);
    eng.next += 1;

    let mut sig = eng.module.make_signature();
    sig.params.push(AbiParam::new(types::F64));
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I32));

    let id = match eng.module.declare_function(&name, Linkage::Local, &sig) {
        Ok(id) => id,
        Err(_) => return ineligible(),
    };
    let mut cctx = eng.module.make_context();
    cctx.func.signature = sig;
    cctx.func.name = UserFuncName::user(0, id.as_u32());
    {
        let mut fctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut cctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let (init, n, out_ptr) = {
            let p = b.block_params(entry);
            (p[0], p[1], p[2])
        };
        let zero_i64 = b.ins().iconst(types::I64, 0);
        let zero_flag = b.ins().iconst(types::I8, 0);
        let one_flag = b.ins().iconst(types::I8, 1);
        let loop_block = b.create_block();
        b.append_block_param(loop_block, types::F64);
        b.append_block_param(loop_block, types::I64);
        let check_block = b.create_block();
        let done_block = b.create_block();
        b.append_block_param(done_block, types::F64);
        b.append_block_param(done_block, types::I8);

        let has_iter = b.ins().icmp(IntCC::SignedGreaterThan, n, zero_i64);
        let then_args = [BlockArg::Value(init), BlockArg::Value(zero_i64)];
        let else_args = [BlockArg::Value(init), BlockArg::Value(zero_flag)];
        b.ins()
            .brif(has_iter, loop_block, &then_args, done_block, &else_args);

        b.switch_to_block(loop_block);
        let (acc, i) = {
            let p = b.block_params(loop_block);
            (p[0], p[1])
        };
        let mut stack: Vec<cranelift_codegen::ir::Value> = Vec::with_capacity(8);
        for op in ops {
            match *op {
                JitOp::ConstF(bits) => stack.push(b.ins().f64const(f64::from_bits(bits))),
                JitOp::Var(0) => stack.push(acc),
                JitOp::Var(_) => return ineligible(),
                other => {
                    if !emit_float_op(&mut b, &mut stack, other) {
                        return ineligible();
                    }
                }
            }
        }
        let Some(next) = stack.pop() else {
            return ineligible();
        };
        // 写回的是格式化文本，下一轮会重新解析：
        // - NaN / Inf 无法解析；
        // - 整数值 |x| >= 2^63 的文本超出 i64，解析失败；
        // - -0 会被格式化成 "-0"，重新解析成整数 0，符号语义改变。
        // 这些情况整体回退解释器，保证语义完全一致。
        let abs = b.ins().fabs(next);
        // 超过安全整数范围后 f64 不再精确，整体回退解释器按 BigDecimal 重算。
        let limit = b.ins().f64const(9007199254740992.0);
        let finite = b.ins().fcmp(FloatCC::LessThan, abs, limit);
        let zero_f = b.ins().f64const(0.0);
        let is_zero = b.ins().fcmp(FloatCC::Equal, next, zero_f);
        let bits = b.ins().bitcast(types::I64, MemFlagsData::new(), next);
        let neg_bit = b.ins().icmp(IntCC::SignedLessThan, bits, zero_i64);
        let neg_zero = b.ins().band(is_zero, neg_bit);
        let not_neg_zero = b.ins().bnot(neg_zero);
        let ok = b.ins().band(finite, not_neg_zero);
        let one = b.ins().iconst(types::I64, 1);
        let i2 = b.ins().iadd(i, one);
        let more = b.ins().icmp(IntCC::SignedLessThan, i2, n);
        b.ins().brif(
            ok,
            check_block,
            &[],
            done_block,
            &[BlockArg::Value(next), BlockArg::Value(one_flag)],
        );

        b.switch_to_block(check_block);
        b.ins().brif(
            more,
            loop_block,
            &[BlockArg::Value(next), BlockArg::Value(i2)],
            done_block,
            &[BlockArg::Value(next), BlockArg::Value(zero_flag)],
        );

        b.switch_to_block(done_block);
        let (final_v, final_flag) = {
            let p = b.block_params(done_block);
            (p[0], p[1])
        };
        b.ins().store(MemFlagsData::new(), final_v, out_ptr, 0);
        let status = b.ins().uextend(types::I32, final_flag);
        b.ins().return_(&[status]);
        b.seal_all_blocks();
        b.finalize(cfg);
    }
    if eng.module.define_function(id, &mut cctx).is_err() {
        eng.module.clear_context(&mut cctx);
        return ineligible();
    }
    eng.module.clear_context(&mut cctx);
    if eng.module.finalize_definitions().is_err() {
        return ineligible();
    }
    let ptr = eng.module.get_finalized_function(id);
    if ptr.is_null() {
        return ineligible();
    }
    budget.charge();
    record_compile_cost(started);
    Compile::Ready(JitLoopFunc::Float(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(f64, i64, *mut f64) -> i32>(ptr)
    }))
}

/// 记为「结构性不可 JIT」并返回对应结果。
fn ineligible<T>() -> Compile<T> {
    INELIGIBLE.fetch_add(1, Ordering::Relaxed);
    Compile::Ineligible
}

/// 收集可写入跨进程画像的热点函数（已编译或调用次数达到阈值）。
pub(crate) fn hot_funcs(v: &crate::runtime::core::model::BuildValue) -> Vec<String> {
    let mut out = Vec::new();
    for list in v.dic_funcs.values() {
        for item in list {
            if item.jit.code.get().is_some()
                || item.jit.calls.load(Ordering::Relaxed) >= HOT_CALLS
            {
                out.push(item.trigger.clone());
            }
        }
    }
    for item in &v.dic {
        if item.jit.code.get().is_some() || item.jit.calls.load(Ordering::Relaxed) >= HOT_CALLS {
            out.push(item.trigger.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// 尝试用 JIT 执行一次本地函数调用；不满足条件时返回 None（调用方回退解释执行）。
pub(crate) fn try_call_func(ctx: &ExecCtx, entry: &Arc<BuildDic>, funcv: &Val) -> Option<String> {
    if !enabled() || ctx.dic.sandboxed() || ctx.stop() {
        return None;
    }
    let state = &entry.jit;
    if let Some(slot) = state.code.get() {
        let code = slot.as_ref()?;
        if code.version != func_version(ctx) {
            return None;
        }
        if !code.locals.is_empty()
            && code
                .locals
                .iter()
                .any(|id| funcv.get_raw_id(*id).is_some() || ctx.val.root().get_raw_id(*id).is_some())
        {
            DEOPTS.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let res = code.invoke(funcv);
        if res.is_none() {
            DEOPTS.fetch_add(1, Ordering::Relaxed);
        }
        return res;
    }
    let n = state.calls.fetch_add(1, Ordering::Relaxed);
    if n == u32::MAX {
        let _ = state.code.set(None);
        return None;
    }
    let n = n + 1;
    // 跨进程画像命中时跳过冷预热阈值，仍受编译预算与守卫约束。
    let threshold = if ctx
        .dic
        .profile
        .hot_funcs
        .iter()
        .any(|name| name == &entry.trigger)
    {
        1
    } else {
        HOT_CALLS
    };
    if n < threshold || n < state.retry_at.load(Ordering::Relaxed) {
        return None;
    }
    if state.compiling.swap(true, Ordering::AcqRel) {
        return None;
    }
    if let Some(slot) = state.code.get() {
        state.compiling.store(false, Ordering::Release);
        return slot.as_ref().and_then(|code| code.invoke(funcv));
    }
    match compile_numeric_func(ctx, entry, ctx.dic.fold_env()) {
        Compile::Ready(code) => {
            let _ = state.code.set(Some(Arc::new(code)));
        }
        Compile::Ineligible => {
            let _ = state.code.set(None);
        }
        Compile::Skipped => {
            state
                .retry_at
                .store(n.saturating_add(SKIP_RETRY_CALLS), Ordering::Relaxed);
        }
    }
    state.compiling.store(false, Ordering::Release);
    let code = state.code.get()?.as_ref()?.clone();
    if !code.locals.is_empty()
        && code
            .locals
            .iter()
            .any(|id| funcv.get_raw_id(*id).is_some() || ctx.val.root().get_raw_id(*id).is_some())
    {
        DEOPTS.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let res = code.invoke(funcv);
    if res.is_none() {
        DEOPTS.fetch_add(1, Ordering::Relaxed);
    }
    res
}

/// 判断词条正文是否可 JIT 为纯数值函数，并编译。
fn compile_numeric_func(
    ctx: &ExecCtx,
    entry: &Arc<BuildDic>,
    env: Arc<crate::lang::lower::FoldEnv>,
) -> Compile<JitFunc> {
    // 优先走 MIR 降级（支持函数内局部变量与多步纯数值计算）。
    if let Some(prog) = mir_numeric_program(entry, env.clone()) {
        return match compile_mir_native(ctx, &prog, &ctx.dic.jit_budget) {
            Compile::Ready(f) => Compile::Ready(JitFunc {
                call: JitCall::Float(f),
                params: prog.param_positions.clone(),
                locals: prog.local_slots.clone(),
                version: func_version(ctx),
            }),
            Compile::Ineligible => Compile::Ineligible,
            Compile::Skipped => Compile::Skipped,
        };
    }
    let Some(prog) = numeric_program(entry, env) else {
        return ineligible();
    };

    let mut param_ids = Vec::with_capacity(MAX_ARGS);
    for i in 1..=MAX_ARGS {
        let id = crate::runtime::dict::runner::param_id(i);
        if id == 0 {
            return ineligible();
        }
        param_ids.push(id);
    }
    let mut params: Vec<usize> = Vec::new();
    let mut map: HashMap<u32, usize> = HashMap::new();
    for &vid in &prog.vars {
        match param_ids.iter().position(|&x| x == vid) {
            Some(pos) => {
                if let std::collections::hash_map::Entry::Vacant(e) = map.entry(vid) {
                    e.insert(params.len());
                    params.push(pos + 1);
                }
            }
            None => return ineligible(),
        }
    }
    if params.len() > MAX_ARGS {
        return ineligible();
    }
    let NumericProgram { vars, ops } = prog;
    let ops: Vec<JitOp> = ops
        .into_iter()
        .map(|op| match op {
            JitOp::Var(idx) => JitOp::Var(*map.get(&vars[idx]).unwrap()),
            other => other,
        })
        .collect();
    let f = match compile_num_float(ctx, &ops, params.len(), &ctx.dic.jit_budget) {
        Compile::Ready(f) => f,
        Compile::Ineligible => return Compile::Ineligible,
        Compile::Skipped => return Compile::Skipped,
    };
    Compile::Ready(JitFunc {
        call: JitCall::Float(f),
        params,
        locals: Vec::new(),
        version: func_version(ctx),
    })
}

/// 提取「纯数值函数」结构：正文恰好 r:[表达式] + %r%。
fn numeric_program(
    entry: &Arc<BuildDic>,
    env: Arc<crate::lang::lower::FoldEnv>,
) -> Option<NumericProgram> {
    let instrs = entry.compiled_instrs(env);
    if instrs.len() != 2 {
        return None;
    }
    let assign = &instrs[0];
    let output = &instrs[1];
    if assign.op != Op::AssignExpr || output.op != Op::OutLower {
        return None;
    }
    let target_id = assign.prefix_id;
    if target_id == 0 {
        return None;
    }
    let plan = assign.expr_plan.as_ref()?;
    let prog = plan.any_jit_program()?;
    let lower = output.lower.as_ref()?;
    match lower.segs.as_slice() {
        [Seg::Slot(id)] if *id == target_id => {}
        _ => return None,
    }
    Some(NumericProgram {
        vars: prog.vars,
        ops: prog.ops,
    })
}

/// 尝试用 JIT 执行一条 Op::LoopFast；返回 true 表示已完整执行（调用方跳过解释路径）。
pub(crate) fn run_loop(ctx: &ExecCtx, in_: &Instr) -> bool {
    if !enabled() || ctx.dic.sandboxed() || ctx.stop() {
        return false;
    }
    let hot = if in_.fast_loop || in_.fast_expr_loop {
        HOT_LOOP
    } else {
        HOT_CALL_LOOP
    };
    if in_.arg < hot {
        return false;
    }
    let slot: &Option<Arc<JitLoop>> = match in_.jit_loop.get() {
        Some(v) => v,
        None => match compile_loop(ctx, in_) {
            Compile::Ready(code) => {
                let _ = in_.jit_loop.set(Some(Arc::new(code)));
                match in_.jit_loop.get() {
                    Some(v) => v,
                    None => return false,
                }
            }
            Compile::Ineligible => {
                let _ = in_.jit_loop.set(None);
                return false;
            }
            Compile::Skipped => return false,
        },
    };
    let Some(code) = slot.as_ref() else {
        return false;
    };
    if code.version != func_version(ctx) {
        return false;
    }

    let Some(init_v) = ctx.val.get_id(code.target_id) else {
        return false;
    };

    let total = in_.arg;
    let mut left = total;
    match code.f {
        JitLoopFunc::Int(f) => {
            let Some(init) = value_to_i64(&init_v) else {
                return false;
            };
            let mut acc = init;
            while left > 0 {
                if ctx.stop() {
                    return false;
                }
                let chunk = left.min(LOOP_CHUNK);
                let mut out = 0i64;
                if unsafe { f(acc, chunk, &mut out) } != 0 {
                    return false;
                }
                acc = out;
                left -= chunk;
            }
            match &code.kind {
                LoopKind::Int { .. } => {
                    crate::runtime::exec::interp::put_var_slot(ctx, code.target_id, Value::number(acc));
                }
                LoopKind::Expr { .. } | LoopKind::Call { .. } => {
                    crate::runtime::exec::interp::put_var_slot(
                        ctx,
                        code.target_id,
                        Value::number(acc),
                    );
                }
            }
        }
        JitLoopFunc::Float(f) => {
            let Some(init) = value_to_jit_f64(&init_v) else {
                return false;
            };
            let mut acc = init;
            while left > 0 {
                if ctx.stop() {
                    return false;
                }
                let chunk = left.min(LOOP_CHUNK);
                let mut out = 0f64;
                if unsafe { f(acc, chunk, &mut out) } != 0 {
                    return false;
                }
                acc = out;
                left -= chunk;
            }
            if !is_safe_jit_result(acc) {
                return false;
            }
            crate::runtime::exec::interp::put_var_slot(
                ctx,
                code.target_id,
                Value::number(acc),
            );
        }
    }
    if code.loop_var_id != 0 {
        // 循环变量按 let 语义写在循环自有的块级作用域内，不能落到模块 / 外层帧。
        // 次数循环从 0 开始，循环结束后的值等于总次数 - 1。
        ctx.val.scope.set_int_id(code.loop_var_id, total - 1);
    }
    true
}

/// 从循环指令提取可 JIT 的形态并编译。
fn compile_loop(ctx: &ExecCtx, in_: &Instr) -> Compile<JitLoop> {
    let Some((kind, target_id, loop_var_id)) = plan_loop(ctx, in_) else {
        return ineligible();
    };
    let f = match compile_loop_native(ctx, &kind, &ctx.dic.jit_budget) {
        Compile::Ready(f) => f,
        Compile::Ineligible => return Compile::Ineligible,
        Compile::Skipped => return Compile::Skipped,
    };
    Compile::Ready(JitLoop {
        f,
        kind,
        target_id,
        loop_var_id,
        version: func_version(ctx),
    })
}

/// 判定循环是否可 JIT，并给出形态 / 目标槽 / 循环变量槽。
fn plan_loop(ctx: &ExecCtx, in_: &Instr) -> Option<(LoopKind, u32, u32)> {
    if in_.loop_var_id == 0 || in_.body.len() != 1 {
        return None;
    }
    let body = &in_.body[0];
    let kind = if in_.fast_loop {
        if body.op != Op::Assign || body.prefix_id == 0 || !matches!(body.v_type, 1 | 2 | 7) {
            return None;
        }
        LoopKind::Int {
            v_type: body.v_type,
            arg: body.fast_int?,
        }
    } else if in_.fast_expr_loop {
        if body.op != Op::AssignExpr || body.prefix_id == 0 {
            return None;
        }
        let prog = body.expr_plan.as_ref()?.any_jit_program()?;
        if prog.vars.len() > 1 || prog.vars.first().is_some_and(|&v| v != body.prefix_id) {
            return None;
        }
        LoopKind::Expr { ops: prog.ops }
    } else if body.op == Op::AssignCallFast {
        let target_id = body.prefix_id;
        if target_id == 0 || !in_.var_safe {
            return None;
        }
        let args = body.call_args.as_ref()?;
        let slots = body.call_arg_slots.as_ref()?;
        if slots.len() != 1 || slots[0] != Some(target_id) {
            return None;
        }
        let name = match &args.list[0] {
            Value::Str(s) => s.as_str(),
            _ => return None,
        };
        if crate::runtime::registry::has_func(name) {
            return None;
        }
        let callee = crate::runtime::exec::interp::resolve_local_func(ctx, name, 1)?;
        let rule = if callee.param_rule.is_empty() {
            "0"
        } else {
            callee.param_rule.as_str()
        };
        if let Some(cap) = crate::runtime::core::inputs::rule_max(rule) {
            if 1 > cap {
                return None;
            }
        }
        let prog = numeric_program(&callee, ctx.dic.fold_env())?;
        let p1 = crate::runtime::dict::runner::param_id(1);
        if p1 == 0 || prog.vars.len() != 1 || prog.vars[0] != p1 {
            return None;
        }
        LoopKind::Call { ops: prog.ops }
    } else {
        return None;
    };
    Some((kind, body.prefix_id, in_.loop_var_id))
}

/// 与 ExprPlan 的 num_from_str 一致的严格整数解析：可选负号 + 十进制数字。
pub(crate) fn value_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => crate::runtime::core::value::number::to_i64_lossy(n),
        Value::Str(s) => {
            let s = s.trim();
            let b = s.as_bytes();
            if b.is_empty() {
                return None;
            }
            let mut i = 0;
            if b[0] == b'-' {
                i = 1;
                if i == b.len() {
                    return None;
                }
            }
            if !b[i].is_ascii_digit() || !b[i..].iter().all(|c| c.is_ascii_digit()) {
                return None;
            }
            s.parse::<i64>().ok()
        }
        _ => None,
    }
}
