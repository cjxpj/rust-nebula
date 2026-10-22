//! Cranelift JIT：把可证明等价的「纯数值」函数与整数循环编译为原生代码。
//!
//! 设计原则：**只接管可证明等价的路径，其余全部回退解释执行**。
//! - 函数：正文恰好是 `r:[表达式]` + `%r%`，表达式只含参数 / 常量与 `+ - *`、一元负号；
//!   调用时所有被引用参数都能严格解析为 i64 才走原生代码。
//! - 循环：`Op::LoopFast` 的单条整数赋值（`a+:N` 等）或单条只引用自身目标的表达式赋值。
//!
//! 安全边界：
//! - 原生代码只做 i64 运算，溢出通过 `*_overflow` 指令检测，一旦溢出回退解释执行；
//! - JIT 路径不写任何中间变量，函数只在成功返回后写 `G` 中的目标变量，循环只在整段
//!   完成后写回目标与循环变量，因此回退不会重复产生副作用；
//! - 取消 / 超时通过分块执行（[`LOOP_CHUNK`]）在块间检查，保持现有取消语义。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cranelift_codegen::ir::{
    condcodes::IntCC, types, AbiParam, BlockArg, InstBuilder, MemFlagsData, UserFuncName,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, Linkage, Module};

use crate::compile::{Instr, Op};
use crate::model::{BuildDic, ExecCtx};
use crate::template::Seg;
use crate::value::{Val, Value};

/// 单次原生调用最多携带的 i64 实参个数。
pub(crate) const MAX_ARGS: usize = 8;

/// 函数被调用多少次后才尝试编译（摊销编译开销）。
const HOT_CALLS: u32 = 16;

/// 循环至少执行多少次才尝试编译。
const HOT_LOOP: i64 = 32;

/// 每次进入原生循环最多执行的轮数（块间检查取消 / 超时）。
const LOOP_CHUNK: i64 = 1 << 20;

/// 进程内最多编译的原生函数数量（防止长期运行 + 反复重载词库时无界增长）。
const MAX_JIT_FUNCS: u64 = 4096;

/// 每编译一个原生函数计数一次（诊断 / 测试用）。
static COMPILED: AtomicUsize = AtomicUsize::new(0);
/// 最近一次 JIT 编译耗时（纳秒）。
static LAST_COMPILE_NS: AtomicUsize = AtomicUsize::new(0);
/// 累计 JIT 编译耗时（纳秒）。
static TOTAL_COMPILE_NS: AtomicUsize = AtomicUsize::new(0);

/// 已编译的原生函数数量。
pub fn compiled_functions() -> usize {
    COMPILED.load(Ordering::Relaxed)
}

/// JIT 编译统计：`(已编译函数数, 最近一次编译耗时 ns, 累计编译耗时 ns)`。
pub fn compile_stats() -> (usize, u64, u64) {
    (
        COMPILED.load(Ordering::Relaxed),
        LAST_COMPILE_NS.load(Ordering::Relaxed) as u64,
        TOTAL_COMPILE_NS.load(Ordering::Relaxed) as u64,
    )
}

fn record_compile_cost(started: std::time::Instant) {
    let ns = started.elapsed().as_nanos() as usize;
    LAST_COMPILE_NS.store(ns, Ordering::Relaxed);
    TOTAL_COMPILE_NS.fetch_add(ns, Ordering::Relaxed);
    COMPILED.fetch_add(1, Ordering::Relaxed);
}

// ===================== 每个词条的 JIT 状态 =====================

/// 本地函数的 JIT 状态（随词条共享：`BuildDic` 克隆共用同一份）。
#[derive(Default)]
pub struct JitState {
    calls: AtomicU32,
    code: OnceLock<Option<Arc<JitFunc>>>,
}

impl std::fmt::Debug for JitState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JitState")
    }
}

/// 编译后的「纯数值函数」。
#[derive(Debug)]
pub(crate) struct JitFunc {
    /// `extern "C" fn(args: *const i64, out: *mut i64) -> u8`；返回 0 = 成功，1 = 溢出。
    f: unsafe extern "C" fn(*const i64, *mut i64) -> u8,
    /// 表达式引用到的位置参数（1 = `参数1`）。
    params: Vec<usize>,
    /// 结果写回的目标变量槽。
    target_id: u32,
}

