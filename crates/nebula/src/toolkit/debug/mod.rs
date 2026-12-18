//! 调试支持：解释器内部调试面、DAP 变量视图与词库文本调试。

#[cfg(not(target_arch = "wasm32"))]
pub mod dic;
pub mod vars;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// 暂停等待超时：没有 continue/step 命令时执行线程自动恢复，避免永久死锁。
pub const PAUSE_TIMEOUT: Duration = Duration::from_secs(10);

const STEP_NONE: u8 = 0;
const STEP_IN: u8 = 1;
const STEP_OVER: u8 = 2;
const STEP_OUT: u8 = 3;

static ATTACHED: AtomicBool = AtomicBool::new(false);
static LINE_HITS: AtomicU64 = AtomicU64::new(0);
static BREAKPOINT_COUNT: AtomicUsize = AtomicUsize::new(0);
static STEP_PENDING: AtomicU8 = AtomicU8::new(STEP_NONE);
static PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);
static NEXT_FRAME_ID: AtomicU64 = AtomicU64::new(1);
static FRAMES_PUSHED: AtomicU64 = AtomicU64::new(0);
static FRAMES_POPPED: AtomicU64 = AtomicU64::new(0);
static MAX_FRAME_DEPTH: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static FRAMES: RefCell<Vec<FrameInfo>> = const { RefCell::new(Vec::new()) };
}

/// 暂停状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    Running,
    Stopped,
}

/// 暂停原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoppedReason {
    /// 命中断点。
    Breakpoint,
    /// 单步完成。
    Step,
    /// 调试器主动请求暂停。
    Pause,
    /// 命中异常过滤器。
    Exception,
}

/// 异常暂停的附加信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExceptionStop {
    /// 异常类型，例如「运行时」。
    pub kind: String,
    /// 异常文本（类型 + 消息）。
    pub text: String,
    /// 是否处于 try 或 `$!函数` 捕获上下文。
    pub caught: bool,
    /// 出错时的 Nebula 调用栈（外层在前）；调试器未挂载时也仍然采集。
    pub stack: Vec<crate::runtime::core::value::StackFrame>,
}

/// 异常断点过滤器。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExceptionFilters {
    /// 暂停所有异常（含已捕获）。
    pub all: bool,
    /// 只暂停未捕获异常。
    pub uncaught: bool,
    /// 按异常类型暂停。
    pub types: Vec<String>,
}

/// 命中条件：第 N 次、第 N 次及以后、每 N 次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitCondition {
    /// 仅第 N 次命中。
    Exact(u64),
    /// 第 N 次及以后每次命中。
    AtLeast(u64),
    /// 每 N 次命中一次。
    Modulo(u64),
}

impl HitCondition {
    /// 给定累计命中次数（从 1 开始）是否满足条件。
    pub fn matches(&self, hits: u64) -> bool {
        match *self {
            HitCondition::Exact(n) => hits == n,
            HitCondition::AtLeast(n) => hits >= n,
            HitCondition::Modulo(n) => n > 0 && hits % n == 0,
        }
    }
}

/// 解析命中条件：`N`、`>=N`、`%N`（也接受 `==N`）。
pub fn parse_hit_condition(text: &str) -> Result<HitCondition, String> {
    let t = text.trim();
    let parse_n = |s: &str| -> Result<u64, String> {
        match s.trim().parse::<u64>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!(
                "命中条件无效：{}（支持 N、>=N、%N，N 为正整数）",
                t
            )),
        }
    };
    if let Some(rest) = t.strip_prefix(">=") {
        return parse_n(rest).map(HitCondition::AtLeast);
    }
    if let Some(rest) = t.strip_prefix('%') {
        return parse_n(rest).map(HitCondition::Modulo);
    }
    if let Some(rest) = t.strip_prefix("==") {
        return parse_n(rest).map(HitCondition::Exact);
    }
    parse_n(t).map(HitCondition::Exact)
}

/// 一条断点规格（DAP setBreakpoints 的单条输入）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BreakpointSpec {
    pub line: i64,
    /// 条件表达式；为假时不暂停。
    pub condition: Option<String>,
    /// 命中条件（N、>=N、%N）。
    pub hit_condition: Option<String>,
    /// 日志点消息；设置后不暂停，只输出日志。
    pub log_message: Option<String>,
}

/// 一条日志点输出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRecord {
    pub path: String,
    pub line: i64,
    pub text: String,
}

