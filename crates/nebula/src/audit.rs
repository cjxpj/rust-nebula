//! 审计日志（R6）：只追加的 JSON Lines，带哈希链与按大小轮转。
//!
//! 格式、轮转、脱敏与校验由共享 crate nebula-audit 实现（引擎与 nebula-pkg 共用），
//! 本模块保留引擎侧的设置初始化、远端转发与稳定公开 API。
//!
//! 设计取舍：
//! - 默认关闭。只有设置 crate::settings::AUDIT_FILE 或调用 set_file 后才写文件，
//!   避免库被嵌入测试/短生命周期进程时产生副作用。
//! - 每条记录包含 seq、ts、event、outcome、actor、fields、prev、hash；
//!   hash = SHA-256(prev + "\n" + 不含 prev/hash 的规范化 JSON)。
//! - 轮转沿用 logger 的 .1/.2 命名，链在文件之间连续；verify 按从旧到新校验。
//! - 字段级脱敏：password/secret/token/密钥/密码/令牌/cookie/authorization 等
//!   一律写成 ***，不记录原始值。
//! - 文件只追加（OpenOptions::append），不提供删除/改写 API。
//! - 可选远端转发：本地写成功后把同一行 JSON 投入有界队列，由后台单线程批量
//!   POST。远端失败只丢弃并计数，绝不回压或阻断本地审计与业务流程。

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use nebula_audit::{truncate_bytes, Writer};

pub use nebula_audit::{
    verify, VerifyError, VerifyReport, DEFAULT_MAX_BYTES, DEFAULT_MAX_FILES, MAX_ACTOR_BYTES,
    MAX_EVENT_BYTES, MAX_FIELD_KEY_BYTES, MAX_FIELD_VALUE_BYTES, MAX_FIELDS, MAX_LINE_BYTES,
    MAX_MAX_BYTES, MAX_MAX_FILES,
};

/// 远端审计转发配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConfig {
    /// 接收 JSON Lines 的 HTTP(S) 地址。
    pub url: String,
    /// 非空时以 Authorization: Bearer <token> 发送。
    pub token: Option<String>,
    /// 单次 HTTP 请求超时毫秒数，限制在 1 – 300000。
    pub timeout_ms: u64,
    /// 内存队列最多缓存的记录条数，至少 1。
    pub queue: usize,
}

struct State {
    sink: Option<Writer>,
    actor: String,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static INIT: OnceLock<()> = OnceLock::new();

fn ensure_init() {
    INIT.get_or_init(|| {
        let actor = match crate::settings::AUDIT_ACTOR.trim() {
            "" => "engine".to_string(),
            s => s.to_string(),
        };
        let mut state = State { sink: None, actor };
        if let Some(path) = crate::settings::AUDIT_FILE {
            let max_bytes = crate::settings::AUDIT_MAX_BYTES.clamp(1, MAX_MAX_BYTES);
            let max_files = crate::settings::AUDIT_MAX_FILES.clamp(1, MAX_MAX_FILES);
            if let Ok(sink) = Writer::open(path, max_bytes, max_files) {
                state.sink = Some(sink);
            }
        }
        let cell = STATE.get_or_init(|| Mutex::new(state));
        // 如果 STATE 已被并发初始化抢先，保留先到的状态。
        let _ = cell;
        // 配置只来自 Rust settings；首次初始化时按需启动远端 worker。
        #[cfg(not(target_arch = "wasm32"))]
        remote::init_from_settings();
    });
}

fn state() -> MutexGuard<'static, State> {
    ensure_init();
    let cell = STATE.get_or_init(|| {
        Mutex::new(State {
            sink: None,
            actor: "engine".to_string(),
        })
    });
    cell.lock().unwrap_or_else(|e| e.into_inner())
}

/// 当前是否配置了审计文件。
pub fn enabled() -> bool {
    state().sink.is_some()
}

/// 当前审计文件路径；未配置时为 None。
pub fn current_file() -> Option<PathBuf> {
    state().sink.as_ref().map(|s| s.path().to_path_buf())
}

