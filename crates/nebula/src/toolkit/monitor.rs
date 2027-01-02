//! 运行监听：开启后按执行线程拦截词库执行，记录正在运行的词库、当前执行行、
//! 运行变量以及 CPU / 内存占用。关闭时执行热路径只读一个原子开关。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};

use crate::base::memtrack;
use crate::runtime::core::model::ExecCtx;
use crate::runtime::core::value::Value;
use crate::toolkit::debug::vars::scopes_detailed;
use crate::toolkit::debug::{ScopeSnapshot, VarSnapshot};

static ENABLED: AtomicBool = AtomicBool::new(false);
static MEMTRACK_BY_US: AtomicBool = AtomicBool::new(false);
static TRACKER_READY: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 执行线程刷新 CPU / 内存 / 变量快照的最小间隔。
const SYNC_INTERVAL_SECS: f64 = 0.12;
/// 已结束实例在历史里保留的时长。
const HISTORY_KEEP_MS: i64 = 60_000;
/// 历史 + 运行中实例的总上限，超出时回收最早的已结束实例。
const MAX_RUNS: usize = 300;

#[derive(Clone, Debug)]
struct FrameRec {
    path: String,
    dict: String,
    library: String,
    function: String,
    line: i64,
}

struct RunData {
    frames: Vec<FrameRec>,
    vars: Vec<ScopeSnapshot>,
    cpu_us: u64,
    mem_bytes: u64,
    mem_peak: u64,
    mem_source: &'static str,
    duration_us: u64,
}

struct Run {
    id: u64,
    thread: String,
    started_ms: i64,
    started: f64,
    line: AtomicI64,
    finished: AtomicBool,
    ended_at_ms: AtomicI64,
    data: Mutex<RunData>,
}

#[derive(Clone, Copy)]
struct Baseline {
    cpu_us: u64,
    mem: usize,
    tracked: bool,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Run>>> = const { RefCell::new(None) };
    static BASE: Cell<Option<Baseline>> = const { Cell::new(None) };
    static LAST_SYNC: Cell<Option<f64>> = const { Cell::new(None) };
    /// 本线程正在执行的重入层数：只有最外层执行结束时才收尾运行实例。
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn registry() -> &'static Mutex<HashMap<u64, Arc<Run>>> {
    static RUNS: OnceLock<Mutex<HashMap<u64, Arc<Run>>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn source_cache() -> &'static Mutex<HashMap<String, Arc<Vec<String>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<String>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 是否正在监听。热路径使用 Relaxed 读即可。
pub fn active() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 运行监听开关状态。
pub fn enabled() -> bool {
    active()
}

/// 开启 / 关闭运行监听，返回当前状态。
pub fn set_enabled(on: bool) -> bool {
    let prev = ENABLED.swap(on, Ordering::SeqCst);
    if on && !prev {
        // 分配器记账只在监听期间打开，关闭时恢复原状态。
        if !memtrack::enabled() {
            memtrack::set_enabled(true);
            MEMTRACK_BY_US.store(true, Ordering::SeqCst);
        }
        TRACKER_READY.store(probe_tracker(), Ordering::SeqCst);
        prune_registry();
    } else if !on && prev && MEMTRACK_BY_US.swap(false, Ordering::SeqCst) {
        memtrack::set_enabled(false);
    }
    active()
}

/// 探测宿主是否安装了 `TrackingAllocator`：没有安装时分配器计数始终为 0，改用变量估算。
fn probe_tracker() -> bool {
    if !memtrack::enabled() {
        return false;
    }
    let before = memtrack::live_bytes();
    let probe: Vec<u8> = vec![7u8; 64];
    std::hint::black_box(&probe);
    let after = memtrack::live_bytes();
    drop(probe);
    after > before
}

fn tracker_ready() -> bool {
    memtrack::enabled() && TRACKER_READY.load(Ordering::Relaxed)
}

/// 清空已结束的运行历史，保留仍在运行的实例。
pub fn clear_history() {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, run| !run.finished.load(Ordering::Relaxed));
}

