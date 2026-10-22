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
//!
//! 资源边界（本模块的三层额度）：
//! - **每词库配额** [`MAX_PER_DIC`]：单个词库最多编译这么多个代码块，超出只禁用该词库；
//! - **进程级硬上限** [`MAX_JIT_FUNCS`]：原生代码内存**有界保留**（从不释放），达到后
//!   全进程不再新增编译；可用 [`stats`] 查看原因分布；
//! - **每秒编译预算** [`COMPILES_PER_SEC`]：防止大量热点词库把 CPU 全花在代码生成上，
//!   超出的编译请求本轮放弃并**稍后重试**（不会被记成「永久不可 JIT」）。
//!
//! 另可用 [`set_enabled`] 在不可信执行（如云工具）前整体关闭 JIT。
//!
//! 失效判定：原生代码记录编译时的「函数表版本」（内置函数注册表代次 + 词库函数表代次）。
//! 运行期 `merge_funcs` / 注入原生函数 / 插件注册内置函数都会推进版本，版本不一致时
//! 直接放弃原生代码、回退解释执行，保证与解释器语义一致。
//!
//! 平台：
//! - 只由桌面宿主（`nebula-host`）启用该特性；wasm / iOS 等无 W^X 可执行内存的目标
//!   **不启用** `jit`，保持纯解释执行。
//! - 原生函数状态位用 C 的 `int`（而非 `u8`），避开 AArch64 上窄返回值的高位 / ABI 差异；
//! - macOS 若以 hardened runtime 签名发布，需 `com.apple.security.cs.allow-jit` 授权。
//!
//! 内存占用（实测自 `cranelift-jit` 的 `SystemMemoryProvider`）：每次
//! `finalize_definitions` 都会关闭当前代码页，因此**每个已编译代码块至少独占一个系统页**
//! （Windows/Linux x64 为 4KB，macOS ARM 为 16KB）。`MAX_JIT_FUNCS` 对应的常驻上限约
//! 4–16MB；代码页**不回收**（函数指针需长期有效），但总量有硬上限，不会随词库重载增长。
//! 同一函数词条只允许一个线程编译（见 [`JitState::compiling`]），避免并发重复生成不可回收的代码块。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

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

/// 函数被调用多少次后才尝试编译（编译成本约 60–160µs，回本点约 134 次调用）。
const HOT_CALLS: u32 = 256;

/// 整数 / 表达式循环至少执行多少次才尝试编译（回本点约 3200 轮）。
const HOT_LOOP: i64 = 4096;

/// 内联调用循环至少执行多少次才尝试编译（每轮节省一次函数调用，回本点约 127 轮）。
const HOT_CALL_LOOP: i64 = 256;

/// 每次进入原生循环最多执行的轮数（块间检查取消 / 超时）。
const LOOP_CHUNK: i64 = 1 << 20;

/// 进程内最多编译的代码块数量（原生代码内存有界保留，防止长期运行无界增长）。
///
/// 每个代码块至少独占一个系统页（`cranelift-jit` 每次 finalize 关闭当前页），
/// 故本上限对应约 4MB（4KB 页）/ 16MB（16KB 页）常驻代码内存。
const MAX_JIT_FUNCS: u64 = 1024;

/// 单个词库最多编译的代码块数量（超出只禁用该词库，不影响其他词库）。
const MAX_PER_DIC: u32 = 128;

/// 每秒最多排入的编译次数（全局编译时间预算，超出者本轮放弃并稍后重试）。
const COMPILES_PER_SEC: u32 = 1024;

/// 因编译预算不足而跳过后，再累计多少次调用才重试。
const SKIP_RETRY_CALLS: u32 = 512;

/// 全局开关：`false` 时不编译也不执行原生代码（仅解释执行）。
static ENABLED: AtomicBool = AtomicBool::new(true);

/// 每成功编译一个代码块计数一次。
static COMPILED: AtomicUsize = AtomicUsize::new(0);
/// 最近一次 JIT 编译耗时（纳秒）。
static LAST_COMPILE_NS: AtomicUsize = AtomicUsize::new(0);
/// 累计 JIT 编译耗时（纳秒）。
static TOTAL_COMPILE_NS: AtomicUsize = AtomicUsize::new(0);

