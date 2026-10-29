//! 停机钩子与操作系统信号（H3）。
//!
//! 统一停机顺序：
//!
//! 1. HTTP 排空：停止接收新连接，关闭监听与活动 WebSocket，等待在途请求结束
//!    （见 crate::engine::Engine::shutdown，预算来自设置项的 SHUTDOWN_DRAIN_MS）；
//! 2. 业务钩子：数据库连接、全局数据库、执行器池与任务线程池、定时任务线程、扩展库；
//! 3. 收尾钩子：临时目录清理；
//! 4. 日志与审计最后关闭，保证前面每一步的日志都已落盘。
//!
//! 钩子按优先级从高到低执行（数值越大越先），同一优先级按注册顺序；每个钩子
//! 在独立线程里运行并单独计时，超时只记录、不阻塞后续钩子；错误与 panic 同样
//! 只汇总到 Report，由调用方决定如何处置。
//!
//! 信号：Unix 用 sigaction 捕获 SIGTERM/SIGINT，Windows 用 SetConsoleCtrlHandler
//! 捕获 Ctrl+C / Ctrl+Break / 关闭控制台等事件；信号处理函数只置一个原子标志，
//! 由后台线程完成排空、钩子与退出，避免在信号上下文里做重活。

use std::any::Any;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::error::{EngineError, Result};

/// 单个钩子的默认超时：5 秒。
pub const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// HTTP 排空预算的硬上限：300 秒（与内置「优雅停机」一致）。
pub const MAX_DRAIN_MS: u64 = 300_000;

/// 内置数据库钩子优先级：最先关闭业务连接。
pub const PRIORITY_DATABASE: i32 = 100;
/// 内置全局数据库钩子优先级。
pub const PRIORITY_GLOBALDB: i32 = 90;
/// 内置执行器 worker 池钩子优先级：先于定时任务与扩展库回收常驻子进程。
pub const PRIORITY_EXECUTOR_POOL: i32 = 85;
/// 内置任务线程池钩子优先级：等执行器池收尾后关闭，给并发块与任务留出退出时间。
pub const PRIORITY_TASK_POOL: i32 = 84;
/// 内置定时任务线程钩子优先级。
pub const PRIORITY_RUNTIME_BUS: i32 = 80;
/// 内置扩展库钩子优先级。
pub const PRIORITY_EXTLOADER: i32 = 70;
/// 内置临时目录钩子优先级。
pub const PRIORITY_TEMPDIR: i32 = 40;
/// 内置日志钩子优先级：日志与审计必须最后关闭。
pub const PRIORITY_LOGGER: i32 = 20;
/// 内置审计钩子优先级：最后关闭。
pub const PRIORITY_AUDIT: i32 = 10;

/// 一次 run_all 的结果汇总；钩子错误与超时不会向外抛出。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// 按实际执行顺序记录的钩子名。
    pub ran: Vec<String>,
    /// 返回错误的钩子（名称，错误信息）。
    pub failed: Vec<(String, String)>,
    /// 超时未返回的钩子名（线程被分离，不再等待）。
    pub timed_out: Vec<String>,
}

impl Report {
    /// 是否全部成功（没有失败也没有超时）。
    pub fn is_ok(&self) -> bool {
        self.failed.is_empty() && self.timed_out.is_empty()
    }

    /// 已执行钩子数（成功 + 失败），不含超时。
    pub fn executed(&self) -> usize {
        self.ran.len() + self.failed.len()
    }
}

type HookFn = Box<dyn FnOnce() -> std::result::Result<(), String> + Send + 'static>;

struct Hook {
    name: String,
    priority: i32,
    seq: u64,
    run: HookFn,
}

fn registry() -> &'static Mutex<Vec<Hook>> {
    static R: OnceLock<Mutex<Vec<Hook>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Vec::new()))
}

static NEXT_SEQ: AtomicU64 = AtomicU64::new(0);