/// 一个已登记的断点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    pub id: u64,
    pub path: String,
    pub line: i64,
    /// 条件表达式。
    pub condition: Option<String>,
    /// 解析后的命中条件。
    pub hit_condition: Option<HitCondition>,
    /// 日志点消息。
    pub log_message: Option<String>,
    /// 该行累计执行次数。
    pub hits: u64,
}

/// 解释器函数帧。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub id: u64,
    pub name: String,
    /// 帧深度：被顶层词条直接调用的函数为 1，逐层递增。顶层自身不入栈。
    pub depth: usize,
}

/// 一次暂停的现场快照。
#[derive(Clone, Debug)]
pub struct StopEvent {
    pub reason: StoppedReason,
    pub path: String,
    pub line: i64,
    /// 暂停点所在帧的深度（顶层为 0）。
    pub depth: usize,
    /// 暂停线程的帧栈快照（浅 → 深）。
    pub frames: Vec<FrameInfo>,
    /// 暂停帧的作用域快照（函数 / 文件作用域 / 库作用域），由暂停线程抓取。
    pub scopes: Vec<ScopeSnapshot>,
    /// 异常暂停的附加信息；其他暂停原因为 None。
    pub exception: Option<ExceptionStop>,
}

/// 一个变量的只读快照。
///
/// 只含字符串：由暂停线程在抓取时完成取值与脱敏，之后调试
/// 线程可以安全地跨线程读取，不需要再碰语言状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VarSnapshot {
    /// 变量名（列表元素为下标，映射为键名）。
    pub name: String,
    /// 展示文本（敏感字段已脱敏）。
    pub shown: String,
    /// 中文类型名，例如「整数」「列表」「类」。
    pub type_name: String,
    /// 是否还有下一层可展开（深度超限时也为 true，但 children 为空）。
    pub has_children: bool,
    /// 下一层快照；为空表示没有成员或深度已到上限。
    pub children: Vec<VarSnapshot>,
    /// 中文提示，例如「超过调试器深度限制（2 层）」。
    pub note: Option<String>,
}

/// 一个作用域的只读快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeSnapshot {
    /// 面向用户的作用域名：当前函数名 / 文件作用域变量 / 库作用域变量。
    pub name: String,
    /// 稳定标识：func / file / lib。
    pub key: String,
    /// 作用域里的变量（按名字排序，映射内部保持插入顺序）。
    pub vars: Vec<VarSnapshot>,
    /// 中文提示，例如变量数超过每层上限。
    pub note: Option<String>,
}

/// 受限表达式的求值结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvalOutcome {
    /// 展示文本。
    pub text: String,
    /// 中文类型名。
    pub type_name: String,
}

/// 暂停期间由解释器提供的回调。
///
/// 只有真正停下的那一行才会调用 [PauseHost::scopes]；[PauseHost::evaluate]
/// 由暂停线程在暂停循环里执行，因此可以安全地读取解释器现场。
pub trait PauseHost {
    /// 抓取当前暂停帧的作用域快照。
    fn scopes(&self) -> Vec<ScopeSnapshot>;
    /// 在暂停线程上执行一个受限表达式。
    fn evaluate(&self, expr: &str) -> Result<EvalOutcome, String>;
    /// 在暂停线程上改写一个作用域变量；`scope` 取 `local` / `args` / `global`。
    fn set_variable(&self, scope: &str, name: &str, value: &str) -> Result<VarSnapshot, String>;
}

/// 调试线程投递、暂停线程执行的求值请求。
struct EvalRequest {
    expr: String,
    reply: std::sync::mpsc::Sender<Result<EvalOutcome, String>>,
}

/// 调试线程投递、暂停线程执行的变量改写请求。
struct SetVarRequest {
    scope: String,
    name: String,
    value: String,
    reply: std::sync::mpsc::Sender<Result<VarSnapshot, String>>,
}

/// 挂起的求值请求；[on_line_with] 在暂停循环里取走并在暂停线程上执行。
static EVAL_PENDING: Mutex<Vec<EvalRequest>> = Mutex::new(Vec::new());

/// 挂起的变量改写请求；与求值共用同一个暂停循环。
static SETVAR_PENDING: Mutex<Vec<SetVarRequest>> = Mutex::new(Vec::new());

/// 暂停循环检查求值请求的粒度：足够小以免调试器等太久，又不会忙等。
const EVAL_POLL: Duration = Duration::from_millis(20);