/// 因单个词库配额用尽而放弃的次数。
static SKIPPED_QUOTA: AtomicUsize = AtomicUsize::new(0);
/// 因进程级上限用尽而放弃的次数。
static SKIPPED_CAP: AtomicUsize = AtomicUsize::new(0);
/// 因每秒编译预算不足而**暂时**放弃的次数。
static SKIPPED_BUDGET: AtomicUsize = AtomicUsize::new(0);
/// 因正文形态 / 编译失败而判定为不可 JIT 的次数。
static INELIGIBLE: AtomicUsize = AtomicUsize::new(0);

/// JIT 运行指标（只读快照，供面板 / 诊断读取）。
#[derive(Clone, Copy, Debug, Default)]
pub struct JitStats {
    /// 全局开关是否开启。
    pub enabled: bool,
    /// 已成功编译的代码块总数。
    pub compiled: usize,
    /// 进程级硬上限。
    pub max_total: u64,
    /// 每词库配额。
    pub max_per_dic: u32,
    /// 最近一次编译耗时（ns）。
    pub last_compile_ns: u64,
    /// 累计编译耗时（ns）。
    pub total_compile_ns: u64,
    /// 因词库配额用尽而放弃的次数。
    pub skipped_quota: usize,
    /// 因进程级上限用尽而放弃的次数。
    pub skipped_cap: usize,
    /// 因每秒编译预算不足而暂时放弃的次数。
    pub skipped_budget: usize,
    /// 因正文形态 / 编译失败而判定不可 JIT 的次数。
    pub ineligible: usize,
}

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

/// 打开 / 关闭 JIT。关闭后既有原生代码也不再执行（一律回退解释器），
/// 供云工具等**不可信执行**场景在入口处统一关闭。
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

// ===================== 每个词条的 JIT 状态 =====================

/// 本地函数的 JIT 状态（随词条共享：`BuildDic` 克隆共用同一份）。
#[derive(Default)]
pub struct JitState {
    /// 已达热调用阈值的累计调用次数。
    calls: AtomicU32,
    /// 预算不足跳过后的重试水位（`calls` 小于它时不再尝试编译）。
    retry_at: AtomicU32,
    /// 是否已有线程在编译本词条。
    ///
    /// 原生代码页不可回收，并发重复编译同一词条会永久多占代码页 / 全局额度，
    /// 故只允许一个线程尝试，其他线程本次直接回退解释执行。
    compiling: AtomicBool,
    /// 编译结果：`Some(Some(_))` 已编译；`Some(None)` 永久不可 JIT（形态不符 / 额度用尽）。
    code: OnceLock<Option<Arc<JitFunc>>>,
}

impl std::fmt::Debug for JitState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JitState")
    }
}

/// 词库函数表版本（任一变化都可能改变 `$名$` 的解析结果）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FuncVersion {
    /// 内置函数注册表代次（插件可运行期注册 / 注销）。
    registry: u64,
    /// 本词库函数表代次（`merge_funcs` / 注入原生函数时递增）。
    dic: u64,
}

fn func_version(ctx: &ExecCtx) -> FuncVersion {
    FuncVersion {
        registry: crate::funcs::generation(),
        dic: ctx.dic.func_generation(),
    }
}

