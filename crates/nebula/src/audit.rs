//! 审计日志（R6）：只追加的 JSON Lines，带哈希链与按大小轮转。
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

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use chrono::{Local, SecondsFormat};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_MAX_FILES: usize = 5;
pub const MAX_MAX_FILES: usize = 100;
pub const MAX_FIELDS: usize = 64;
pub const MAX_FIELD_KEY_BYTES: usize = 64;
pub const MAX_FIELD_VALUE_BYTES: usize = 512;
pub const MAX_EVENT_BYTES: usize = 64;
pub const MAX_ACTOR_BYTES: usize = 128;
pub const MAX_LINE_BYTES: usize = 64 * 1024;
const TAIL_SCAN_BYTES: usize = 128 * 1024;
const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// 远端审计转发配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConfig {
    /// 接收 JSON Lines 的 HTTP(S) 地址。
    pub url: String,
    /// 非空时以 `Authorization: Bearer <token>` 发送。
    pub token: Option<String>,
    /// 单次 HTTP 请求超时毫秒数，限制在 1 – 300000。
    pub timeout_ms: u64,
    /// 内存队列最多缓存的记录条数，至少 1。
    pub queue: usize,
}

struct Sink {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    max_bytes: u64,
    max_files: usize,
    seq: u64,
    last_hash: String,
}

struct State {
    sink: Option<Sink>,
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
            if let Ok(sink) = open_sink(Path::new(path), max_bytes, max_files) {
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

fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut cut = max;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text[..cut].to_string()
}

fn sensitive_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "private_key",
    ]
    .iter()
    .any(|needle| k.contains(needle))
        || key.contains("密码")
        || key.contains("密钥")
        || key.contains("令牌")
        || key.contains("口令")
        || key.contains("凭据")
}

fn sanitize_fields(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .take(MAX_FIELDS)
        .filter(|(k, _)| !k.trim().is_empty())
        .map(|(k, v)| {
            let key = truncate_bytes(k.trim(), MAX_FIELD_KEY_BYTES);
            let value = if sensitive_key(&key) {
                "***".to_string()
            } else {
                truncate_bytes(v, MAX_FIELD_VALUE_BYTES)
            };
            (key, value)
        })
        .collect()
}

fn now_ts() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn chain_hash(prev: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    hex(&h.finalize())
}

fn archive_path(base: &Path, index: usize) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(format!(".{}", index));
    PathBuf::from(os)
}

fn valid_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_tail(path: &Path) -> io::Result<Option<(u64, String)>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(None);
    }
    let start = len.saturating_sub(TAIL_SCAN_BYTES as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let Some(line) = text.lines().rev().find(|l| !l.trim().is_empty()) else {
        return Ok(None);
    };
    if line.len() > MAX_LINE_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "审计日志最后一行过长",
        ));
    }
    let value: Value = serde_json::from_str(line).map_err(|e| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("审计日志尾部不是合法 JSON：{e}"),
        )
    })?;
    let seq = value
        .get("seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "审计日志尾部缺少 seq"))?;
    let hash = value
        .get("hash")
        .and_then(Value::as_str)
        .filter(|s| valid_hash(s))
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "审计日志尾部缺少合法 hash"))?;
    Ok(Some((seq, hash.to_string())))
}

fn recover_tail(path: &Path) -> io::Result<Option<(u64, String)>> {
    if path.exists() && path.metadata()?.len() > 0 {
        // 当前文件非空时，尾部损坏必须报错；回退到 .1 会续写一条与损坏文件
        // 无法衔接的链，直到校验时才暴露。
        return read_tail(path);
    }
    let first_archive = archive_path(path, 1);
    if first_archive.exists() {
        return read_tail(&first_archive);
    }
    Ok(None)
}

fn open_log(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn open_sink(path: &Path, max_bytes: u64, max_files: usize) -> io::Result<Sink> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "审计文件路径为空"));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let (seq, last_hash) = match recover_tail(path)? {
        Some((seq, hash)) => (seq, hash),
        None => (0, GENESIS.to_string()),
    };
    if path.exists() && !path.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "审计路径不是文件"));
    }
    let file = open_log(path)?;
    let size = file.metadata()?.len();
    Ok(Sink {
        path: path.to_path_buf(),
        file: Some(file),
        size,
        max_bytes: max_bytes.clamp(1, MAX_MAX_BYTES),
        max_files: max_files.clamp(1, MAX_MAX_FILES),
        seq,
        last_hash,
    })
}