/// 状态摘要 JSON。
pub fn status_json() -> String {
    let (active_count, total_count) = registry()
        .lock()
        .map(|m| {
            (
                m.values()
                    .filter(|r| !r.finished.load(Ordering::Relaxed))
                    .count(),
                m.len(),
            )
        })
        .unwrap_or((0, 0));
    json!({
        "enabled": active(),
        "active": active_count,
        "total": total_count,
    })
    .to_string()
}

/// 当前运行快照 JSON（供管理面板展示）。
pub fn snapshot_json() -> String {
    let runs: Vec<Arc<Run>> = registry()
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    let mut snaps: Vec<Snap> = runs.iter().map(snap_one).collect();
    snaps.sort_by(|a, b| {
        b.running
            .cmp(&a.running)
            .then_with(|| {
                if a.running {
                    b.cpu_us.cmp(&a.cpu_us)
                } else {
                    b.started_at.cmp(&a.started_at)
                }
            })
    });

    let active_count = snaps.iter().filter(|s| s.running).count();
    let mut active_cpu_us = 0u64;
    let mut active_mem = 0u64;
    let mut active_peak = 0u64;
    let mut lib_map: HashMap<String, LibAgg> = HashMap::new();
    for s in snaps.iter().filter(|s| s.running) {
        active_cpu_us = active_cpu_us.saturating_add(s.cpu_us);
        active_mem = active_mem.saturating_add(s.mem_bytes);
        active_peak = active_peak.saturating_add(s.mem_peak);
        let name = if s.library.is_empty() {
            "脚本".to_string()
        } else {
            s.library.clone()
        };
        let agg = lib_map.entry(name.clone()).or_default();
        agg.name = name;
        agg.active_runs += 1;
        agg.cpu_us = agg.cpu_us.saturating_add(s.cpu_us);
        agg.mem_bytes = agg.mem_bytes.saturating_add(s.mem_bytes);
        agg.mem_peak = agg.mem_peak.saturating_add(s.mem_peak);
        if !s.dict.is_empty() && !agg.dicts.contains(&s.dict) {
            agg.dicts.push(s.dict.clone());
        }
    }
    let mut libs: Vec<LibAgg> = lib_map.into_values().collect();
    libs.sort_by(|a, b| b.cpu_us.cmp(&a.cpu_us).then_with(|| b.mem_bytes.cmp(&a.mem_bytes)));

    let runs_json: Vec<Json> = snaps.iter().map(snap_json).collect();
    let libs_json: Vec<Json> = libs
        .iter()
        .map(|l| {
            json!({
                "name": l.name,
                "active_runs": l.active_runs,
                "cpu_ms": us_to_ms(l.cpu_us),
                "mem_bytes": l.mem_bytes,
                "mem_peak_bytes": l.mem_peak,
                "dicts": l.dicts,
            })
        })
        .collect();

    json!({
        "enabled": active(),
        "generated_at": now_ms(),
        "memory_tracked": tracker_ready(),
        "summary": {
            "active_runs": active_count,
            "total_runs": snaps.len(),
            "active_libraries": libs.len(),
            "cpu_ms": us_to_ms(active_cpu_us),
            "mem_bytes": active_mem,
            "mem_peak_bytes": active_peak,
        },
        "libraries": libs_json,
        "runs": runs_json,
    })
    .to_string()
}

/// 执行帧守卫：进入词条 / 函数体时创建，离开时自动收尾或恢复外层帧。
pub struct FrameGuard<'a> {
    run: Option<Arc<Run>>,
    ctx: &'a ExecCtx,
    prev_line: i64,
}