impl JitFunc {
    /// 从函数帧读取参数并调用原生代码；任一步不满足（缺参 / 非整数 / 溢出）返回 `None`。
    fn invoke(&self, ctx: &ExecCtx, funcv: &Val) -> Option<String> {
        let mut args = [0i64; MAX_ARGS];
        for (i, &pi) in self.params.iter().enumerate() {
            let id = crate::runner::param_id(pi);
            let v = if id != 0 {
                funcv.get_raw_id(id)
            } else {
                funcv.get_raw(&format!("参数{}", pi))
            };
            args[i] = value_to_i64(&v?)?;
        }
        let mut out = 0i64;
        let status = unsafe { (self.f)(args.as_ptr(), &mut out) };
        if status != 0 {
            return None;
        }
        let s = out.to_string();
        // 与解释器的 `AssignExpr` 一致：结果写实例级表 G（本帧 P 随调用结束丢弃）。
        ctx.val.g.set_id(self.target_id, Value::Str(s.clone()));
        Some(s)
    }
}

// ===================== 每个循环指令的 JIT 状态 =====================

/// 编译后的整数循环。
#[derive(Debug)]
pub(crate) struct JitLoop {
    /// `extern "C" fn(init: i64, n: i64, out: *mut i64) -> u8`；返回 0 = 成功，1 = 溢出。
    f: unsafe extern "C" fn(i64, i64, *mut i64) -> u8,
    kind: LoopKind,
    /// 被赋值变量的槽（P/G 双写）。
    target_id: u32,
    /// 循环变量槽（只写本帧 P，与解释器一致）。
    loop_var_id: u32,
}

#[derive(Debug)]
enum LoopKind {
    /// `a += c` / `a -= c` / `a *= c`（`v_type` 同 `assign_int_fast`）。
    Int { v_type: i8, arg: i64 },
    /// `a:[表达式]`，表达式只引用 `a` 自身。
    Expr { ops: Vec<JitOp> },
    /// `a:$纯数值函数 %a%$`：把被调函数的表达式直接内联进循环。
    /// `callee_target` 为被调函数结果变量的槽（循环结束后写入 G，保持语义）。
    Call {
        ops: Vec<JitOp>,
        callee_target: u32,
    },
}

// ===================== 表达式计划 =====================

/// JIT 可用的表达式操作（后缀序列）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JitOp {
    Const(i64),
    /// 第 n 个参数（函数）或当前累加值（循环，固定为 0）。
    Var(usize),
    Add,
    Sub,
    Mul,
    Neg,
}

/// 一个可 JIT 的表达式：变量表 + 后缀操作序列。
pub(crate) struct JitProgram {
    pub vars: Vec<u32>,
    pub ops: Vec<JitOp>,
}

/// 从函数词条提取出的纯数值程序。
struct NumericProgram {
    /// 结果写回的目标槽。
    target_id: u32,
    /// 表达式引用到的变量槽（`ops` 里的 `Var(i)` 是这里的下标）。
    vars: Vec<u32>,
    ops: Vec<JitOp>,
}

// ===================== Cranelift 模块 =====================

struct Engine {
    module: JITModule,
    next: u64,
}

static ENGINE: OnceLock<Option<Mutex<Engine>>> = OnceLock::new();

fn engine() -> Option<&'static Mutex<Engine>> {
    ENGINE
        .get_or_init(|| {
            let mut flags = settings::builder();
            flags.set("use_colocated_libcalls", "false").ok()?;
            flags.set("is_pic", "false").ok()?;
            let isa = cranelift_native::builder()
                .ok()?
                .finish(settings::Flags::new(flags))
                .ok()?;
            let module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
            Some(Mutex::new(Engine { module, next: 0 }))
        })
        .as_ref()
}