/// 调试线程调用：把表达式投递给暂停线程执行，阻塞等待结果。
///
/// 本函数不持任何语言状态锁，也不在暂停线程之外求值；timeout 内没有结果
/// 就返回中文错误，不会让 DAP 线程永久卡死。
pub fn evaluate_on_paused(expr: &str, timeout: Duration) -> Result<EvalOutcome, String> {
    if !is_stopped() {
        return Err("当前未暂停，无法求值；请先等到 stopped 事件".to_string());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    EVAL_PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(EvalRequest {
            expr: expr.to_string(),
            reply: tx,
        });
    condvar().notify_all();
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => Err("求值超时：暂停线程没有在限定时间内返回结果".to_string()),
    }
}

/// 调试线程调用：把变量改写投递给暂停线程执行，阻塞等待结果。
///
/// 写入必须发生在暂停线程上：变量表是解释器现场的一部分，跨线程直接改会绕开
/// 块级作用域与类型槽。超时同样只返回中文错误，不阻塞 DAP 线程。
pub fn set_variable_on_paused(
    scope: &str,
    name: &str,
    value: &str,
    timeout: Duration,
) -> Result<VarSnapshot, String> {
    if !is_stopped() {
        return Err("当前未暂停，无法修改变量；请先等到 stopped 事件".to_string());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    SETVAR_PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(SetVarRequest {
            scope: scope.to_string(),
            name: name.to_string(),
            value: value.to_string(),
            reply: tx,
        });
    condvar().notify_all();
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => Err("修改变量超时：暂停线程没有在限定时间内返回结果".to_string()),
    }
}

/// 取走全部挂起的求值请求。
fn take_evals() -> Vec<EvalRequest> {
    std::mem::take(&mut *EVAL_PENDING.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 取走全部挂起的变量改写请求。
fn take_setvars() -> Vec<SetVarRequest> {
    std::mem::take(&mut *SETVAR_PENDING.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 程序继续运行时取消挂起的求值请求，避免调试线程一直等到超时。
fn cancel_evals(message: &str) {
    for request in take_evals() {
        let _ = request.reply.send(Err(message.to_string()));
    }
    for request in take_setvars() {
        let _ = request.reply.send(Err(message.to_string()));
    }
}

/// 调试计数器。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// 挂载后经过调试钩子的行事件数。
    pub hits: u64,
    /// 因断点/单步/主动暂停而停下的次数。
    pub stops: u64,
    /// 因单步而停下的次数。
    pub steps: u64,
    /// 登记过的帧数。
    pub frames_pushed: u64,
    /// 回收过的帧数。
    pub frames_popped: u64,
    /// 历史最大帧深度。
    pub max_frame_depth: usize,
}

#[derive(Clone, Copy)]
enum StepKind {
    In,
    Over,
    Out,
}

impl StepKind {
    fn flag(self) -> u8 {
        match self {
            StepKind::In => STEP_IN,
            StepKind::Over => STEP_OVER,
            StepKind::Out => STEP_OUT,
        }
    }
}

struct StepSpec {
    kind: StepKind,
    /// 发起单步时暂停点的深度。
    origin_depth: usize,
}

/// 单个文件的断点集合；`display` 保留调用方传入的原始路径。
struct BreakpointFile {
    display: String,
    lines: BTreeMap<i64, BreakpointEntry>,
}

/// 单个断点的运行期状态。
struct BreakpointEntry {
    id: u64,
    condition: Option<String>,
    hit: Option<HitCondition>,
    log_message: Option<String>,
    /// 该行被执行的累计次数（日志点也计数）。
    hits: u64,
}

struct DebugState {
    breakpoints: HashMap<String, BreakpointFile>,
    next_breakpoint_id: u64,
    status: RunState,
    step: Option<StepSpec>,
    last_stop: Option<StopEvent>,
    stops: u64,
    steps: u64,
    exception_filters: ExceptionFilters,
}

fn state_cell() -> &'static Mutex<DebugState> {
    static STATE: OnceLock<Mutex<DebugState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DebugState {
            breakpoints: HashMap::new(),
            next_breakpoint_id: 1,
            status: RunState::Running,
            step: None,
            last_stop: None,
            stops: 0,
            steps: 0,
            exception_filters: ExceptionFilters::default(),
        })
    })
}