impl Drop for FrameGuard<'_> {
    fn drop(&mut self) {
        let outermost = DEPTH.with(|d| {
            let next = d.get().saturating_sub(1);
            d.set(next);
            next == 0
        });
        if let Some(run) = self.run.take() {
            if outermost {
                finalize_run(&run, self.ctx);
                CURRENT.with(|c| *c.borrow_mut() = None);
            } else {
                let mut data = lock(&run.data);
                if data.frames.len() > 1 {
                    data.frames.pop();
                }
                drop(data);
                run.line.store(self.prev_line, Ordering::Relaxed);
            }
        }
        if outermost {
            // 外层执行进入时监听还没开启：中途补挂的实例等最外层退出时再收尾。
            if let Some(run) = CURRENT.with(|c| c.borrow().clone()) {
                finalize_run(&run, self.ctx);
                CURRENT.with(|c| *c.borrow_mut() = None);
            }
            BASE.with(|b| b.set(None));
            LAST_SYNC.with(|c| c.set(None));
        }
    }
}

/// 在词库字节码执行前登记当前线程 / 执行帧；监听关闭时为空操作。
pub fn enter(ctx: &ExecCtx) -> FrameGuard<'_> {
    let outermost = DEPTH.with(|d| {
        let before = d.get();
        d.set(before + 1);
        before == 0
    });
    if !active() {
        return FrameGuard {
            run: None,
            ctx,
            prev_line: 0,
        };
    }
    let existing = CURRENT.with(|c| c.borrow().clone());
    if let Some(run) = existing {
        let path = current_path(ctx);
        let dict = display_path(&path);
        let library = frame_lib(ctx, &path);
        let function = frame_name(ctx);
        let prev_line = run.line.load(Ordering::Relaxed);
        {
            let mut data = lock(&run.data);
            if let Some(parent) = data.frames.last_mut() {
                parent.line = prev_line;
            }
            data.frames.push(FrameRec {
                path,
                dict,
                library,
                function,
                line: 0,
            });
        }
        return FrameGuard {
            run: Some(run),
            ctx,
            prev_line,
        };
    }

    let run = start_run(ctx);
    FrameGuard {
        run: Some(run),
        ctx,
        prev_line: if outermost { 0 } else { ctx.line() },
    }
}

/// 创建运行实例并登记到当前线程与全局注册表。
fn start_run(ctx: &ExecCtx) -> Arc<Run> {
    let path = current_path(ctx);
    let dict = display_path(&path);
    let library = frame_lib(ctx, &path);
    let function = frame_name(ctx);
    let base_cpu = thread_cpu_micros();
    let tracked = tracker_ready();
    let base_mem = if tracked { memtrack::live_bytes() } else { 0 };
    if tracked {
        memtrack::reset_peak();
    }
    BASE.with(|b| {
        b.set(Some(Baseline {
            cpu_us: base_cpu,
            mem: base_mem,
            tracked,
        }))
    });
    LAST_SYNC.with(|c| c.set(None));

    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let run = Arc::new(Run {
        id,
        thread: format!("{:?}", std::thread::current().id()),
        started_ms: now_ms(),
        started: crate::base::util::monotonic_secs(),
        line: AtomicI64::new(ctx.line()),
        finished: AtomicBool::new(false),
        ended_at_ms: AtomicI64::new(0),
        data: Mutex::new(RunData {
            frames: vec![FrameRec {
                path,
                dict,
                library,
                function,
                line: ctx.line(),
            }],
            vars: Vec::new(),
            cpu_us: 0,
            mem_bytes: 0,
            mem_peak: 0,
            mem_source: if tracked { "tracker" } else { "estimate" },
            duration_us: 0,
        }),
    });
    CURRENT.with(|c| *c.borrow_mut() = Some(run.clone()));
    {
        let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
        prune_locked(&mut map);
        map.insert(id, run.clone());
    }
    sync_run(&run, ctx);
    run
}

