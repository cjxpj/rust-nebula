//! 解释器内部调试面：断点、暂停/继续、单步与帧栈登记。
//!
//! 这里只提供进程内原语：不实现 DAP 协议、不监听端口、不影响 CLI。未 `enable`
//! 时 `attached` 为 `false`，解释器每条带行号指令只多一次原子读，行为与未挂载
//! 调试器完全一致。
//!
//! # 线程边界
//!
//! * 挂载开关、断点表、暂停状态与统计是进程级全局状态，由内部互斥锁保护，可被
//!   任意线程读写。
//! * `frames` / `push_frame` / `pop_frame` 是**线程局部**的：只记录当前
//!   线程的 Nebula 函数调用帧。暂停时 `StopEvent::frames` 保存被暂停线程的帧
//!   快照，因此调试线程可以直接读取调用栈。
//! * 一次只支持一个被暂停的执行线程；多个线程同时命中断点时，后到者会在内部锁上
//!   等待，`last_stop` 也只保留最近一次暂停。
//! * 暂停等待带 `PAUSE_TIMEOUT` 超时；超时或 `disable` 后执行线程自动
//!   恢复，不会永久死锁。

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
}

/// 一个已登记的断点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    pub id: u64,
    pub path: String,
    pub line: i64,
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

struct DebugState {
    breakpoints: HashMap<String, BTreeMap<i64, u64>>,
    next_breakpoint_id: u64,
    status: RunState,
    step: Option<StepSpec>,
    last_stop: Option<StopEvent>,
    stops: u64,
    steps: u64,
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

/// 为 `path` 文件整体替换断点行，返回按输入顺序分配的新断点 id。
///
/// 非正行号会被忽略；重复行只登记一次。未挂载时也允许登记。
pub fn set_breakpoints(path: &str, lines: &[i64]) -> Vec<u64> {
    let mut st = lock_state();
    let mut map: BTreeMap<i64, u64> = BTreeMap::new();
    let mut ids = Vec::new();
    let mut next = st.next_breakpoint_id;
    for &line in lines {
        if line <= 0 || map.contains_key(&line) {
            continue;
        }
        let id = next;
        next += 1;
        map.insert(line, id);
        ids.push(id);
    }
    st.next_breakpoint_id = next;
    if map.is_empty() {
        st.breakpoints.remove(path);
    } else {
        st.breakpoints.insert(path.to_string(), map);
    }
    BREAKPOINT_COUNT.store(breakpoint_total(&st.breakpoints), Ordering::Release);
    ids
}

/// 清空所有断点。
pub fn clear_breakpoints() {
    let mut st = lock_state();
    st.breakpoints.clear();
    BREAKPOINT_COUNT.store(0, Ordering::Release);
}

/// 清空某个文件的断点，返回移除的数量。
pub fn clear_breakpoints_for(path: &str) -> usize {
    let mut st = lock_state();
    let removed = st.breakpoints.remove(path).map_or(0, |m| m.len());
    BREAKPOINT_COUNT.store(breakpoint_total(&st.breakpoints), Ordering::Release);
    removed
}

/// 当前断点列表（按路径、行号排序）。
pub fn breakpoints() -> Vec<Breakpoint> {
    let st = lock_state();
    let mut out = Vec::new();
    let mut paths: Vec<&String> = st.breakpoints.keys().collect();
    paths.sort();
    for path in paths {
        if let Some(map) = st.breakpoints.get(path) {
            for (&line, &id) in map {
                out.push(Breakpoint {
                    id,
                    path: path.clone(),
                    line,
                });
            }
        }
    }
    out
}

fn breakpoint_total(map: &HashMap<String, BTreeMap<i64, u64>>) -> usize {
    map.values().map(|m| m.len()).sum()
}

fn has_breakpoint(st: &DebugState, path: &str, line: i64) -> bool {
    st.breakpoints
        .get(path)
        .is_some_and(|m| m.contains_key(&line))
}

/// 请求在下一个行事件处暂停。
pub fn pause() {
    PAUSE_REQUESTED.store(true, Ordering::Release);
}

/// 继续运行（清除挂起的单步）。
pub fn resume() -> bool {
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
    let mut st = lock_state();
    if st.status != RunState::Stopped {
        return false;
    }
    let origin_depth = st.last_stop.as_ref().map_or(0, |s| s.depth);
    st.step = Some(StepSpec {
        kind,
        origin_depth,
    });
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
    let breakpoint_hit = has_breakpoint(&st, path, line);

    let reason = if pause_requested {
        Some(StoppedReason::Pause)
    } else if let Some(spec) = &st.step {
        let step_hit = match spec.kind {
            StepKind::In => true,
            StepKind::Over => depth <= spec.origin_depth,
            StepKind::Out => depth < spec.origin_depth,
        };
        if step_hit {
            Some(StoppedReason::Step)
        } else if breakpoint_hit {
            // 单步期间命中断点：断点优先，并取消本次单步。
            Some(StoppedReason::Breakpoint)
        } else {
            None
        }
    } else if breakpoint_hit {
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
    });
    condvar().notify_all();

    loop {
        if st.status != RunState::Stopped || !attached() {
            break;
        }
        match condvar().wait_timeout(st, PAUSE_TIMEOUT) {
            Ok((guard, waited)) => {
                st = guard;
                if waited.timed_out() {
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