/// 暂停等待用的条件变量；与 [state_cell] 的互斥锁配对，独立存放以避免
/// wait_timeout 同时借用并移动同一个 guard。
fn condvar() -> &'static Condvar {
    static COND: OnceLock<Condvar> = OnceLock::new();
    COND.get_or_init(Condvar::new)
}

fn lock_state() -> MutexGuard<'static, DebugState> {
    state_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 调试器是否已挂载。未挂载时解释器不产生任何调试可观察行为。
pub fn attached() -> bool {
    ATTACHED.load(Ordering::Acquire)
}

/// 挂载调试器，之后的执行会在断点/单步/暂停请求处停下。
pub fn enable() {
    PAUSE_REQUESTED.store(false, Ordering::Release);
    let mut st = lock_state();
    st.step = None;
    STEP_PENDING.store(STEP_NONE, Ordering::Release);
    if st.status == RunState::Stopped {
        st.status = RunState::Running;
    }
    condvar().notify_all();
    ATTACHED.store(true, Ordering::Release);
}

/// 卸载调试器；正在等待的执行线程会被唤醒并继续运行。
pub fn disable() {
    cancel_evals("调试器已卸载，求值请求被取消");
    ATTACHED.store(false, Ordering::Release);
    PAUSE_REQUESTED.store(false, Ordering::Release);
    let mut st = lock_state();
    st.step = None;
    STEP_PENDING.store(STEP_NONE, Ordering::Release);
    if st.status == RunState::Stopped {
        st.status = RunState::Running;
    }
    condvar().notify_all();
}

/// 复位全部调试状态（断点、统计、暂停现场）。测试与宿主重启执行前使用。
pub fn reset() {
    cancel_evals("调试状态已复位，求值请求被取消");
    ATTACHED.store(false, Ordering::Release);
    PAUSE_REQUESTED.store(false, Ordering::Release);
    STEP_PENDING.store(STEP_NONE, Ordering::Release);
    LINE_HITS.store(0, Ordering::Relaxed);
    FRAMES_PUSHED.store(0, Ordering::Relaxed);
    FRAMES_POPPED.store(0, Ordering::Relaxed);
    MAX_FRAME_DEPTH.store(0, Ordering::Relaxed);
    NEXT_FRAME_ID.store(1, Ordering::Relaxed);
    let mut st = lock_state();
    st.breakpoints.clear();
    BREAKPOINT_COUNT.store(0, Ordering::Release);
    st.next_breakpoint_id = 1;
    st.status = RunState::Running;
    st.step = None;
    st.last_stop = None;
    st.stops = 0;
    st.steps = 0;
    st.exception_filters = ExceptionFilters::default();
    condvar().notify_all();
    drop(st);
    FRAMES.with(|f| f.borrow_mut().clear());
}

/// 当前暂停状态。
pub fn run_state() -> RunState {
    lock_state().status
}

/// 是否处于暂停状态。
pub fn is_stopped() -> bool {
    run_state() == RunState::Stopped
}

/// 路径归一化键：统一斜杠、去掉 Windows 扩展前缀、Windows 下忽略大小写。
fn breakpoint_key(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    s
}

/// 为 `path` 文件整体替换断点行，返回按输入顺序分配的新断点 id。
///
/// 保留旧接口：等价于每条断点只带行号。非正行号与重复行会被忽略。
pub fn set_breakpoints(path: &str, lines: &[i64]) -> Vec<u64> {
    let specs: Vec<BreakpointSpec> = lines
        .iter()
        .map(|&line| BreakpointSpec {
            line,
            ..BreakpointSpec::default()
        })
        .collect();
    set_breakpoint_specs(path, &specs)
        .into_iter()
        .filter_map(Result::ok)
        .collect()
}