/// 每执行一行前调用：更新当前行号并按间隔刷新变量 / CPU / 内存。
pub fn on_line(ctx: &ExecCtx, line: i64) {
    if !active() {
        return;
    }
    let run = match CURRENT.with(|c| c.borrow().clone()) {
        Some(run) => run,
        None => {
            // 监听在外层执行开始后才开启：执行到第一行时补挂，等最外层退出再收尾。
            if DEPTH.with(|d| d.get()) == 0 {
                return;
            }
            start_run(ctx)
        }
    };
    run.line.store(line, Ordering::Relaxed);
    let now = crate::base::util::monotonic_secs();
    let due = LAST_SYNC.with(|c| match c.get() {
        Some(last) if now - last < SYNC_INTERVAL_SECS => false,
        _ => {
            c.set(Some(now));
            true
        }
    });
    if due {
        sync_run(&run, ctx);
    }
}

fn sync_run(run: &Arc<Run>, ctx: &ExecCtx) {
    sync_run_impl(run, ctx, true);
}

fn sync_run_impl(run: &Arc<Run>, ctx: &ExecCtx, with_vars: bool) {
    let base = BASE.with(|b| b.get());
    let mut data = lock(&run.data);
    data.duration_us = ((crate::base::util::monotonic_secs() - run.started).max(0.0) * 1_000_000.0)
        .min(u64::MAX as f64) as u64;
    if let Some(base) = base {
        let cpu = thread_cpu_micros().saturating_sub(base.cpu_us);
        data.cpu_us = data.cpu_us.max(cpu);
        if base.tracked {
            let live = memtrack::live_bytes();
            let peak = memtrack::peak_bytes();
            data.mem_bytes = live.saturating_sub(base.mem) as u64;
            data.mem_peak = peak.saturating_sub(base.mem) as u64;
            data.mem_source = "tracker";
        } else {
            let est = estimate_state_bytes(ctx);
            data.mem_bytes = est;
            data.mem_peak = data.mem_peak.max(est);
            data.mem_source = "estimate";
        }
    }
    let line = run.line.load(Ordering::Relaxed);
    if let Some(last) = data.frames.last_mut() {
        last.line = line;
    }
    if with_vars {
        data.vars = scopes_detailed(ctx);
    }
}

fn finalize_run(run: &Arc<Run>, ctx: &ExecCtx) {
    // 已结束实例只保留行号 / 耗时 / 资源统计，不再保留整份变量快照，避免历史记录膨胀。
    sync_run_impl(run, ctx, false);
    let mut data = lock(&run.data);
    data.vars.clear();
    data.duration_us = ((crate::base::util::monotonic_secs() - run.started).max(0.0) * 1_000_000.0)
        .min(u64::MAX as f64) as u64;
    let line = run.line.load(Ordering::Relaxed);
    if let Some(last) = data.frames.last_mut() {
        last.line = line;
    }
    drop(data);
    run.ended_at_ms.store(now_ms(), Ordering::SeqCst);
    run.finished.store(true, Ordering::SeqCst);
}

fn prune_registry() {
    let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
    prune_locked(&mut map);
}

fn prune_locked(map: &mut HashMap<u64, Arc<Run>>) {
    let now = now_ms();
    map.retain(|_, run| {
        !run.finished.load(Ordering::Relaxed)
            || now.saturating_sub(run.ended_at_ms.load(Ordering::Relaxed)) <= HISTORY_KEEP_MS
    });
    if map.len() < MAX_RUNS {
        return;
    }
    let mut finished: Vec<(u64, i64)> = map
        .iter()
        .filter(|(_, r)| r.finished.load(Ordering::Relaxed))
        .map(|(id, r)| (*id, r.ended_at_ms.load(Ordering::Relaxed)))
        .collect();
    finished.sort_by_key(|(_, ended)| *ended);
    let target = MAX_RUNS / 2;
    for (id, _) in finished {
        if map.len() <= target {
            break;
        }
        map.remove(&id);
    }
}