/// 编译一个「参数 → 结果」的纯数值函数。
fn compile_num(ops: &[JitOp], argc: usize) -> Option<unsafe extern "C" fn(*const i64, *mut i64) -> u8> {
    let started = std::time::Instant::now();
    let eng = engine()?;
    let mut eng = eng.lock().ok()?;
    if eng.next >= MAX_JIT_FUNCS {
        return None;
    }
    let cfg = eng.module.target_config();
    let name = format!("nebula_jit_num_{}", eng.next);
    eng.next += 1;

    let mut sig = eng.module.make_signature();
    sig.params.push(AbiParam::new(types::I64)); // args ptr
    sig.params.push(AbiParam::new(types::I64)); // out ptr
    sig.returns.push(AbiParam::new(types::I8));

    let id = eng
        .module
        .declare_function(&name, Linkage::Local, &sig)
        .ok()?;
    let mut ctx = eng.module.make_context();
    ctx.func.signature = sig;
    ctx.func.name = UserFuncName::user(0, id.as_u32());
    {
        let mut fctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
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
                        return None;
                    }
                    let v = b.ins().load(
                        types::I64,
                        MemFlagsData::new(),
                        args_ptr,
                        (i as i32) * 8,
                    );
                    stack.push(v);
                }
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
            }
        }
        let result = stack.pop()?;
        b.ins().store(MemFlagsData::new(), result, out_ptr, 0);
        b.ins().return_(&[overflow]);
        b.seal_all_blocks();
        b.finalize(cfg);
    }
    eng.module.define_function(id, &mut ctx).ok()?;
    eng.module.clear_context(&mut ctx);
    eng.module.finalize_definitions().ok()?;
    let ptr = eng.module.get_finalized_function(id);
    if ptr.is_null() {
        return None;
    }
    record_compile_cost(started);
    Some(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(*const i64, *mut i64) -> u8>(
            ptr,
        )
    })
}

/// 编译一个整数循环：`f(init, n, out) -> overflow`。
fn compile_loop_native(
    kind: &LoopKind,
) -> Option<unsafe extern "C" fn(i64, i64, *mut i64) -> u8> {
    let started = std::time::Instant::now();
    let eng = engine()?;
    let mut eng = eng.lock().ok()?;
    if eng.next >= MAX_JIT_FUNCS {
        return None;
    }
    let cfg = eng.module.target_config();
    let name = format!("nebula_jit_loop_{}", eng.next);
    eng.next += 1;

    let mut sig = eng.module.make_signature();
    sig.params.push(AbiParam::new(types::I64)); // init
    sig.params.push(AbiParam::new(types::I64)); // n
    sig.params.push(AbiParam::new(types::I64)); // out ptr
    sig.returns.push(AbiParam::new(types::I8));

    let id = eng
        .module
        .declare_function(&name, Linkage::Local, &sig)
        .ok()?;
    let mut ctx = eng.module.make_context();
    ctx.func.signature = sig;
    ctx.func.name = UserFuncName::user(0, id.as_u32());
    {
        let mut fctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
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
        b.append_block_param(loop_block, types::I64); // 累加值
        b.append_block_param(loop_block, types::I64); // 已执行轮数
        b.append_block_param(loop_block, types::I8); // 溢出标志
        let done_block = b.create_block();
        b.append_block_param(done_block, types::I64); // 最终值
        b.append_block_param(done_block, types::I8); // 溢出标志

        let has_iter = b.ins().icmp(IntCC::SignedGreaterThan, n, zero_i64);
        let then_args = [
            BlockArg::Value(init),
            BlockArg::Value(zero_i64),
            BlockArg::Value(zero_flag),
        ];
        let else_args = [BlockArg::Value(init), BlockArg::Value(zero_flag)];
        b.ins().brif(
            has_iter,
            loop_block,
            &then_args,
            done_block,
            &else_args,
        );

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
            LoopKind::Expr { ops } | LoopKind::Call { ops, .. } => {
                let mut stack: Vec<cranelift_codegen::ir::Value> = Vec::with_capacity(8);
                let mut ov_acc = ov;
                for op in ops {
                    match *op {
                        JitOp::Const(k) => stack.push(b.ins().iconst(types::I64, k)),
                        JitOp::Var(0) => stack.push(acc),
                        JitOp::Var(_) => return None,
                        JitOp::Neg => {
                            let a = stack.pop()?;
                            let (res, ov1) = b.ins().ssub_overflow(zero_i64, a);
                            ov_acc = b.ins().bor(ov_acc, ov1);
                            stack.push(res);
                        }
                        JitOp::Add | JitOp::Sub | JitOp::Mul => {
                            let rhs = stack.pop()?;
                            let lhs = stack.pop()?;
                            let (res, ov1) = match op {
                                JitOp::Add => b.ins().sadd_overflow(lhs, rhs),
                                JitOp::Sub => b.ins().ssub_overflow(lhs, rhs),
                                _ => b.ins().smul_overflow(lhs, rhs),
                            };
                            ov_acc = b.ins().bor(ov_acc, ov1);
                            stack.push(res);
                        }
                    }
                }
                (stack.pop()?, ov_acc)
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
        b.ins().brif(
            more,
            loop_block,
            &more_then,
            done_block,
            &more_else,
        );

        b.switch_to_block(done_block);
        let (final_v, final_ov) = {
            let p = b.block_params(done_block);
            (p[0], p[1])
        };
        b.ins().store(MemFlagsData::new(), final_v, out_ptr, 0);
        b.ins().return_(&[final_ov]);
        b.seal_all_blocks();
        b.finalize(cfg);
    }
    eng.module.define_function(id, &mut ctx).ok()?;
    eng.module.clear_context(&mut ctx);
    eng.module.finalize_definitions().ok()?;
    let ptr = eng.module.get_finalized_function(id);
    if ptr.is_null() {
        return None;
    }
    record_compile_cost(started);
    Some(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(i64, i64, *mut i64) -> u8>(ptr)
    })
}