/// 整体替换 `path` 文件的断点，逐条返回 id 或错误原因。
///
/// 支持条件、命中条件与日志消息；传空列表表示清空该文件断点。调用方
/// （DAP）按返回结果逐条设置 verified/message。未挂载时也允许登记。
pub fn set_breakpoint_specs(path: &str, specs: &[BreakpointSpec]) -> Vec<Result<u64, String>> {
    let key = breakpoint_key(path);
    let mut st = lock_state();
    let mut map: BTreeMap<i64, BreakpointEntry> = BTreeMap::new();
    let mut out = Vec::with_capacity(specs.len());
    let mut next = st.next_breakpoint_id;
    for spec in specs {
        if spec.line <= 0 {
            out.push(Err(format!("断点行号无效：{}", spec.line)));
            continue;
        }
        if map.contains_key(&spec.line) {
            out.push(Err(format!("同一文件重复断点行：{}", spec.line)));
            continue;
        }
        let hit = match spec
            .hit_condition
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(text) => match parse_hit_condition(text) {
                Ok(h) => Some(h),
                Err(e) => {
                    out.push(Err(e));
                    continue;
                }
            },
            None => None,
        };
        let id = next;
        next += 1;
        map.insert(
            spec.line,
            BreakpointEntry {
                id,
                condition: spec.condition.clone().filter(|s| !s.trim().is_empty()),
                hit,
                log_message: spec.log_message.clone().filter(|s| !s.is_empty()),
                hits: 0,
            },
        );
        out.push(Ok(id));
    }
    st.next_breakpoint_id = next;
    if map.is_empty() {
        st.breakpoints.remove(&key);
    } else {
        st.breakpoints.insert(
            key,
            BreakpointFile {
                display: path.to_string(),
                lines: map,
            },
        );
    }
    BREAKPOINT_COUNT.store(breakpoint_total(&st.breakpoints), Ordering::Release);
    out
}

/// 清空某个文件的断点，返回移除的数量。
pub fn clear_breakpoints_for(path: &str) -> usize {
    let key = breakpoint_key(path);
    let mut st = lock_state();
    let removed = st.breakpoints.remove(&key).map_or(0, |f| f.lines.len());
    BREAKPOINT_COUNT.store(breakpoint_total(&st.breakpoints), Ordering::Release);
    removed
}

/// 当前断点列表（按路径、行号排序）。
pub fn breakpoints() -> Vec<Breakpoint> {
    let st = lock_state();
    let mut out = Vec::new();
    let mut keys: Vec<&String> = st.breakpoints.keys().collect();
    keys.sort();
    for key in keys {
        if let Some(file) = st.breakpoints.get(key) {
            for (&line, entry) in &file.lines {
                out.push(Breakpoint {
                    id: entry.id,
                    path: file.display.clone(),
                    line,
                    condition: entry.condition.clone(),
                    hit_condition: entry.hit.clone(),
                    log_message: entry.log_message.clone(),
                    hits: entry.hits,
                });
            }
        }
    }
    out
}

fn breakpoint_total(map: &HashMap<String, BreakpointFile>) -> usize {
    map.values().map(|f| f.lines.len()).sum()
}

/// 取断点条目；路径按归一化键匹配。
fn breakpoint_entry_mut<'a>(
    st: &'a mut DebugState,
    path: &str,
    line: i64,
) -> Option<&'a mut BreakpointEntry> {
    let key = breakpoint_key(path);
    st.breakpoints
        .get_mut(&key)
        .and_then(|f| f.lines.get_mut(&line))
}

/// 异常过滤器是否匹配本次异常。
fn exception_matches(filters: &ExceptionFilters, kind: &str, caught: bool) -> bool {
    filters.all || (!caught && filters.uncaught) || filters.types.iter().any(|t| t == kind)
}

/// 保存异常断点过滤器（DAP setExceptionBreakpoints）。
pub fn set_exception_filters(filters: ExceptionFilters) {
    lock_state().exception_filters = filters;
}

/// 当前异常断点过滤器。
pub fn exception_filters() -> ExceptionFilters {
    lock_state().exception_filters.clone()
}

// ---- 断点来源跟踪 -------------------------------------------------------
//
// 解释器执行导入模块的指令时，`_词库路径_` 仍是主词库路径。为让导入模块
// 断点与异常定位到正确的源文件，执行每个词条/函数体前把其来源文件压栈，
// cover/异常上报优先读取栈顶。

