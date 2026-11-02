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

use crate::compile::{Instr, Op};
use crate::model::{BuildDic, ExecCtx};
use crate::template::Seg;
use crate::value::{Val, Value};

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
}

/// 已编译的原生函数数量。
pub fn compiled_functions() -> usize {
    COMPILED.load(Ordering::Relaxed)
}

/// JIT 编译统计：(已编译函数数, 最近一次编译耗时 ns, 累计编译耗时 ns)。
pub fn compile_stats() -> (usize, u64, u64) {
    (
        COMPILED.load(Ordering::Relaxed),
        LAST_COMPILE_NS.load(Ordering::Relaxed) as u64,
        TOTAL_COMPILE_NS.load(Ordering::Relaxed) as u64,
    )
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
        registry: crate::funcs::generation(),
        dic: ctx.dic.func_generation(),
    }
}

#[derive(Clone, Copy, Debug)]
enum JitCall {
    Int(unsafe extern "C" fn(*const i64, *mut i64) -> i32),
    Float(unsafe extern "C" fn(*const f64, *mut f64) -> i32),
}

#[derive(Debug)]
pub(crate) struct JitFunc {
    call: JitCall,
    params: Vec<usize>,
    version: FuncVersion,
}

impl JitFunc {
    /// 从函数帧读取参数并调用原生代码；任一步不满足（缺参 / 非数字 / 溢出）返回 None。
    fn invoke(&self, funcv: &Val) -> Option<String> {
        match self.call {
            JitCall::Int(f) => {
                let mut args = [0i64; MAX_ARGS];
                for (i, &pi) in self.params.iter().enumerate() {
                    args[i] = value_to_i64(&self.arg(funcv, pi)?)?;
                }
                let mut out = 0i64;
                if unsafe { f(args.as_ptr(), &mut out) } != 0 {
                    return None;
                }
                Some(out.to_string())
            }
            JitCall::Float(f) => {
                let mut args = [0f64; MAX_ARGS];
                for (i, &pi) in self.params.iter().enumerate() {
                    args[i] = crate::expr::value_to_f64(&self.arg(funcv, pi)?)?;
                }
                let mut out = 0f64;
                if unsafe { f(args.as_ptr(), &mut out) } != 0 {
                    return None;
                }
                Some(crate::util::fmt_float(out))
            }
        }
    }