// ===================== 函数调用入口 =====================

/// 尝试用 JIT 执行一次本地函数调用；不满足条件时返回 `None`（调用方回退解释执行）。
///
/// `funcv` 已由调用方填好 `参数N`；本函数只读取其中被表达式引用的参数。
pub(crate) fn try_call_func(
    ctx: &ExecCtx,
    entry: &Arc<BuildDic>,
    funcv: &Val,
) -> Option<String> {
    // 沙箱模式下不生成原生代码（不把不可信词库交给代码生成器）。
    if ctx.dic.sandbox || ctx.stop() {
        return None;
    }
    // 库函数有模块作用域 / 自动引入函数有调用方语境，均不接管。
    if entry.owner.is_some() || entry.auto_import || entry.trigger.contains("->") {
        return None;
    }
    let state = &entry.jit;
    let code = match state.code.get() {
        Some(v) => v.clone()?,
        None => {
            let n = state.calls.fetch_add(1, Ordering::Relaxed) + 1;
            if n < HOT_CALLS {
                return None;
            }
            let compiled = compile_numeric_func(entry, ctx.dic.fold_env());
            state.code.get_or_init(|| compiled).clone()?
        }
    };
    code.invoke(ctx, funcv)
}

/// 判断词条正文是否可 JIT 为纯数值函数，并编译。
fn compile_numeric_func(
    entry: &Arc<BuildDic>,
    env: Arc<crate::lower::FoldEnv>,
) -> Option<Arc<JitFunc>> {
    let prog = numeric_program(entry, env)?;
    let target_id = prog.target_id;

    // 把表达式的变量映射到位置参数（参数1..参数8）。
    let mut param_ids = Vec::with_capacity(MAX_ARGS);
    for i in 1..=MAX_ARGS {
        let id = crate::runner::param_id(i);
        if id == 0 {
            return None;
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
            None => return None,
        }
    }
    if params.len() > MAX_ARGS {
        return None;
    }
    let NumericProgram { vars, ops, .. } = prog;
    let ops: Vec<JitOp> = ops
        .into_iter()
        .map(|op| match op {
            JitOp::Var(idx) => JitOp::Var(*map.get(&vars[idx]).unwrap()),
            other => other,
        })
        .collect();
    let f = compile_num(&ops, params.len())?;
    Some(Arc::new(JitFunc {
        f,
        params,
        target_id,
    }))
}

/// 提取「纯数值函数」结构：正文恰好 `r:[表达式]` + `%r%`。
fn numeric_program(entry: &Arc<BuildDic>, env: Arc<crate::lower::FoldEnv>) -> Option<NumericProgram> {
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
    let prog = plan.jit_program()?;
    let lower = output.lower.as_ref()?;
    match lower.segs.as_slice() {
        [Seg::Slot(id)] if *id == target_id => {}
        _ => return None,
    }
    Some(NumericProgram {
        target_id,
        vars: prog.vars,
        ops: prog.ops,
    })
}

// ===================== 循环入口 =====================