thread_local! {
    static SOURCE_STACK: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// 压入当前执行源码文件；离开作用域时自动弹出。未挂载时为空操作。
pub struct SourceGuard {
    pushed: bool,
}

impl Drop for SourceGuard {
    fn drop(&mut self) {
        if self.pushed {
            SOURCE_STACK.with(|s| {
                s.borrow_mut().pop();
            });
        }
    }
}

/// 登记当前执行源码文件，返回作用域守卫。
pub fn enter_source(path: &str) -> SourceGuard {
    if !attached() || path.is_empty() {
        return SourceGuard { pushed: false };
    }
    SOURCE_STACK.with(|s| s.borrow_mut().push(path.to_string()));
    SourceGuard { pushed: true }
}

/// 当前执行源码文件；未跟踪时为 None。
pub fn current_source() -> Option<String> {
    SOURCE_STACK.with(|s| s.borrow().last().cloned())
}

// ---- 日志点输出 ---------------------------------------------------------

fn logs_cell() -> &'static Mutex<Vec<LogRecord>> {
    static LOGS: OnceLock<Mutex<Vec<LogRecord>>> = OnceLock::new();
    LOGS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 未取走的日志点输出上限：调试端不轮询时不能无限累积。
const MAX_PENDING_LOGS: usize = 10_000;

fn push_log(path: &str, line: i64, text: String) {
    let mut logs = logs_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if logs.len() >= MAX_PENDING_LOGS {
        // 丢弃最早的一半，保留最近的输出。
        logs.drain(..MAX_PENDING_LOGS / 2);
    }
    logs.push(LogRecord {
        path: path.to_string(),
        line,
        text,
    });
}

/// 取走自上次调用以来的日志点输出。
pub fn take_logs() -> Vec<LogRecord> {
    let mut logs = logs_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::take(&mut *logs)
}

/// 把日志消息里的 `{表达式}` 占位替换为调试求值结果。
fn format_log_message(message: &str, host: Option<&dyn PauseHost>) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = after[..end].trim();
        if expr.is_empty() {
            out.push_str("{}");
        } else {
            match host.map(|h| h.evaluate(expr)) {
                Some(Ok(value)) => out.push_str(&value.text),
                Some(Err(e)) => out.push_str(&format!("<求值失败: {}>", e)),
                None => out.push_str(&format!("<无法求值: {}>", expr)),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// 请求在下一个行事件处暂停。
pub fn pause() {
    PAUSE_REQUESTED.store(true, Ordering::Release);
}

/// 继续运行（清除挂起的单步）。
pub fn resume() -> bool {
    cancel_evals("程序已继续运行，求值请求被取消");
    let mut st = lock_state();
    let was_stopped = st.status == RunState::Stopped;
    st.step = None;
    STEP_PENDING.store(STEP_NONE, Ordering::Release);
    st.status = RunState::Running;
    condvar().notify_all();
    was_stopped
}

/// 单步进入：在下一处任意深度的行事件停下。
pub fn step_in() -> bool {
    arm_step(StepKind::In)
}

/// 单步越过：在下一处深度小于等于当前深度的行事件停下。
pub fn step_over() -> bool {
    arm_step(StepKind::Over)
}

/// 单步跳出：在下一处深度小于当前深度的行事件停下。
pub fn step_out() -> bool {
    arm_step(StepKind::Out)
}

fn arm_step(kind: StepKind) -> bool {
    cancel_evals("程序已继续运行，求值请求被取消");
    let mut st = lock_state();
    if st.status != RunState::Stopped {
        return false;
    }
    let origin_depth = st.last_stop.as_ref().map_or(0, |s| s.depth);
    st.step = Some(StepSpec { kind, origin_depth });
    STEP_PENDING.store(kind.flag(), Ordering::Release);
    st.status = RunState::Running;
    condvar().notify_all();
    true
}

/// 等待执行线程停下（或在 `timeout` 内已经停下），返回最近一次暂停现场。
///
/// `timeout` 为零时只检查当前是否已暂停。必须由另一个线程调用；执行线程
/// 自身调用会一直等到自己的 `PAUSE_TIMEOUT`。
pub fn wait_stopped(timeout: Duration) -> Option<StopEvent> {
    let deadline = Instant::now() + timeout;
    let mut st = lock_state();
    loop {
        if st.status == RunState::Stopped {
            return st.last_stop.clone();
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let left = deadline.saturating_duration_since(now);
        st = match condvar().wait_timeout(st, left) {
            Ok((guard, _)) => guard,
            Err(poisoned) => poisoned.into_inner().0,
        };
    }
}

/// 解释器每个带行号指令执行前调用；命中时暂停并等待调试命令。
///
/// `path` 由解释器从 `_词库路径_` 读取，取不到时为空串。该函数可能阻塞至
/// `PAUSE_TIMEOUT`、`disable` 或调试器发出继续/单步命令。
pub fn on_line(path: &str, line: i64) {
    on_line_with(path, line, None);
}

/// 同 [on_line]，但暂停时通过 `host` 抓取变量快照，并在暂停线程上执行调试
/// 线程投递的求值请求。
///
/// 求值只在暂停线程里跑：DAP 线程只把表达式放进队列然后等结果，不碰解释器
/// 状态，因此暂停与求值不会互相死锁。暂停耗时通过 [crate::security::quota::Quota::
/// exclude_paused] 从墙钟里扣除。
pub fn on_line_with(path: &str, line: i64, host: Option<&dyn PauseHost>) {
    if line <= 0 || !attached() {
        return;
    }
    LINE_HITS.fetch_add(1, Ordering::Relaxed);

    if BREAKPOINT_COUNT.load(Ordering::Acquire) == 0
        && STEP_PENDING.load(Ordering::Acquire) == STEP_NONE
        && !PAUSE_REQUESTED.load(Ordering::Acquire)
    {
        return;
    }

    let mut st = lock_state();
    if !attached() {
        return;
    }
    let depth = frame_depth();
    let pause_requested = PAUSE_REQUESTED.swap(false, Ordering::AcqRel);
    let step_hit = st.step.as_ref().is_some_and(|spec| match spec.kind {
        StepKind::In => true,
        StepKind::Over => depth <= spec.origin_depth,
        StepKind::Out => depth < spec.origin_depth,
    });

    // 断点：先累计命中，再依次判断命中条件、条件表达式与日志点。
    let mut pending_logs: Vec<String> = Vec::new();
    let mut breakpoint_stop = false;
    if let Some(entry) = breakpoint_entry_mut(&mut st, path, line) {
        entry.hits += 1;
        let hits = entry.hits;
        let condition = entry.condition.clone();
        let hit = entry.hit;
        let log_message = entry.log_message.clone();
        if hit.map_or(true, |h| h.matches(hits)) {
            let cond_ok = match condition.as_deref() {
                Some(expr) => match host.map(|h| h.evaluate(expr)) {
                    Some(Ok(value)) => value.text.trim() == "真",
                    Some(Err(e)) => {
                        pending_logs.push(format!("断点条件求值失败：{}", e));
                        false
                    }
                    None => false,
                },
                None => true,
            };
            if cond_ok {
                match log_message {
                    Some(msg) => pending_logs.push(format_log_message(&msg, host)),
                    None => breakpoint_stop = true,
                }
            }
        }
    }
    for text in pending_logs {
        push_log(path, line, text);
    }

    let reason = if pause_requested {
        Some(StoppedReason::Pause)
    } else if step_hit {
        Some(StoppedReason::Step)
    } else if breakpoint_stop {
        // 单步期间命中断点：断点优先，并取消本次单步。
        Some(StoppedReason::Breakpoint)
    } else {
        None
    };

    let Some(reason) = reason else {
        return;
    };

    st.step = None;
    STEP_PENDING.store(STEP_NONE, Ordering::Release);
    st.status = RunState::Stopped;
    st.stops += 1;
    if reason == StoppedReason::Step {
        st.steps += 1;
    }
    st.last_stop = Some(StopEvent {
        reason,
        path: path.to_string(),
        line,
        depth,
        frames: frames(),
        scopes: host.map(|h| h.scopes()).unwrap_or_default(),
        exception: None,
    });
    condvar().notify_all();
    hold_paused(st, host);
}

/// 异常发生时的暂停入口：命中过滤器才停下，并带上异常类型/文本。
pub fn on_exception_with(
    kind: &str,
    text: &str,
    caught: bool,
    path: &str,
    line: i64,
    stack: &[crate::runtime::core::value::StackFrame],
    host: Option<&dyn PauseHost>,
) {
    if !attached() {
        return;
    }
    if !exception_matches(&exception_filters(), kind, caught) {
        return;
    }
    let mut st = lock_state();
    if !attached() {
        return;
    }
    let depth = frame_depth();
    st.step = None;
    STEP_PENDING.store(STEP_NONE, Ordering::Release);
    st.status = RunState::Stopped;
    st.stops += 1;
    st.last_stop = Some(StopEvent {
        reason: StoppedReason::Exception,
        path: path.to_string(),
        line,
        depth,
        frames: frames(),
        scopes: host.map(|h| h.scopes()).unwrap_or_default(),
        exception: Some(ExceptionStop {
            kind: kind.to_string(),
            text: text.to_string(),
            caught,
            stack: stack.to_vec(),
        }),
    });
    condvar().notify_all();
    hold_paused(st, host);
}

/// 暂停循环：处理调试线程投递的求值请求，直到 continue/disable/超时。
fn hold_paused(mut st: MutexGuard<'static, DebugState>, host: Option<&dyn PauseHost>) {
    let quota = crate::security::quota::current();
    let paused_at = Instant::now();
    let deadline = paused_at + PAUSE_TIMEOUT;
    loop {
        if st.status != RunState::Stopped || !attached() {
            break;
        }
        // 求值与变量改写必须在暂停线程上执行：先放开状态锁，跑完再拿回来。
        let requests = take_evals();
        let rewrites = take_setvars();
        if !requests.is_empty() || !rewrites.is_empty() {
            drop(st);
            for request in requests {
                let result = match host {
                    Some(h) => h.evaluate(&request.expr),
                    None => Err("当前暂停点没有可用的求值上下文".to_string()),
                };
                let _ = request.reply.send(result);
            }
            for request in rewrites {
                let result = match host {
                    Some(h) => h.set_variable(&request.scope, &request.name, &request.value),
                    None => Err("当前暂停点没有可用的变量上下文".to_string()),
                };
                let _ = request.reply.send(result);
            }
            st = lock_state();
            continue;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let wait = deadline.saturating_duration_since(now).min(EVAL_POLL);
        match condvar().wait_timeout(st, wait) {
            Ok((guard, waited)) => {
                st = guard;
                if waited.timed_out() && Instant::now() >= deadline {
                    break;
                }
            }
            Err(poisoned) => {
                st = poisoned.into_inner().0;
                break;
            }
        }
    }
    if st.status == RunState::Stopped {
        st.status = RunState::Running;
    }
    drop(st);
    cancel_evals("程序已继续运行，求值请求被取消");
    if let Some(quota) = &quota {
        quota.exclude_paused(paused_at.elapsed());
    }
}

/// 登记一个函数帧（仅当前线程可见）。
pub fn push_frame(frame: FrameInfo) {
    let depth = frame.depth;
    FRAMES.with(|f| f.borrow_mut().push(frame));
    FRAMES_PUSHED.fetch_add(1, Ordering::Relaxed);
    MAX_FRAME_DEPTH.fetch_max(depth, Ordering::Relaxed);
}

/// 弹出当前线程最近登记的函数帧。
pub fn pop_frame() -> Option<FrameInfo> {
    let popped = FRAMES.with(|f| f.borrow_mut().pop());
    if popped.is_some() {
        FRAMES_POPPED.fetch_add(1, Ordering::Relaxed);
    }
    popped
}

/// 当前线程的帧栈快照（浅 → 深）。
pub fn frames() -> Vec<FrameInfo> {
    FRAMES.with(|f| f.borrow().clone())
}

/// 当前线程的帧深度（顶层为 0）。
pub fn frame_depth() -> usize {
    FRAMES.with(|f| f.borrow().len())
}

/// 分配一个进程内唯一的帧 id。
pub fn next_frame_id() -> u64 {
    NEXT_FRAME_ID.fetch_add(1, Ordering::Relaxed)
}

/// 读取调试计数。
pub fn stats() -> Stats {
    let st = lock_state();
    Stats {
        hits: LINE_HITS.load(Ordering::Relaxed),
        stops: st.stops,
        steps: st.steps,
        frames_pushed: FRAMES_PUSHED.load(Ordering::Relaxed),
        frames_popped: FRAMES_POPPED.load(Ordering::Relaxed),
        max_frame_depth: MAX_FRAME_DEPTH.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_condition_forms_match_expected_hits() {
        let exact = parse_hit_condition("3").expect("N");
        assert_eq!(exact, HitCondition::Exact(3));
        assert!(!exact.matches(2));
        assert!(exact.matches(3));
        assert!(!exact.matches(4));

        let at_least = parse_hit_condition(">=3").expect(">=N");
        assert_eq!(at_least, HitCondition::AtLeast(3));
        assert!(!at_least.matches(2));
        assert!(at_least.matches(3));
        assert!(at_least.matches(9));

        let modulo = parse_hit_condition("%3").expect("%N");
        assert_eq!(modulo, HitCondition::Modulo(3));
        assert!(!modulo.matches(2));
        assert!(modulo.matches(3));
        assert!(!modulo.matches(4));
        assert!(modulo.matches(6));
    }

    #[test]
    fn hit_condition_rejects_zero_and_garbage() {
        assert!(parse_hit_condition("0").is_err());
        assert!(parse_hit_condition(">=0").is_err());
        assert!(parse_hit_condition("%x").is_err());
        assert!(parse_hit_condition("").is_err());
    }
}