fn rotate(sink: &mut Sink) -> io::Result<()> {
    if let Some(mut f) = sink.file.take() {
        let _ = f.flush();
    }
    let oldest = archive_path(&sink.path, sink.max_files);
    if oldest.exists() {
        fs::remove_file(&oldest)?;
    }
    for i in (1..sink.max_files).rev() {
        let from = archive_path(&sink.path, i);
        if from.exists() {
            fs::rename(&from, archive_path(&sink.path, i + 1))?;
        }
    }
    if sink.path.exists() {
        fs::rename(&sink.path, archive_path(&sink.path, 1))?;
    }
    let file = open_log(&sink.path)?;
    sink.size = 0;
    sink.file = Some(file);
    Ok(())
}

/// 当前是否配置了审计文件。
pub fn enabled() -> bool {
    state().sink.is_some()
}

/// 当前审计文件路径；未配置时为 None。
pub fn current_file() -> Option<PathBuf> {
    state().sink.as_ref().map(|s| s.path.clone())
}

/// 配置审计文件。max_bytes 与 max_files 会被限制在安全范围内。
pub fn set_file(path: &Path, max_bytes: u64, max_files: usize) -> io::Result<()> {
    ensure_init();
    let sink = open_sink(path, max_bytes, max_files)?;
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
    let mut fields = sanitize_fields(fields);
    // serde_json 启用了 preserve_order，字段必须显式排序才能保证同一组字段
    // 在不同调用顺序下产生相同的被哈希正文。
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    let mut st = state();
    let actor = if actor.is_empty() {
        st.actor.clone()
    } else {
        actor
    };
    let Some(sink) = st.sink.as_mut() else {
        return Ok(());
    };
    let seq = sink.seq.saturating_add(1);
    let ts = now_ts();
    let mut obj = Map::new();
    obj.insert("seq".to_string(), json!(seq));
    obj.insert("ts".to_string(), Value::String(ts));
    obj.insert("event".to_string(), Value::String(event));
    obj.insert("outcome".to_string(), Value::String(outcome));
    obj.insert("actor".to_string(), Value::String(actor));
    if !fields.is_empty() {
        let mut map = Map::new();
        for (k, v) in fields {
            map.insert(k, Value::String(v));
        }
        obj.insert("fields".to_string(), Value::Object(map));
    }
    let body = serde_json::to_string(&Value::Object(obj.clone()))
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("审计序列化失败：{e}")))?;
    let hash = chain_hash(&sink.last_hash, &body);
    obj.insert("prev".to_string(), Value::String(sink.last_hash.clone()));
    obj.insert("hash".to_string(), Value::String(hash.clone()));
    let mut line = serde_json::to_string(&Value::Object(obj))
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("审计序列化失败：{e}")))?;
    line.push('\n');
    if line.len() > MAX_LINE_BYTES {
        return Err(io::Error::new(ErrorKind::InvalidData, "审计记录过长"));
    }
    if sink.max_bytes > 0 && sink.size > 0 && sink.size + line.len() as u64 > sink.max_bytes {
        rotate(sink)?;
    }
    let Some(file) = sink.file.as_mut() else {
        return Err(io::Error::new(ErrorKind::Other, "审计文件未打开"));
    };
    file.write_all(line.as_bytes())?;
    file.flush()?;
    sink.size += line.len() as u64;
    sink.seq = seq;
    sink.last_hash = hash;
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

/// 一次校验的结果。
#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub records: u64,
    pub bytes: u64,
    pub files: usize,
    pub first_seq: u64,
    /// 最旧的归档已被轮转删除，保留段无法回溯到创世哈希。
    pub truncated: bool,
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
}

impl VerifyReport {
    pub fn to_json(&self) -> Value {
        json!({
            "valid": true,
            "records": self.records,
            "bytes": self.bytes,
            "files": self.files,
            "first_seq": self.first_seq,
            "truncated": self.truncated,
            "first_ts": self.first_ts,
            "last_ts": self.last_ts,
        })
    }
}

/// 校验失败的定位信息。
#[derive(Debug, Clone)]
pub struct VerifyError {
    pub path: PathBuf,
    pub line: u64,
    pub reason: String,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.path.display(), self.line, self.reason)
    }
}

impl std::error::Error for VerifyError {}

fn invalid(path: &Path, line: u64, reason: impl Into<String>) -> VerifyError {
    VerifyError {
        path: path.to_path_buf(),
        line,
        reason: reason.into(),
    }
}

fn audit_files(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for i in 1..=MAX_MAX_FILES {
        let p = archive_path(path, i);
        if p.exists() {
            out.push((i, p));
        }
    }
    out.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
    let mut files: Vec<PathBuf> = out.into_iter().map(|(_, p)| p).collect();
    files.push(path.to_path_buf());
    files
}