/// 注册一个停机钩子。
///
/// 名称非空且全局唯一，重复注册返回错误；priority 越大越先执行，同一优先级按
/// 注册顺序。钩子只会在一次 run_all 中执行一次（执行后即从注册表移除）。
pub fn register<F>(name: impl Into<String>, priority: i32, hook: F) -> Result<()>
where
    F: FnOnce() -> std::result::Result<(), String> + Send + 'static,
{
    let name = name.into();
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(EngineError::new("停机钩子名称不能为空"));
    }
    if trimmed.chars().count() > 64 {
        return Err(EngineError::new("停机钩子名称过长（上限 64 字符）"));
    }
    let mut hooks = registry().lock().unwrap_or_else(|e| e.into_inner());
    if hooks.iter().any(|h| h.name == trimmed) {
        return Err(EngineError::new(format!("停机钩子重复注册：{}", trimmed)));
    }
    hooks.push(Hook {
        name: trimmed.to_string(),
        priority,
        seq: NEXT_SEQ.fetch_add(1, Ordering::Relaxed),
        run: Box::new(hook),
    });
    Ok(())
}

/// 按优先级从高到低执行全部已注册钩子，返回汇总结果；重复调用时没有钩子可跑，
/// 返回空 Report。单钩子超时为 timeout（0 按 1ms 处理）。
pub fn run_all(timeout: Duration) -> Report {
    let mut hooks = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    hooks.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.seq.cmp(&b.seq)));
    let mut report = Report::default();
    for hook in hooks {
        run_one(hook, timeout, &mut report);
    }
    report
}

fn run_one(hook: Hook, timeout: Duration, report: &mut Report) {
    let Hook { name, run, .. } = hook;
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name(format!("nebula-hook-{}", name))
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(run));
            let result = match outcome {
                Ok(result) => result,
                Err(payload) => Err(format!("钩子 panic：{}", panic_message(payload.as_ref()))),
            };
            let _ = tx.send(result);
        });
    let handle = match spawned {
        Ok(handle) => handle,
        Err(e) => {
            report
                .failed
                .push((name, format!("无法启动钩子线程：{}", e)));
            return;
        }
    };
    match rx.recv_timeout(normalize(timeout)) {
        Ok(Ok(())) => {
            report.ran.push(name);
            let _ = handle.join();
        }
        Ok(Err(e)) => {
            report.failed.push((name, e));
            let _ = handle.join();
        }
        Err(RecvTimeoutError::Timeout) => {
            // 超时后不再 join：钩子可能卡在阻塞 I/O 上，继续等待会让停机预算
            // 失控。线程被分离，随进程退出一起结束。
            report.timed_out.push(name);
        }
        Err(RecvTimeoutError::Disconnected) => {
            report.failed.push((name, "钩子线程异常结束".to_string()));
            let _ = handle.join();
        }
    }
}

fn normalize(timeout: Duration) -> Duration {
    if timeout.is_zero() {
        Duration::from_millis(1)
    } else {
        timeout
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知 panic".to_string()
    }
}

/// 注册内置钩子的单个条目；同名钩子已被宿主占用时跳过并告警，
/// 避免一个重名让整条信号处理链装不上。
fn register_builtin<F>(name: &str, priority: i32, hook: F) -> std::result::Result<(), String>
where
    F: FnOnce() -> std::result::Result<(), String> + Send + 'static,
{
    match register(name, priority, hook) {
        Ok(()) => Ok(()),
        Err(e) if e.message.contains("重复注册") => {
            eprintln!("[停机] 内置钩子 {} 已被同名钩子占用，跳过", name);
            Ok(())
        }
        Err(e) => Err(e.message),
    }
}