/// 尝试用 JIT 执行一条 `Op::LoopFast`；返回 `true` 表示已完整执行（调用方跳过解释路径）。
pub(crate) fn run_loop(ctx: &ExecCtx, in_: &Instr) -> bool {
    // 沙箱 / 已取消时不生成或执行原生代码。
    if ctx.dic.sandbox || ctx.stop() || in_.arg < HOT_LOOP {
        return false;
    }
    let slot = in_
        .jit_loop
        .get_or_init(|| compile_loop(ctx, in_).map(Arc::new));
    let Some(code) = slot.as_ref() else {
        return false;
    };
    // 融合调用循环依赖「非库文件」；同一字节码可能被不同路径的词库实例共享，
    // 故执行前重新校验一次（每次进入循环一次，非每轮）。
    if matches!(code.kind, LoopKind::Call { .. }) && crate::runner::path_maybe_lib(&ctx.val.g) {
        return false;
    }

    let Some(init_v) = ctx.val.get_id(code.target_id) else {
        return false;
    };
    let Some(init) = value_to_i64(&init_v) else {
        return false;
    };

    let total = in_.arg;
    let mut acc = init;
    let mut left = total;
    while left > 0 {
        if ctx.stop() {
            return false;
        }
        let chunk = left.min(LOOP_CHUNK);
        let mut out = 0i64;
        let status = unsafe { (code.f)(acc, chunk, &mut out) };
        if status != 0 {
            return false;
        }
        acc = out;
        left -= chunk;
    }

    // 写回：与 `assign_int_fast` / `assign_expr_fast` / `assign_call_fast` 的类型保持一致。
    match &code.kind {
        LoopKind::Int { .. } => {
            ctx.val.p.set_int_id(code.target_id, acc);
            ctx.val.g.set_int_id(code.target_id, acc);
        }
        LoopKind::Expr { .. } => {
            let s = acc.to_string();
            ctx.val
                .p
                .set_local_id(code.target_id, Value::Str(s.clone()));
            ctx.val.g.set_id(code.target_id, Value::Str(s));
        }
        LoopKind::Call { callee_target, .. } => {
            let s = acc.to_string();
            ctx.val
                .p
                .set_local_id(code.target_id, Value::Str(s.clone()));
            ctx.val.g.set_id(code.target_id, Value::Str(s.clone()));
            // 被调函数的局部帧随调用结束丢弃，只有实例级表里的结果变量需要写回。
            if *callee_target != code.target_id {
                ctx.val.g.set_id(*callee_target, Value::Str(s));
            }
        }
    }
    // 循环变量只写本帧（与 `LoopFast` 的收尾写回一致）。
    ctx.val.p.set_int_id(code.loop_var_id, total);
    true
}

/// 从循环指令提取可 JIT 的形态并编译。
fn compile_loop(ctx: &ExecCtx, in_: &Instr) -> Option<JitLoop> {
    if in_.loop_var_id == 0 || in_.body.len() != 1 {
        return None;
    }
    let body = &in_.body[0];
    let kind = if in_.fast_loop {
        if body.op != Op::Assign
            || body.prefix_id == 0
            || !matches!(body.v_type, 1 | 2 | 7)
        {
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
        let prog = body.expr_plan.as_ref()?.jit_program()?;
        // 只允许表达式引用自身目标（避免每轮读取可能是一次性 / 会被改写的变量）。
        if prog.vars.len() > 1 || prog.vars.first().is_some_and(|&v| v != body.prefix_id) {
            return None;
        }
        LoopKind::Expr { ops: prog.ops }
    } else if body.op == Op::AssignCallFast {
        // 累加循环 + 纯数值函数：把被调函数表达式内联进原生循环。
        let target_id = body.prefix_id;
        // 循环体不得改写循环变量；库内文件有模块作用域写回，暂不接管。
        if target_id == 0
            || !in_.var_safe
            || crate::runner::path_maybe_lib(&ctx.val.g)
        {
            return None;
        }
        let args = body.call_args.as_ref()?;
        // 只接受单实参且实参正好是累加变量本身（`a:$f %a%$`）。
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
        if callee.owner.is_some() || callee.auto_import || callee.trigger.contains("->") {
            return None;
        }
        // 实参个数必须不超过被调函数的参数上限（否则解释器会先报参数错误）。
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
        // 表达式只能引用被调函数的 `参数1`。
        let p1 = crate::runner::param_id(1);
        if p1 == 0 || prog.vars.len() != 1 || prog.vars[0] != p1 {
            return None;
        }
        LoopKind::Call {
            ops: prog.ops,
            callee_target: prog.target_id,
        }
    } else {
        return None;
    };

    let f = compile_loop_native(&kind)?;
    Some(JitLoop {
        f,
        kind,
        target_id: body.prefix_id,
        loop_var_id: in_.loop_var_id,
    })
}

// ===================== 数值工具 =====================

/// 与 `ExprPlan` 的 `num_from_str` 一致的严格整数解析：可选负号 + 十进制数字。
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