/// 配置审计文件。max_bytes 与 max_files 会被限制在安全范围内。
pub fn set_file(path: &Path, max_bytes: u64, max_files: usize) -> io::Result<()> {
    ensure_init();
    let sink = Writer::open(path, max_bytes, max_files)?;
    state().sink = Some(sink);
    Ok(())
}

/// 关闭审计文件输出（之后 record 为无操作），并停止远端 worker。
pub fn close_file() {
    if STATE.get().is_some() {
        state().sink = None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    remote::close();
}

/// 配置远端审计转发；`None` 停止并 join 当前后台 worker。
///
/// 只影响远端转发，不改变本地文件与哈希链；`Some` 会替换已有配置。
#[cfg(not(target_arch = "wasm32"))]
pub fn set_remote(cfg: Option<RemoteConfig>) -> io::Result<()> {
    ensure_init();
    remote::set(cfg)
}

/// 配置远端审计转发；wasm 目标不支持后台线程，`Some` 返回 `Unsupported`。
#[cfg(target_arch = "wasm32")]
pub fn set_remote(cfg: Option<RemoteConfig>) -> io::Result<()> {
    match cfg {
        None => Ok(()),
        Some(_) => Err(io::Error::new(
            ErrorKind::Unsupported,
            "wasm 目标不支持远端审计转发",
        )),
    }
}

/// 当前是否有远端审计 worker 在运行。
#[cfg(not(target_arch = "wasm32"))]
pub fn remote_enabled() -> bool {
    ensure_init();
    remote::enabled()
}

/// 当前是否有远端审计 worker 在运行；wasm 目标恒为 false。
#[cfg(target_arch = "wasm32")]
pub fn remote_enabled() -> bool {
    false
}

/// 等待已入队记录发送完毕，然后停止并 join worker。
///
/// 超时返回 `TimedOut`，worker 保留继续发送；之后可再次 flush 或 `set_remote(None)`。
#[cfg(not(target_arch = "wasm32"))]
pub fn flush_remote(timeout: Duration) -> io::Result<()> {
    ensure_init();
    remote::flush(timeout)
}

/// 等待已入队记录发送完毕；wasm 目标没有远端 worker，直接返回 Ok。
#[cfg(target_arch = "wasm32")]
pub fn flush_remote(_timeout: Duration) -> io::Result<()> {
    Ok(())
}


/// 追加一条审计记录。未配置文件或非审计线程时返回 Ok。
pub fn record(event: &str, outcome: &str, actor: &str, fields: &[(&str, &str)]) -> io::Result<()> {
    let event = truncate_bytes(event.trim(), MAX_EVENT_BYTES);
    if event.is_empty() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "审计事件不能为空"));
    }
    let outcome = truncate_bytes(outcome.trim(), 32);
    let actor = truncate_bytes(actor.trim(), MAX_ACTOR_BYTES);
    let mut st = state();
    let actor = if actor.is_empty() {
        st.actor.clone()
    } else {
        actor
    };
    let Some(sink) = st.sink.as_mut() else {
        return Ok(());
    };
    let tenant_name = crate::tenant::current().map(|id| id.as_str().to_string());
    let scoped: Vec<(&str, &str)>;
    let fields = match tenant_name.as_deref() {
        Some(name) if !fields.iter().any(|(k, _)| k.eq_ignore_ascii_case("tenant")) => {
            scoped = {
                let mut v = fields.to_vec();
                v.push(("tenant", name));
                v
            };
            &scoped[..]
        }
        _ => fields,
    };
    let line = sink.append(&event, &outcome, &actor, fields)?;
    // 本地链已落盘后再投递远端；try_send 不阻塞，失败只计 dropped。
    #[cfg(not(target_arch = "wasm32"))]
    remote::forward(&line);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
mod remote {
    use std::io::{self, ErrorKind};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use crate::logger::{self, Level};

    use super::RemoteConfig;

    const MAX_BATCH_LINES: usize = 100;
    const MAX_BATCH_BYTES: usize = 256 * 1024;
    const MAX_TIMEOUT_MS: u64 = 300_000;

    static SLOT: OnceLock<Mutex<Option<Worker>>> = OnceLock::new();
    static DROPPED: AtomicU64 = AtomicU64::new(0);
    static SENT: AtomicU64 = AtomicU64::new(0);
    static FAILED: AtomicU64 = AtomicU64::new(0);

