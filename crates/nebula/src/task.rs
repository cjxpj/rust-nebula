//! 任务句柄：`变量: #: 语句` 创建的后台任务。
//!
//! 任务在独立线程里执行任务体（沿用异步 `#:` 的配额、沙箱、调用深度与取消链继承），
//! 不向终端打印，结果读子词库的 `#`。句柄以 `任务#<id>` 的形式出现在脚本里：
//! `%t%` 显示为该文本，JSON 序列化为同一字符串，内置函数再按它查回句柄。
//!
//! 状态机：0 运行 → 1 成功 / 2 失败 / 3 取消，终态只写一次；等待者靠 [Condvar]
//! 唤醒，JoinHandle 只 join 一次（重复等待返回缓存结果）。线程数上限与异步 `#:`
//! 共享 [crate::settings::MAX_ASYNC_THREADS]，超限时创建失败任务而不是同步执行。

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// 任务正在运行。
pub const RUNNING: i64 = 0;
/// 任务已成功结束。
pub const SUCCESS: i64 = 1;
/// 任务因错误结束。
pub const FAILED: i64 = 2;
/// 任务被 `$取消任务$` 取消。
pub const CANCELLED: i64 = 3;

/// 状态码转中文名，供 `$任务状态$` 与调试视图使用。
pub fn status_name(status: i64) -> &'static str {
    match status {
        SUCCESS => "成功",
        FAILED => "失败",
        CANCELLED => "取消",
        _ => "运行",
    }
}

/// 线程占用名额：Drop 时归还计数，线程结束或创建失败都会走这里。
pub(crate) struct ThreadSlot;

impl Drop for ThreadSlot {
    fn drop(&mut self) {
        THREADS.fetch_sub(1, Ordering::SeqCst);
    }
}

static THREADS: AtomicUsize = AtomicUsize::new(0);

/// 申请一个后台线程名额；超过 [crate::settings::MAX_ASYNC_THREADS] 时返回 None。
pub(crate) fn reserve_thread() -> Option<ThreadSlot> {
    let previous = THREADS.fetch_add(1, Ordering::SeqCst);
    if previous >= crate::settings::MAX_ASYNC_THREADS {
        THREADS.fetch_sub(1, Ordering::SeqCst);
        return None;
    }
    Some(ThreadSlot)
}

/// 任务体的执行结果，由线程闭包返回后写回句柄。
pub struct TaskOutcome {
    pub status: i64,
    pub output: String,
    pub error: String,
}

impl TaskOutcome {
    pub fn success(output: String) -> TaskOutcome {
        TaskOutcome {
            status: SUCCESS,
            output,
            error: String::new(),
        }
    }

    pub fn failed(error: impl Into<String>) -> TaskOutcome {
        TaskOutcome {
            status: FAILED,
            output: String::new(),
            error: error.into(),
        }
    }

    pub fn cancelled() -> TaskOutcome {
        TaskOutcome {
            status: CANCELLED,
            output: String::new(),
            error: "任务已取消".to_string(),
        }
    }
}

struct Inner {
    status: i64,
    output: String,
    error: String,
    joiner: Option<std::thread::JoinHandle<()>>,
}

/// 任务句柄：脚本变量里保存的就是它的 [Arc]。
pub struct TaskHandle {
    id: u64,
    /// 取消标记；线程内登记到取消链，也写进子执行上下文的 SysState。
    pub cancel: Arc<AtomicBool>,
    inner: Mutex<Inner>,
    done: Condvar,
}

impl fmt::Debug for TaskHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TaskHandle#{}", self.id)
    }
}

impl TaskHandle {
    /// 新建并登记句柄；取消标记由调用方创建，便于先写进子上下文再启动线程。
    pub fn new(cancel: Arc<AtomicBool>) -> Arc<TaskHandle> {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let handle = Arc::new(TaskHandle {
            id,
            cancel,
            inner: Mutex::new(Inner {
                status: RUNNING,
                output: String::new(),
                error: String::new(),
                joiner: None,
            }),
            done: Condvar::new(),
        });
        register(&handle);
        handle
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// 脚本里看到的文本：`任务#<id>`。
    pub fn display(&self) -> String {
        format!("任务#{}", self.id)
    }

    pub fn status(&self) -> i64 {
        self.lock().status
    }

    pub fn status_name(&self) -> &'static str {
        status_name(self.status())
    }

    /// 已完成任务的输出；未完成或失败时为空串。
    pub fn output(&self) -> String {
        let inner = self.lock();
        if inner.status == SUCCESS {
            inner.output.clone()
        } else {
            String::new()
        }
    }