/// 注册内置钩子（幂等；只成功注册一次）。名称冲突的条目跳过，其余照常注册。
pub fn register_builtins() -> Result<()> {
    static ONCE: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    let outcome = ONCE.get_or_init(|| {
        register_builtin("database", PRIORITY_DATABASE, || {
            crate::builtins::db::close_all();
            Ok(())
        })?;
        register_builtin("globaldb", PRIORITY_GLOBALDB, || {
            crate::globaldb::close();
            Ok(())
        })?;
        register_builtin("executor-pool", PRIORITY_EXECUTOR_POOL, || {
            crate::worker_client::shutdown_pool();
            Ok(())
        })?;
        register_builtin("task-pool", PRIORITY_TASK_POOL, || {
            crate::pool::shutdown_global(Duration::from_millis(
                crate::settings::CONCURRENCY_CANCEL_GRACE_MS,
            ));
            Ok(())
        })?;
        register_builtin("runtime-bus", PRIORITY_RUNTIME_BUS, || {
            crate::runtime_bus::stop_scheduler();
            Ok(())
        })?;
        register_builtin("extloader", PRIORITY_EXTLOADER, || {
            crate::extloader::close_all();
            Ok(())
        })?;
        register_builtin("tempdir", PRIORITY_TEMPDIR, || {
            crate::tempdir::cleanup_all();
            Ok(())
        })?;
        register_builtin("logger", PRIORITY_LOGGER, || {
            crate::logger::close_file();
            Ok(())
        })?;
        register_builtin("audit", PRIORITY_AUDIT, || {
            crate::audit::close_file();
            Ok(())
        })?;
        Ok(())
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(e) => Err(EngineError::new(e.clone())),
    }
}

static SIGNAL_RECEIVED: AtomicBool = AtomicBool::new(false);

/// 安装操作系统信号处理（进程内只安装一次，失败也缓存）。
///
/// 安装成功后会启动一个每 20ms 轮询的后台线程；收到信号时该线程执行
/// HTTP 排空、run_all 与进程退出。处理函数本身只置原子标志。
pub fn install_signal_handlers() -> Result<()> {
    static INSTALLED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    let outcome = INSTALLED.get_or_init(|| {
        register_builtins().map_err(|e| e.message)?;
        install_platform_handlers()?;
        spawn_signal_watcher()?;
        Ok(())
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(e) => Err(EngineError::new(e.clone())),
    }
}

fn spawn_signal_watcher() -> std::result::Result<(), String> {
    thread::Builder::new()
        .name("nebula-signal".to_string())
        .spawn(|| {
            while !SIGNAL_RECEIVED.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(20));
            }
            shutdown_from_signal();
        })
        .map(|_| ())
        .map_err(|e| format!("启动信号线程失败：{}", e))
}

/// 信号线程上的完整停机流程：排空 → 钩子 → 汇总 → 退出。
fn shutdown_from_signal() {
    let drain_ms = crate::settings::SHUTDOWN_DRAIN_MS.min(MAX_DRAIN_MS);
    let drained = crate::httpd::shutdown_and_drain(Duration::from_millis(drain_ms));
    if !drained {
        eprintln!("[停机] HTTP 在 {} ms 内未完全排空，强制继续", drain_ms);
    }
    let report = run_all(HOOK_TIMEOUT);
    for (name, err) in &report.failed {
        eprintln!("[停机] 钩子失败：{}：{}", name, err);
    }
    for name in &report.timed_out {
        eprintln!("[停机] 钩子超时：{}", name);
    }
    eprintln!(
        "[停机] 已执行 {} 个钩子（成功 {}，失败 {}，超时 {}）",
        report.executed(),
        report.ran.len(),
        report.failed.len(),
        report.timed_out.len()
    );
    let _ = std::io::stdout().flush();
    let code = if report.is_ok() { 0 } else { 1 };
    std::process::exit(code);
}

#[cfg(unix)]
extern "C" fn on_unix_signal(_signal: libc::c_int) {
    // 信号处理函数内只允许异步信号安全的操作：一次原子写。
    SIGNAL_RECEIVED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_platform_handlers() -> std::result::Result<(), String> {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_unix_signal as usize;
        action.sa_flags = libc::SA_RESTART as libc::c_int;
        libc::sigemptyset(&mut action.sa_mask);
        for signo in [libc::SIGTERM, libc::SIGINT] {
            if libc::sigaction(signo, &action, std::ptr::null_mut()) != 0 {
                return Err(format!(
                    "安装信号处理器失败（{}）：{}",
                    signo,
                    std::io::Error::last_os_error()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
unsafe extern "system" fn on_console_ctrl(ctrl_type: u32) -> windows_sys::core::BOOL {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    };
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
        | CTRL_SHUTDOWN_EVENT => {
            SIGNAL_RECEIVED.store(true, Ordering::SeqCst);
            1
        }
        _ => 0,
    }
}

#[cfg(windows)]
fn install_platform_handlers() -> std::result::Result<(), String> {
    let ok = unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_console_ctrl), 1)
    };
    if ok == 0 {
        return Err(format!(
            "安装控制台事件处理器失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn install_platform_handlers() -> std::result::Result<(), String> {
    Err("当前平台不支持信号处理".to_string())
}