    struct Pending {
        count: Mutex<usize>,
        cv: Condvar,
    }

    impl Pending {
        fn new() -> Pending {
            Pending {
                count: Mutex::new(0),
                cv: Condvar::new(),
            }
        }

        fn add(&self) {
            let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
            *count = count.saturating_add(1);
        }

        fn done(&self, n: usize) {
            let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
            *count = count.saturating_sub(n);
            self.cv.notify_all();
        }

        /// 等到 count 归零；超时返回 false。
        fn wait(&self, timeout: Duration) -> bool {
            let deadline = Instant::now().checked_add(timeout);
            let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if *count == 0 {
                    return true;
                }
                let Some(deadline) = deadline else {
                    count = self.cv.wait(count).unwrap_or_else(|e| e.into_inner());
                    continue;
                };
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                let remaining = deadline.saturating_duration_since(now);
                let (guard, result) = self
                    .cv
                    .wait_timeout(count, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                count = guard;
                if result.timed_out() && *count > 0 {
                    return false;
                }
            }
        }
    }

    struct Worker {
        tx: Option<SyncSender<String>>,
        join: Option<JoinHandle<()>>,
        pending: Arc<Pending>,
    }

    impl Worker {
        fn start(cfg: RemoteConfig) -> io::Result<Worker> {
            let url = cfg.url.trim().to_string();
            if url.is_empty() {
                return Err(io::Error::new(ErrorKind::InvalidInput, "远端审计地址为空"));
            }
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "远端审计地址必须以 http:// 或 https:// 开头",
                ));
            }
            let timeout_ms = cfg.timeout_ms.clamp(1, MAX_TIMEOUT_MS);
            let queue = cfg.queue.max(1);
            let token = cfg.token.filter(|t| !t.trim().is_empty());
            let (tx, rx) = mpsc::sync_channel::<String>(queue);
            let pending = Arc::new(Pending::new());
            let worker_pending = Arc::clone(&pending);
            let join = thread::Builder::new()
                .name("nebula-audit-remote".to_string())
                .spawn(move || run(rx, url, token, timeout_ms, worker_pending))?;
            Ok(Worker {
                tx: Some(tx),
                join: Some(join),
                pending,
            })
        }

        fn stop(mut self) {
            // 丢弃发送端后 worker 会先排空已入队记录，再在 recv 返回 Err 时退出。
            self.tx.take();
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            // 兜底路径：不 panic，也不把发送端留到进程退出。
            self.tx.take();
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn slot() -> &'static Mutex<Option<Worker>> {
        SLOT.get_or_init(|| Mutex::new(None))
    }

    /// 上报一行已成功写入本地链的 JSON；队列满或 worker 已退出时只计 dropped。
    pub(super) fn forward(line: &str) {
        let guard = slot().lock().unwrap_or_else(|e| e.into_inner());
        let Some(worker) = guard.as_ref() else {
            return;
        };
        let Some(tx) = worker.tx.as_ref() else {
            return;
        };
        // 先计数再投递，worker 的 done 永远不会把计数减成负数。
        worker.pending.add();
        match tx.try_send(line.to_string()) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                worker.pending.done(1);
                let dropped = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
                // 队列满可能连续发生，只记录首次与每 1024 次，避免日志反压。
                if dropped == 1 || dropped % 1024 == 0 {
                    logger::log(
                        Level::Warn,
                        "audit.remote",
                        "远端审计队列已满或已关闭，记录已丢弃",
                        &[("dropped".to_string(), dropped.to_string())],
                    );
                }
            }
        }
    }

    pub(super) fn enabled() -> bool {
        slot().lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    fn take() -> Option<Worker> {
        slot().lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub(super) fn close() {
        if let Some(worker) = take() {
            worker.stop();
        }
    }

    pub(super) fn set(cfg: Option<RemoteConfig>) -> io::Result<()> {
        // 先构建新 worker 再替换；构建失败时保留旧配置继续工作。
        let new = match cfg {
            Some(cfg) => Some(Worker::start(cfg)?),
            None => None,
        };
        let old = {
            let mut guard = slot().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, new)
        };
        if let Some(old) = old {
            old.stop();
        }
        Ok(())
    }

    /// 首次初始化时按 settings 启动 worker；配置无效只记警告，不影响本地审计。
    pub(super) fn init_from_settings() {
        let Some(url) = crate::settings::AUDIT_REMOTE_URL else {
            return;
        };
        let cfg = RemoteConfig {
            url: url.to_string(),
            token: crate::settings::AUDIT_REMOTE_TOKEN.map(str::to_string),
            timeout_ms: crate::settings::AUDIT_REMOTE_TIMEOUT_MS,
            queue: crate::settings::AUDIT_REMOTE_QUEUE,
        };
        match Worker::start(cfg) {
            Ok(worker) => {
                let old = {
                    let mut guard = slot().lock().unwrap_or_else(|e| e.into_inner());
                    guard.replace(worker)
                };
                if let Some(old) = old {
                    old.stop();
                }
            }
            Err(err) => logger::log(
                Level::Warn,
                "audit.remote",
                "远端审计配置无效，未启用",
                &[("error".to_string(), err.to_string())],
            ),
        }
    }

    /// 等待已入队记录处理完，再摘除并 join worker；超时则保留 worker 继续发送。
    pub(super) fn flush(timeout: Duration) -> io::Result<()> {
        let pending = {
            let guard = slot().lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(worker) => Arc::clone(&worker.pending),
                None => return Ok(()),
            }
        };
        if !pending.wait(timeout) {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "远端审计刷新超时，仍有记录未发送",
            ));
        }
        let worker = {
            let mut guard = slot().lock().unwrap_or_else(|e| e.into_inner());
            let same = guard
                .as_ref()
                .map(|w| Arc::ptr_eq(&w.pending, &pending))
                .unwrap_or(false);
            if same {
                guard.take()
            } else {
                None
            }
        };
        if let Some(worker) = worker {
            // 此时 pending 已归零；等待 join 只是等 worker 回到 recv 并看到通道关闭。
            worker.stop();
        }
        Ok(())
    }

    fn run(
        rx: Receiver<String>,
        url: String,
        token: Option<String>,
        timeout_ms: u64,
        pending: Arc<Pending>,
    ) {
        let timeout = Duration::from_millis(timeout_ms);
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout.min(Duration::from_secs(5)))
            .timeout_read(timeout)
            .timeout(timeout)
            // 不跟随 3xx，避免把 Bearer 令牌带到另一个地址；3xx 按失败丢弃。
            .redirects(0)
            .build();
        let auth = token.map(|t| format!("Bearer {t}"));
        let mut carry: Option<String> = None;
        loop {
            let first = match carry.take() {
                Some(line) => line,
                None => match rx.recv() {
                    Ok(line) => line,
                    Err(_) => break,
                },
            };
            let mut batch = Vec::with_capacity(MAX_BATCH_LINES);
            let mut bytes = first.len();
            batch.push(first);
            while batch.len() < MAX_BATCH_LINES {
                match rx.try_recv() {
                    Ok(line) => {
                        if bytes + line.len() > MAX_BATCH_BYTES {
                            // 放回下一批，保证单批不超过 256 KiB。
                            carry = Some(line);
                            break;
                        }
                        bytes += line.len();
                        batch.push(line);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => break,
                }
            }
            post(&agent, &url, auth.as_deref(), &batch);
            pending.done(batch.len());
        }
    }

    fn post(agent: &ureq::Agent, url: &str, auth: Option<&str>, batch: &[String]) {
        let mut body = String::new();
        for line in batch {
            body.push_str(line);
        }
        let mut request = agent
            .post(url)
            .set("Content-Type", "application/x-ndjson")
            .set(
                "User-Agent",
                concat!("nebula-audit/", env!("CARGO_PKG_VERSION")),
            );
        if let Some(auth) = auth {
            request = request.set("Authorization", auth);
        }
        let records = batch.len() as u64;
        match request.send_bytes(body.as_bytes()) {
            Ok(_) => {
                let sent = SENT.fetch_add(records, Ordering::Relaxed) + records;
                logger::log(
                    Level::Debug,
                    "audit.remote",
                    "远端审计批次已发送",
                    &[
                        ("records".to_string(), records.to_string()),
                        ("sent".to_string(), sent.to_string()),
                    ],
                );
            }
            Err(ureq::Error::Status(code, _)) => {
                let failed = FAILED.fetch_add(records, Ordering::Relaxed) + records;
                logger::log(
                    Level::Warn,
                    "audit.remote",
                    "远端审计返回非 2xx，该批次已丢弃",
                    &[
                        ("status".to_string(), code.to_string()),
                        ("records".to_string(), records.to_string()),
                        ("failed".to_string(), failed.to_string()),
                    ],
                );
            }
            Err(err) => {
                let failed = FAILED.fetch_add(records, Ordering::Relaxed) + records;
                logger::log(
                    Level::Warn,
                    "audit.remote",
                    "远端审计请求失败，该批次已丢弃",
                    &[
                        ("error".to_string(), err.to_string()),
                        ("records".to_string(), records.to_string()),
                        ("failed".to_string(), failed.to_string()),
                    ],
                );
            }
        }
    }
}