/// 编译后的「纯数值函数」。
#[derive(Debug)]
pub(crate) struct JitFunc {
    /// `extern "C" fn(args: *const i64, out: *mut i64) -> i32`；返回 0 = 成功，非 0 = 溢出。
    ///
    /// 状态位用 C 的 `int`（i32）而不是 `u8`：AArch64 等平台的 `i8` 返回值 ABI / 高位
    /// 未定义行为更易踩坑，`int` 是各平台最稳的约定。
    f: unsafe extern "C" fn(*const i64, *mut i64) -> i32,
    /// 表达式引用到的位置参数（1 = `参数1`）。
    params: Vec<usize>,
    /// 结果写回的目标变量槽。
    target_id: u32,
    /// 编译时的函数表版本（不一致即放弃原生代码）。
    version: FuncVersion,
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
    /// `extern "C" fn(init: i64, n: i64, out: *mut i64) -> i32`；返回 0 = 成功，非 0 = 溢出。
    f: unsafe extern "C" fn(i64, i64, *mut i64) -> i32,
    kind: LoopKind,
    /// 被赋值变量的槽（P/G 双写）。
    target_id: u32,
    /// 循环变量槽（只写本帧 P，与解释器一致）。
    loop_var_id: u32,
    /// 编译时的函数表版本（不一致即放弃原生代码）。
    version: FuncVersion,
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

/// 编译尝试结果。
enum Compile<T> {
    /// 已生成原生代码。
    Ready(T),
    /// 结构性不可 JIT，或该词库配额 / 进程级上限已用尽：以后不再尝试。
    Ineligible,
    /// 临时跳过（已取消 / 每秒预算不足 / 引擎不可用）：稍后可重试。
    Skipped,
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

// ===================== 每词库额度 =====================

/// 单个词库的 JIT 编译额度（`BuildValue` 持有，随词库释放）。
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

// ===================== Cranelift 模块 =====================

struct Engine {
    module: JITModule,
    next: u64,
    /// 当前 1 秒窗口的起点。
    window_start: Instant,
    /// 当前 1 秒窗口内已排入的编译次数。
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
            // 原生签名把指针按 `i64` 传递：仅支持 64 位目标；其余目标保持纯解释执行，
            // 避免 32 位 ABI 下把指针当 i64 读写的未定义行为。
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
    // 排队等锁期间可能已被取消 / 关闭：拿到锁后重新确认，避免「取消后还新增编译」。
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
    sig.params.push(AbiParam::new(types::I64)); // args ptr
    sig.params.push(AbiParam::new(types::I64)); // out ptr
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
                    let v = b.ins().load(
                        types::I64,
                        MemFlagsData::new(),
                        args_ptr,
                        (i as i32) * 8,
                    );
                    stack.push(v);
                }
                JitOp::Neg => {
                    let Some(a) = stack.pop() else {
                        return ineligible();
                    };
                    let zero = b.ins().iconst(types::I64, 0);
                    let (res, ov) = b.ins().ssub_overflow(zero, a);
                    overflow = b.ins().bor(overflow, ov);
                    stack.push(res);
                }
                JitOp::Add | JitOp::Sub | JitOp::Mul => {
                    let Some(rhs) = stack.pop() else {
                        return ineligible();
                    };
                    let Some(lhs) = stack.pop() else {
                        return ineligible();
                    };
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

/// 编译一个整数循环：`f(init, n, out) -> overflow`。
fn compile_loop_native(
    ctx: &ExecCtx,
    kind: &LoopKind,
    budget: &JitBudget,
) -> Compile<unsafe extern "C" fn(i64, i64, *mut i64) -> i32> {
    let Some(eng) = engine() else {
        return Compile::Skipped;
    };
    let Ok(mut eng) = eng.lock() else {
        return Compile::Skipped;
    };
    // 同 `compile_num`：等锁期间可能已被取消。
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
    sig.params.push(AbiParam::new(types::I64)); // init
    sig.params.push(AbiParam::new(types::I64)); // n
    sig.params.push(AbiParam::new(types::I64)); // out ptr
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
                        JitOp::Var(_) => return ineligible(),
                        JitOp::Neg => {
                            let Some(a) = stack.pop() else {
                                return ineligible();
                            };
                            let (res, ov1) = b.ins().ssub_overflow(zero_i64, a);
                            ov_acc = b.ins().bor(ov_acc, ov1);
                            stack.push(res);
                        }
                        JitOp::Add | JitOp::Sub | JitOp::Mul => {
                            let Some(rhs) = stack.pop() else {
                                return ineligible();
                            };
                            let Some(lhs) = stack.pop() else {
                                return ineligible();
                            };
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
    Compile::Ready(unsafe {
        std::mem::transmute::<*const u8, unsafe extern "C" fn(i64, i64, *mut i64) -> i32>(ptr)
    })
}

/// 记为「结构性不可 JIT」并返回对应结果。
fn ineligible<T>() -> Compile<T> {
    INELIGIBLE.fetch_add(1, Ordering::Relaxed);
    Compile::Ineligible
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
    // 全局关闭 / 沙箱 / 已取消：不生成也不执行原生代码。
    if !enabled() || ctx.dic.sandbox || ctx.stop() {
        return None;
    }
    // 库函数有模块作用域 / 自动引入函数有调用方语境，均不接管。
    if entry.owner.is_some() || entry.auto_import || entry.trigger.contains("->") {
        return None;
    }
    let state = &entry.jit;
    if let Some(slot) = state.code.get() {
        let code = slot.as_ref()?;
        // 运行期函数表变化（`merge_funcs` / 注入原生函数 / 插件注册内置函数）：
        // 旧原生代码可能解析到别的函数，直接回退解释执行。
        if code.version != func_version(ctx) {
            return None;
        }
        return code.invoke(ctx, funcv);
    }
    let n = state.calls.fetch_add(1, Ordering::Relaxed);
    if n == u32::MAX {
        // 计数饱和（约 40 亿次调用都没能编译成功）：终止尝试，避免回绕后无限重试。
        let _ = state.code.set(None);
        return None;
    }
    let n = n + 1;
    if n < HOT_CALLS || n < state.retry_at.load(Ordering::Relaxed) {
        return None;
    }
    // 只允许一个线程编译同一词条：重复编译的代码页不可回收，会永久占用额度。
    if state.compiling.swap(true, Ordering::AcqRel) {
        return None;
    }
    // 拿到编译权后再确认一次：等锁期间可能已被其他线程编译完成。
    if let Some(slot) = state.code.get() {
        state.compiling.store(false, Ordering::Release);
        return slot.as_ref().and_then(|code| code.invoke(ctx, funcv));
    }
    match compile_numeric_func(ctx, entry, ctx.dic.fold_env()) {
        Compile::Ready(code) => {
            let _ = state.code.set(Some(Arc::new(code)));
        }
        Compile::Ineligible => {
            let _ = state.code.set(None);
        }
        Compile::Skipped => {
            // 不落缓存：稍后再试（避免因一次预算不足永久放弃）。
            state
                .retry_at
                .store(n.saturating_add(SKIP_RETRY_CALLS), Ordering::Relaxed);
        }
    }
    // 先发布结果、再放开编译权：否则其他线程可能看到「未编译且不在编译」而重复编译。
    state.compiling.store(false, Ordering::Release);
    let code = state.code.get()?.as_ref()?.clone();
    code.invoke(ctx, funcv)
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
    let target_id = prog.target_id;

    // 把表达式的变量映射到位置参数（参数1..参数8）。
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
    let NumericProgram { vars, ops, .. } = prog;
    let ops: Vec<JitOp> = ops
        .into_iter()
        .map(|op| match op {
            JitOp::Var(idx) => JitOp::Var(*map.get(&vars[idx]).unwrap()),
            other => other,
        })
        .collect();
    let f = match compile_num(ctx, &ops, params.len(), &ctx.dic.jit_budget) {
        Compile::Ready(f) => f,
        Compile::Ineligible => return Compile::Ineligible,
        Compile::Skipped => return Compile::Skipped,
    };
    Compile::Ready(JitFunc {
        f,
        params,
        target_id,
        version: func_version(ctx),
    })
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
    // 全局关闭 / 沙箱 / 已取消时不生成或执行原生代码。
    if !enabled() || ctx.dic.sandbox || ctx.stop() {
        return false;
    }
    // 分类型阈值：内联调用循环每轮成本更低，回本点也更早。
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
    // 运行期函数表变化后不再使用旧原生代码（融合循环内联了被调函数）。
    if code.version != func_version(ctx) {
        return false;
    }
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
        if target_id == 0 || !in_.var_safe || crate::runner::path_maybe_lib(&ctx.val.g) {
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
    Some((kind, body.prefix_id, in_.loop_var_id))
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