fn current_path(ctx: &ExecCtx) -> String {
    if let Some(path) = crate::runtime::dict::runner::current_source_path() {
        if !path.trim().is_empty() {
            return path.to_string();
        }
    }
    match ctx.val.root().get_raw("_词库路径_") {
        Some(Value::Str(path)) => path,
        _ => String::new(),
    }
}

fn display_path(path: &str) -> String {
    if path.trim().is_empty() {
        return String::new();
    }
    let norm = path.replace('\\', "/");
    for root in [
        crate::base::paths::app_dir_path(),
        crate::base::paths::program_dir_path(),
    ] {
        let root = root.to_string_lossy().replace('\\', "/");
        let root = root.trim_end_matches('/');
        if root.is_empty() {
            continue;
        }
        if let Some(rest) = norm.strip_prefix(root) {
            let rest = rest.trim_start_matches('/');
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    norm
}

fn frame_lib(ctx: &ExecCtx, path: &str) -> String {
    crate::runtime::dict::runner::lib_name_of_path(path)
        .or_else(|| ctx.owner.as_deref().map(str::to_string))
        .unwrap_or_default()
}

fn frame_name(ctx: &ExecCtx) -> String {
    let name = crate::runtime::exec::interp::current_frame_name();
    if !name.trim().is_empty() {
        return name;
    }
    let trigger = ctx.val.scope.get_str("触发");
    if !trigger.trim().is_empty() {
        return trigger;
    }
    let word = ctx.val.scope.get_str("触发词");
    if !word.trim().is_empty() {
        return word;
    }
    "运行".to_string()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn us_to_ms(us: u64) -> f64 {
    ((us as f64 / 1000.0) * 100.0).round() / 100.0
}

fn cpu_percent(cpu_us: u64, duration_us: u64) -> f64 {
    if duration_us == 0 {
        return 0.0;
    }
    let percent = cpu_us as f64 * 100.0 / duration_us as f64;
    ((percent.clamp(0.0, 100.0)) * 100.0).round() / 100.0
}

/// 当前线程累计 CPU 时间（微秒）；不支持的平台退回线程墙钟时间。
fn thread_cpu_micros() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut creation = zero;
        let mut exit = zero;
        let mut kernel = zero;
        let mut user = zero;
        if GetThreadTimes(
            GetCurrentThread(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        ) != 0
        {
            let k = ((kernel.dwHighDateTime as u64) << 32) | kernel.dwLowDateTime as u64;
            let u = ((user.dwHighDateTime as u64) << 32) | user.dwLowDateTime as u64;
            return k.saturating_add(u) / 10;
        }
        fallback_micros()
    }
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios"
    ))]
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) == 0 {
            return (ts.tv_sec as u64)
                .saturating_mul(1_000_000)
                .saturating_add((ts.tv_nsec as u64) / 1000);
        }
        return fallback_micros();
    }
    #[cfg(not(any(
        windows,
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios"
    )))]
    {
        fallback_micros()
    }
}

fn fallback_micros() -> u64 {
    (crate::base::util::monotonic_secs().max(0.0) * 1_000_000.0) as u64
}

/// 没有分配器统计时，按当前作用域变量值估算内存占用。
fn estimate_state_bytes(ctx: &ExecCtx) -> u64 {
    const CAP: usize = 64 * 1024 * 1024;
    let mut seen: HashSet<usize> = HashSet::new();
    let mut total = 0usize;
    for (_, value) in ctx.val.scope.get_all_chain() {
        total = total.saturating_add(value_bytes(&value, 0, &mut seen, CAP));
        if total >= CAP {
            break;
        }
    }
    total as u64
}