    /// 读取函数帧里的命名参数。
    fn arg(&self, funcv: &Val, pi: usize) -> Option<Value> {
        let id = crate::runner::param_id(pi);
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
    Expr { ops: Vec<JitOp>, float: bool },
    Call { ops: Vec<JitOp>, float: bool },
}

enum Compile<T> {
    Ready(T),
    Ineligible,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JitOp {
    Const(i64),
    /// 浮点常量（存 IEEE-754 位模式，保持 `Eq` / `Copy`）。
    ConstF(u64),
    Var(usize),
    Add,
    Sub,
    Mul,
    Div,
    Shl,
    Shr,
    Neg,
    /// 常量指数幂 `base ^ e`；变量指数不进入 JIT。
    PowConst(i64),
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

/// 发射一个数值运算（Neg / Add / Sub / Mul / Div / Shl / Shr）。
///
/// 返回值是新的溢出 / 不可继续标志：非零时调用方回退解释器，保证 BigInt 与
/// 除零、位移越界等语义与解释执行完全一致。
fn emit_num_op(
    b: &mut FunctionBuilder,
    stack: &mut Vec<cranelift_codegen::ir::Value>,
    mut overflow: cranelift_codegen::ir::Value,
    op: JitOp,
) -> Option<cranelift_codegen::ir::Value> {
    match op {
        JitOp::Neg => {
            let a = stack.pop()?;
            let zero = b.ins().iconst(types::I64, 0);
            let (res, ov) = b.ins().ssub_overflow(zero, a);
            overflow = b.ins().bor(overflow, ov);
            stack.push(res);
        }
        JitOp::Add | JitOp::Sub | JitOp::Mul => {
            let rhs = stack.pop()?;
            let lhs = stack.pop()?;
            let (res, ov) = match op {
                JitOp::Add => b.ins().sadd_overflow(lhs, rhs),
                JitOp::Sub => b.ins().ssub_overflow(lhs, rhs),
                _ => b.ins().smul_overflow(lhs, rhs),
            };
            overflow = b.ins().bor(overflow, ov);
            stack.push(res);
        }
        JitOp::Div => {
            // 与 count 一致：除零得 0；欧几里得除法（余数恒非负）。
            let rhs = stack.pop()?;
            let lhs = stack.pop()?;
            let zero = b.ins().iconst(types::I64, 0);
            let one = b.ins().iconst(types::I64, 1);
            let minus_one = b.ins().iconst(types::I64, -1);
            let min = b.ins().iconst(types::I64, i64::MIN);
            let b_zero = b.ins().icmp(IntCC::Equal, rhs, zero);
            let a_min = b.ins().icmp(IntCC::Equal, lhs, min);
            let b_minus_one = b.ins().icmp(IntCC::Equal, rhs, minus_one);
            let div_ovf = b.ins().band(a_min, b_minus_one);
            // 除零与 MIN/-1 都换成安全除数 1，避免原生除法陷阱。
            let safe_when_ovf = b.ins().select(div_ovf, one, rhs);
            let safe = b.ins().select(b_zero, one, safe_when_ovf);
            let q0 = b.ins().sdiv(lhs, safe);
            let r = b.ins().srem(lhs, safe);
            let r_neg = b.ins().icmp(IntCC::SignedLessThan, r, zero);
            let b_neg = b.ins().icmp(IntCC::SignedLessThan, safe, zero);
            let inc = b.ins().select(b_neg, one, minus_one);
            let adj = b.ins().select(r_neg, inc, zero);
            let q1 = b.ins().iadd(q0, adj);
            let res = b.ins().select(b_zero, zero, q1);
            overflow = b.ins().bor(overflow, div_ovf);
            stack.push(res);
        }
        JitOp::Shl => {
            // 位移位数必须是 0..64；左移溢出时回退解释器（BigInt 语义）。
            let rhs = stack.pop()?;
            let lhs = stack.pop()?;
            let zero = b.ins().iconst(types::I64, 0);
            let c63 = b.ins().iconst(types::I64, 63);
            let n_neg = b.ins().icmp(IntCC::SignedLessThan, rhs, zero);
            let n_big = b.ins().icmp(IntCC::SignedGreaterThan, rhs, c63);
            let bad = b.ins().bor(n_neg, n_big);
            let n_safe = b.ins().select(bad, zero, rhs);
            let shifted = b.ins().ishl(lhs, n_safe);
            let back = b.ins().sshr(shifted, n_safe);
            let lost = b.ins().icmp(IntCC::NotEqual, back, lhs);
            let fail = b.ins().bor(bad, lost);
            let res = b.ins().select(bad, zero, shifted);
            overflow = b.ins().bor(overflow, fail);
            stack.push(res);
        }
        JitOp::Shr => {
            // 0..64 正常算术右移；更大的位移按符号饱和到 -1 / 0；
            // 负位移或超过 u32 上限时回退解释器。
            let rhs = stack.pop()?;
            let lhs = stack.pop()?;
            let zero = b.ins().iconst(types::I64, 0);
            let minus_one = b.ins().iconst(types::I64, -1);
            let c63 = b.ins().iconst(types::I64, 63);
            let c_u32max = b.ins().iconst(types::I64, u32::MAX as i64);
            let n_neg = b.ins().icmp(IntCC::SignedLessThan, rhs, zero);
            let n_huge = b.ins().icmp(IntCC::SignedGreaterThan, rhs, c_u32max);
            let bad = b.ins().bor(n_neg, n_huge);
            let sat = b.ins().icmp(IntCC::SignedGreaterThan, rhs, c63);
            let clamp = b.ins().bor(n_neg, sat);
            let n_safe = b.ins().select(clamp, zero, rhs);
            let raw = b.ins().sshr(lhs, n_safe);
            let a_neg = b.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let fill = b.ins().select(a_neg, minus_one, zero);
            let res = b.ins().select(sat, fill, raw);
            overflow = b.ins().bor(overflow, bad);
            stack.push(res);
        }
        JitOp::PowConst(e) => {
            // 与 `checked_pow` 等价：小指数展开乘法；大指数只有 0 / ±1 能存活。
            let base = stack.pop()?;
            let one = b.ins().iconst(types::I64, 1);
            if e == 0 {
                stack.push(one);
            } else if e <= 63 {
                let mut acc = one;
                for _ in 0..e {
                    let (res, ov) = b.ins().smul_overflow(acc, base);
                    overflow = b.ins().bor(overflow, ov);
                    acc = res;
                }
                stack.push(acc);
            } else {
                let zero = b.ins().iconst(types::I64, 0);
                let minus_one = b.ins().iconst(types::I64, -1);
                let is_zero = b.ins().icmp(IntCC::Equal, base, zero);
                let is_minus_one = b.ins().icmp(IntCC::Equal, base, minus_one);
                let big_pos = b.ins().icmp(IntCC::SignedGreaterThan, base, one);
                let big_neg = b.ins().icmp(IntCC::SignedLessThan, base, minus_one);
                let too_big = b.ins().bor(big_pos, big_neg);
                let minus_val = if e % 2 == 0 { one } else { minus_one };
                let unit = b.ins().select(is_minus_one, minus_val, one);
                let res = b.ins().select(is_zero, zero, unit);
                // |base| >= 2 且指数 > 63 时 checked_pow 必定溢出，交回解释器。
                overflow = b.ins().bor(overflow, too_big);
                stack.push(res);
            }
        }
        _ => return None,
    }
    Some(overflow)
}

pub(crate) struct JitProgram {
    pub vars: Vec<u32>,
    pub ops: Vec<JitOp>,
    pub float: bool,
}

struct NumericProgram {
    vars: Vec<u32>,
    ops: Vec<JitOp>,
    float: bool,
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

/// 编译一个「参数 → 结果」的纯数值函数。
fn compile_num(
    ctx: &ExecCtx,
    ops: &[JitOp],
    argc: usize,
    budget: &JitBudget,
) -> Compile<unsafe extern "C" fn(*const i64, *mut i64) -> i32> {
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
    let name = format!("nebula_jit_num_{}", eng.next);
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
        let mut overflow = b.ins().iconst(types::I8, 0);
        for op in ops {
            match *op {
                JitOp::Const(n) => {
                    let v = b.ins().iconst(types::I64, n);
                    stack.push(v);
                }
                JitOp::Var(i) => {
                    if i >= argc {
                        return ineligible();
                    }
                    let v = b
                        .ins()
                        .load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                    stack.push(v);
                }
                other => match emit_num_op(&mut b, &mut stack, overflow, other) {
                    Some(ov) => overflow = ov,
                    None => return ineligible(),
                },
            }
        }
        let Some(result) = stack.pop() else {
            return ineligible();
        };
        b.ins().store(MemFlagsData::new(), result, out_ptr, 0);
        let status = b.ins().uextend(types::I32, overflow);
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
        std::mem::transmute::<*const u8, unsafe extern "C" fn(*const i64, *mut i64) -> i32>(ptr)
    })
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

/// 编译循环：整数域走溢出回退，浮点域直接返回结果。
fn compile_loop_native(ctx: &ExecCtx, kind: &LoopKind, budget: &JitBudget) -> Compile<JitLoopFunc> {
    if matches!(
        kind,
        LoopKind::Expr { float: true, .. } | LoopKind::Call { float: true, .. }
    ) {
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
        let (next, next_ov) = match kind {
            LoopKind::Int { v_type, arg } => {
                let c = b.ins().iconst(types::I64, *arg);
                let (res, ov1) = match *v_type {
                    1 => b.ins().ssub_overflow(acc, c),
                    7 => b.ins().smul_overflow(acc, c),
                    _ => b.ins().sadd_overflow(acc, c),
                };
                (res, b.ins().bor(ov, ov1))
            }
            LoopKind::Expr { ops, .. } | LoopKind::Call { ops, .. } => {
                let mut stack: Vec<cranelift_codegen::ir::Value> = Vec::with_capacity(8);
                let mut ov_acc = ov;
                for op in ops {
                    match *op {
                        JitOp::Const(k) => stack.push(b.ins().iconst(types::I64, k)),
                        JitOp::Var(0) => stack.push(acc),
                        JitOp::Var(_) => return ineligible(),
                        other => match emit_num_op(&mut b, &mut stack, ov_acc, other) {
                            Some(ov1) => ov_acc = ov1,
                            None => return ineligible(),
                        },
                    }
                }
                let Some(v) = stack.pop() else {
                    return ineligible();
                };
                (v, ov_acc)
            }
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
        let limit = b.ins().f64const(9223372036854775808.0);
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
        return code.invoke(funcv);
    }
    let n = state.calls.fetch_add(1, Ordering::Relaxed);
    if n == u32::MAX {
        let _ = state.code.set(None);
        return None;
    }
    let n = n + 1;
    if n < HOT_CALLS || n < state.retry_at.load(Ordering::Relaxed) {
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
    code.invoke(funcv)
}

/// 判断词条正文是否可 JIT 为纯数值函数，并编译。
fn compile_numeric_func(
    ctx: &ExecCtx,
    entry: &Arc<BuildDic>,
    env: Arc<crate::lower::FoldEnv>,
) -> Compile<JitFunc> {
    let Some(prog) = numeric_program(entry, env) else {
        return ineligible();
    };

    let mut param_ids = Vec::with_capacity(MAX_ARGS);
    for i in 1..=MAX_ARGS {
        let id = crate::runner::param_id(i);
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
    let NumericProgram { vars, ops, float } = prog;
    let ops: Vec<JitOp> = ops
        .into_iter()
        .map(|op| match op {
            JitOp::Var(idx) => JitOp::Var(*map.get(&vars[idx]).unwrap()),
            other => other,
        })
        .collect();
    let call = if float {
        let f = match compile_num_float(ctx, &ops, params.len(), &ctx.dic.jit_budget) {
            Compile::Ready(f) => f,
            Compile::Ineligible => return Compile::Ineligible,
            Compile::Skipped => return Compile::Skipped,
        };
        JitCall::Float(f)
    } else {
        let f = match compile_num(ctx, &ops, params.len(), &ctx.dic.jit_budget) {
            Compile::Ready(f) => f,
            Compile::Ineligible => return Compile::Ineligible,
            Compile::Skipped => return Compile::Skipped,
        };
        JitCall::Int(f)
    };
    Compile::Ready(JitFunc {
        call,
        params,
        version: func_version(ctx),
    })
}

/// 提取「纯数值函数」结构：正文恰好 r:[表达式] + %r%。
fn numeric_program(
    entry: &Arc<BuildDic>,
    env: Arc<crate::lower::FoldEnv>,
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
        float: prog.float,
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
                    crate::interp::put_var_slot(ctx, code.target_id, Value::Int(acc));
                }
                LoopKind::Expr { .. } | LoopKind::Call { .. } => {
                    crate::interp::put_var_slot(ctx, code.target_id, Value::Str(acc.to_string()));
                }
            }
        }
        JitLoopFunc::Float(f) => {
            let Some(init) = crate::expr::value_to_f64(&init_v) else {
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
            crate::interp::put_var_slot(
                ctx,
                code.target_id,
                Value::Str(crate::util::fmt_float(acc)),
            );
        }
    }
    if code.loop_var_id != 0 {
        // 循环变量按 let 语义写在循环自有的块级作用域内，不能落到模块 / 外层帧。
        ctx.val.scope.set_int_id(code.loop_var_id, total);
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
        LoopKind::Expr {
            ops: prog.ops,
            float: prog.float,
        }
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
        if crate::funcs::has_func(name) {
            return None;
        }
        let callee = crate::interp::resolve_local_func(ctx, name, 1)?;
        let rule = if callee.param_rule.is_empty() {
            "0"
        } else {
            callee.param_rule.as_str()
        };
        if let Some(cap) = crate::inputs::rule_max(rule) {
            if 1 > cap {
                return None;
            }
        }
        let prog = numeric_program(&callee, ctx.dic.fold_env())?;
        let p1 = crate::runner::param_id(1);
        if p1 == 0 || prog.vars.len() != 1 || prog.vars[0] != p1 {
            return None;
        }
        LoopKind::Call {
            ops: prog.ops,
            float: prog.float,
        }
    } else {
        return None;
    };
    Some((kind, body.prefix_id, in_.loop_var_id))
}

/// 与 ExprPlan 的 num_from_str 一致的严格整数解析：可选负号 + 十进制数字。
pub(crate) fn value_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Int(n) => Some(*n),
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