fn invalid(path: &Path, line: u64, reason: impl Into<String>) -> VerifyError {
    VerifyError {
        path: path.to_path_buf(),
        line,
        reason: reason.into(),
    }
}

/// 校验当前配置的审计文件。
pub fn verify_current() -> Result<VerifyReport, VerifyError> {
    let Some(path) = current_file() else {
        return Err(invalid(Path::new(""), 0, "未配置审计日志文件"));
    };
    verify(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use nebula_audit::{archive_path, sanitize_fields};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn temp_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "nebula-audit-{}-{}-{}",
            std::process::id(),
            nanos,
            tag
        ))
    }

    #[test]
    fn redacts_sensitive_fields_and_limits() {
        let fields = sanitize_fields(&[
            ("password", "hunter2"),
            ("token", "abc"),
            ("path", "C:/x"),
            ("", "drop"),
        ]);
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].1, "***");
        assert_eq!(fields[1].1, "***");
        assert_eq!(fields[2].1, "C:/x");
    }

    #[test]
    fn chain_and_rotation_are_verifiable() {
        let _g = lock();
        let dir = temp_path("chain");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.jsonl");
        set_file(&path, 380, 2).unwrap();
        for i in 0..8 {
            record(
                "config.write",
                "success",
                "tester",
                &[("path", &format!("C:/cfg/{i}.yaml")), ("password", "x")],
            )
            .unwrap();
        }
        close_file();
        let report = verify(&path).unwrap();
        assert!(report.records >= 1, "records={}", report.records);
        assert!(report.truncated, "oldest archives were rotated away");
        // 其它并行测试可能向同一个全局审计文件追加记录，first_seq 只保证有效且
        // 位于写过的事件范围内，不再假设文件里只有本测试的 8 条。
        assert!(report.first_seq >= 1, "first_seq={}", report.first_seq);
        assert!(report.files >= 2, "should rotate, files={}", report.files);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"password\":\"***\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_tail_is_not_silently_recovered_from_archive() {
        let _g = lock();
        let dir = temp_path("tail");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.jsonl");
        set_file(&path, 300, 2).unwrap();
        for i in 0..8 {
            record("test.event", "success", "tester", &[("i", &i.to_string())]).unwrap();
        }
        close_file();
        assert!(archive_path(&path, 1).exists(), "should rotate");
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("not-json\n");
        fs::write(&path, text).unwrap();
        let err = set_file(&path, 300, 2).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData, "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_record_is_detected() {
        let _g = lock();
        let dir = temp_path("tamper");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.jsonl");
        set_file(&path, 1024 * 1024, 2).unwrap();
        record("auth.login", "failure", "tester", &[("user", "alice")]).unwrap();
        close_file();
        let mut text = fs::read_to_string(&path).unwrap();
        text = text.replace("\"outcome\":\"failure\"", "\"outcome\":\"success\"");
        fs::write(&path, text).unwrap();
        let err = verify(&path).unwrap_err();
        assert!(err.reason.contains("hash"), "{}", err.reason);
        let _ = fs::remove_dir_all(&dir);
    }
}