fn value_bytes(value: &Value, depth: usize, seen: &mut HashSet<usize>, cap: usize) -> usize {
    if depth > 6 {
        return 0;
    }
    let size = match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Number(_) | Value::Time(_) => 16,
        Value::Str(s) => s.len().saturating_add(24),
        Value::Bytes(b) => b.len().saturating_add(24),
        Value::List(items) => {
            let ptr = Arc::as_ptr(items) as usize;
            if !seen.insert(ptr) {
                return 0;
            }
            items.iter().take(4096).fold(24usize, |acc, item| {
                let next = acc.saturating_add(value_bytes(&item, depth + 1, seen, cap));
                if next >= cap {
                    cap
                } else {
                    next
                }
            })
        }
        Value::Tuple(items) => {
            let ptr = Arc::as_ptr(items) as usize;
            if !seen.insert(ptr) {
                return 0;
            }
            items
                .iter()
                .take(4096)
                .fold(24usize, |acc, item| {
                    let next = acc.saturating_add(value_bytes(item, depth + 1, seen, cap));
                    if next >= cap {
                        cap
                    } else {
                        next
                    }
                })
        }
        Value::Map(map) => {
            let ptr = Arc::as_ptr(map) as usize;
            if !seen.insert(ptr) {
                return 0;
            }
            map.iter().take(4096).fold(24usize, |acc, (k, v)| {
                let next = acc
                    .saturating_add(k.len())
                    .saturating_add(value_bytes(&v, depth + 1, seen, cap));
                if next >= cap {
                    cap
                } else {
                    next
                }
            })
        }
        Value::Class(class) => {
            let ptr = Arc::as_ptr(class) as usize;
            if !seen.insert(ptr) {
                return 0;
            }
            class
                .local_value
                .get_all()
                .values()
                .take(512)
                .fold(32usize, |acc, v| {
                    let next = acc.saturating_add(value_bytes(v, depth + 1, seen, cap));
                    if next >= cap {
                        cap
                    } else {
                        next
                    }
                })
        }
        Value::Error(err) => err.text().len().saturating_add(32),
        Value::Result(r) => {
            let inner = value_bytes(&r.value, depth + 1, seen, cap);
            if r.ok {
                inner.saturating_add(32)
            } else {
                r.as_error()
                    .map(|e| e.text().len().saturating_add(32))
                    .unwrap_or(32)
            }
        }
        Value::Func(_) | Value::Ptr(_) | Value::Task(_) | Value::Ctx(_) => 16,
    };
    size.min(cap)
}

fn source_line(path: &str, line: i64) -> String {
    if line <= 0 || path.trim().is_empty() {
        return String::new();
    }
    let lines = cached_lines(path);
    lines
        .get((line - 1) as usize)
        .map(|s| s.trim_end().to_string())
        .unwrap_or_default()
}

fn cached_lines(path: &str) -> Arc<Vec<String>> {
    // 相对路径按数据目录解析成绝对路径后再当缓存键，避免不同运行目录之间串缓存。
    let resolved = {
        let p = std::path::Path::new(path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            crate::base::paths::app_dir_path().join(p)
        }
    };
    let key = resolved.to_string_lossy().to_string();
    if let Some(hit) = source_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
    {
        return hit.clone();
    }
    let text = std::fs::read_to_string(&resolved).or_else(|_| std::fs::read_to_string(path));
    let lines: Arc<Vec<String>> = Arc::new(
        text.unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect(),
    );
    source_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, lines.clone());
    lines
}

struct Snap {
    id: u64,
    running: bool,
    thread: String,
    library: String,
    dict: String,
    path: String,
    function: String,
    line: i64,
    line_text: String,
    cpu_us: u64,
    mem_bytes: u64,
    mem_peak: u64,
    mem_source: &'static str,
    duration_us: u64,
    started_at: i64,
    ended_at: i64,
    stack: Vec<FrameRec>,
    vars: Vec<ScopeSnapshot>,
}