    /// 失败原因；未失败（含取消）为空串。
    pub fn error(&self) -> String {
        let inner = self.lock();
        if inner.status == FAILED {
            inner.error.clone()
        } else {
            String::new()
        }
    }

    /// 置取消标记；已结束的任务不受影响。返回是否真的发出了取消。
    pub fn request_cancel(&self) -> bool {
        let inner = self.lock();
        if inner.status != RUNNING {
            return false;
        }
        self.cancel.store(true, Ordering::SeqCst);
        true
    }

    /// 在独立线程里执行任务体。名额已满或线程创建失败时，句柄直接进入失败状态。
    pub fn start<F>(self: &Arc<TaskHandle>, body: F)
    where
        F: FnOnce() -> TaskOutcome + Send + 'static,
    {
        let Some(slot) = reserve_thread() else {
            self.finish(
                FAILED,
                String::new(),
                format!("任务线程已达上限（{}）", crate::settings::MAX_ASYNC_THREADS),
            );
            return;
        };
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name("nebula-task".to_string())
            .spawn(move || {
                // 名额随线程一起释放；panic 也要把结果写回句柄，否则等待者会一直挂着。
                let _slot = slot;
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
                    Ok(outcome) => me.finish(outcome.status, outcome.output, outcome.error),
                    Err(payload) => me.finish(FAILED, String::new(), panic_text(payload)),
                }
            });
        match spawned {
            Ok(joiner) => {
                self.lock().joiner = Some(joiner);
                // 线程可能已经结束，补一次通知避免等待者错过唤醒。
                self.done.notify_all();
            }
            Err(e) => {
                self.finish(FAILED, String::new(), format!("任务线程创建失败：{}", e));
            }
        }
    }

    /// 等待任务结束：成功返回输出文本，失败/取消返回可 try 的错误文本，
    /// 超时返回「超时：任务等待超过 N ms」（任务继续运行，不 join）。
    pub fn wait(&self, timeout_ms: Option<u64>) -> Result<String, String> {
        let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
        let mut inner = self.lock();
        loop {
            if inner.status != RUNNING {
                let status = inner.status;
                let output = inner.output.clone();
                let error = inner.error.clone();
                let joiner = inner.joiner.take();
                drop(inner);
                // JoinHandle 只 join 一次：重复等待直接读缓存，不会重复收尾。
                if let Some(joiner) = joiner {
                    if let Err(payload) = joiner.join() {
                        let msg = panic_text(payload);
                        self.finish(FAILED, String::new(), msg.clone());
                        if self.status() == FAILED {
                            return Err(if self.error().is_empty() {
                                msg
                            } else {
                                self.error()
                            });
                        }
                    }
                }
                return match status {
                    SUCCESS => Ok(output),
                    CANCELLED => Err(if error.is_empty() {
                        "任务已取消".to_string()
                    } else {
                        error
                    }),
                    _ => Err(if error.is_empty() {
                        "任务执行失败".to_string()
                    } else {
                        error
                    }),
                };
            }
            inner = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(format!("超时：任务等待超过 {} ms", timeout_ms.unwrap_or(0)));
                    }
                    self.done
                        .wait_timeout(inner, deadline - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => self.done.wait(inner).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }

    /// 只在仍处于运行态时写终态；先到者胜，后到的结果丢弃。
    fn finish(&self, status: i64, output: String, error: String) {
        let mut inner = self.lock();
        if inner.status == RUNNING {
            inner.status = status;
            inner.output = output;
            inner.error = error;
        }
        drop(inner);
        self.done.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    let detail = if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知原因".to_string()
    };
    format!("任务线程异常：{}", detail)
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static TASKS: OnceLock<Mutex<HashMap<u64, Weak<TaskHandle>>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<u64, Weak<TaskHandle>>> {
    TASKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register(handle: &Arc<TaskHandle>) {
    let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= 128 {
        // 变量释放后句柄自然失效，顺手清掉弱引用已断的条目。
        map.retain(|_, weak| weak.strong_count() > 0);
    }
    map.insert(handle.id, Arc::downgrade(handle));
}

/// 按脚本文本 `任务#<id>` 查回句柄；变量释放后查不到。
pub fn lookup(text: &str) -> Option<Arc<TaskHandle>> {
    let id = parse_id(text)?;
    let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id).and_then(Weak::upgrade) {
        Some(handle) => Some(handle),
        None => {
            map.remove(&id);
            None
        }
    }
}

fn parse_id(text: &str) -> Option<u64> {
    let text = text.trim();
    let rest = text.strip_prefix("任务#")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u64>().ok()
}