/// 校验一个审计文件及其 .1/.2 归档。没有归档时从创世哈希开始校验。
pub fn verify(path: &Path) -> Result<VerifyReport, VerifyError> {
    if !path.exists() {
        return Err(invalid(path, 0, "审计日志不存在"));
    }
    let files = audit_files(path);
    let mut expected_prev = GENESIS.to_string();
    let mut expected_seq: u64 = 1;
    let mut records = 0u64;
    let mut first_seq: u64 = 0;
    let mut truncated = false;
    let mut bytes = 0u64;
    let mut first_ts: Option<String> = None;
    let mut last_ts: Option<String> = None;
    let mut seen_any = false;
    for file_path in &files {
        if !file_path.exists() {
            continue;
        }
        let file = File::open(file_path)
            .map_err(|e| invalid(file_path, 0, format!("无法打开审计文件：{e}")))?;
        let mut reader = BufReader::new(file);
        let mut buf = Vec::new();
        let mut line_no = 0u64;
        loop {
            buf.clear();
            let n = reader
                .read_until(b'\n', &mut buf)
                .map_err(|e| invalid(file_path, line_no + 1, format!("读取失败：{e}")))?;
            if n == 0 {
                break;
            }
            line_no += 1;
            bytes += n as u64;
            if buf.len() > MAX_LINE_BYTES {
                return Err(invalid(file_path, line_no, "记录超过 64 KiB 上限"));
            }
            let text = String::from_utf8_lossy(&buf);
            let text = text.trim_end_matches(['\r', '\n']);
            if text.trim().is_empty() {
                continue;
            }
            seen_any = true;
            let value: Value = serde_json::from_str(text)
                .map_err(|e| invalid(file_path, line_no, format!("不是合法 JSON：{e}")))?;
            let Some(mut obj) = value.as_object().cloned() else {
                return Err(invalid(file_path, line_no, "记录不是 JSON 对象"));
            };
            let hash = obj
                .remove("hash")
                .and_then(|v| v.as_str().map(str::to_string))
                .filter(|s| valid_hash(s))
                .ok_or_else(|| invalid(file_path, line_no, "缺少合法 hash"))?;
            let prev = obj
                .remove("prev")
                .and_then(|v| v.as_str().map(str::to_string))
                .ok_or_else(|| invalid(file_path, line_no, "缺少 prev"))?;
            if !valid_hash(&prev) {
                return Err(invalid(file_path, line_no, "prev 不是合法哈希"));
            }
            let seq = obj
                .get("seq")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid(file_path, line_no, "缺少 seq"))?;
            if records == 0 {
                // 轮转会丢弃最旧的归档。此时保留段的第一条 prev 指向已被删除
                // 的记录，无法再回溯到创世；只能校验保留段内部是否连续。
                if prev == GENESIS {
                    if seq != 1 {
                        return Err(invalid(
                            file_path,
                            line_no,
                            format!("首条 prev 为创世哈希但 seq={seq}"),
                        ));
                    }
                } else {
                    if seq == 1 {
                        return Err(invalid(
                            file_path,
                            line_no,
                            "首条 seq=1 但 prev 不是创世哈希",
                        ));
                    }
                    truncated = true;
                }
                first_seq = seq;
                expected_seq = seq;
                expected_prev = prev.clone();
            }
            if seq != expected_seq {
                return Err(invalid(
                    file_path,
                    line_no,
                    format!("seq 不连续：期望 {expected_seq}，实际 {seq}"),
                ));
            }
            if prev != expected_prev {
                return Err(invalid(
                    file_path,
                    line_no,
                    "prev 与上一条 hash 不匹配（链断裂或被改写）",
                ));
            }
            let body = serde_json::to_string(&Value::Object(obj))
                .map_err(|e| invalid(file_path, line_no, format!("重新序列化失败：{e}")))?;
            let got = chain_hash(&prev, &body);
            if got != hash {
                return Err(invalid(file_path, line_no, "hash 不匹配（记录被改写）"));
            }
            let ts = value
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if first_ts.is_none() {
                first_ts = Some(ts.clone());
            }
            last_ts = Some(ts);
            expected_prev = hash;
            expected_seq = expected_seq.saturating_add(1);
            records += 1;
        }
    }
    if !seen_any {
        return Err(invalid(path, 0, "审计日志为空"));
    }
    Ok(VerifyReport {
        records,
        bytes,
        files: files.iter().filter(|p| p.exists()).count(),
        first_seq,
        truncated,
        first_ts,
        last_ts,
    })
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
    use std::time::{SystemTime, UNIX_EPOCH};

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
        assert_eq!(report.first_seq, 8 - report.records + 1);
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