fn snap_one(run: &Arc<Run>) -> Snap {
    let line = run.line.load(Ordering::Relaxed);
    let finished = run.finished.load(Ordering::Relaxed);
    let (duration_us, cpu_us, mem_bytes, mem_peak, mem_source, vars, stack) = {
        let data = lock(&run.data);
        let duration_us = if finished {
            data.duration_us
        } else {
            ((crate::base::util::monotonic_secs() - run.started).max(0.0) * 1_000_000.0) as u64
        };
        (
            duration_us,
            data.cpu_us,
            data.mem_bytes,
            data.mem_peak,
            data.mem_source,
            if finished {
                Vec::new()
            } else {
                data.vars.clone()
            },
            data.frames.clone(),
        )
    };
    let mut stack = stack;
    if let Some(last) = stack.last_mut() {
        last.line = line;
    }
    let last = stack.last().cloned().unwrap_or(FrameRec {
        path: String::new(),
        dict: String::new(),
        library: String::new(),
        function: String::new(),
        line,
    });
    Snap {
        id: run.id,
        running: !finished,
        thread: run.thread.clone(),
        library: last.library.clone(),
        dict: last.dict.clone(),
        path: last.path.clone(),
        function: last.function.clone(),
        line,
        line_text: source_line(&last.path, line),
        cpu_us,
        mem_bytes,
        mem_peak,
        mem_source,
        duration_us,
        started_at: run.started_ms,
        ended_at: run.ended_at_ms.load(Ordering::Relaxed),
        stack,
        vars,
    }
}

fn vars_json(vars: &[VarSnapshot]) -> Vec<Json> {
    vars.iter().map(var_json).collect()
}

fn var_json(v: &VarSnapshot) -> Json {
    let mut obj = serde_json::Map::new();
    obj.insert("name".to_string(), json!(v.name));
    obj.insert("shown".to_string(), json!(v.shown));
    obj.insert("type".to_string(), json!(v.type_name));
    obj.insert("has_children".to_string(), json!(v.has_children));
    if let Some(note) = &v.note {
        obj.insert("note".to_string(), json!(note));
    }
    if !v.children.is_empty() {
        obj.insert(
            "children".to_string(),
            Json::Array(v.children.iter().map(var_json).collect()),
        );
    }
    Json::Object(obj)
}

fn scopes_json(scopes: &[ScopeSnapshot]) -> Vec<Json> {
    scopes
        .iter()
        .map(|s| {
            let mut obj = serde_json::Map::new();
            obj.insert("name".to_string(), json!(s.name));
            obj.insert("key".to_string(), json!(s.key));
            obj.insert("vars".to_string(), Json::Array(vars_json(&s.vars)));
            if let Some(note) = &s.note {
                obj.insert("note".to_string(), json!(note));
            }
            Json::Object(obj)
        })
        .collect()
}

fn snap_json(s: &Snap) -> Json {
    let stack: Vec<Json> = s
        .stack
        .iter()
        .map(|f| {
            json!({
                "library": f.library,
                "dict": f.dict,
                "path": f.path,
                "function": f.function,
                "line": f.line,
            })
        })
        .collect();
    json!({
        "id": s.id,
        "running": s.running,
        "thread": s.thread,
        "library": s.library,
        "dict": s.dict,
        "path": s.path,
        "function": s.function,
        "line": s.line,
        "line_text": s.line_text,
        "cpu_ms": us_to_ms(s.cpu_us),
        "cpu_percent": cpu_percent(s.cpu_us, s.duration_us),
        "mem_bytes": s.mem_bytes,
        "mem_peak_bytes": s.mem_peak,
        "mem_source": s.mem_source,
        "duration_ms": us_to_ms(s.duration_us),
        "started_at": s.started_at,
        "ended_at": s.ended_at,
        "stack": stack,
        "vars": scopes_json(&s.vars),
    })
}

#[derive(Default)]
struct LibAgg {
    name: String,
    active_runs: usize,
    cpu_us: u64,
    mem_bytes: u64,
    mem_peak: u64,
    dicts: Vec<String>,
}
