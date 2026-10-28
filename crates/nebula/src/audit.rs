//! 审计日志（R6）：只追加的 JSON Lines，带哈希链与按大小轮转。
//!
//! 设计取舍：
//! - 默认关闭。只有设置环境变量 NEBULA_AUDIT_FILE 或调用 set_file 后才写文件，
//!   避免库被嵌入测试/短生命周期进程时产生副作用。
//! - 每条记录包含 seq、ts、event、outcome、actor、fields、prev、hash；
//!   hash = SHA-256(prev + "\n" + 不含 prev/hash 的规范化 JSON)。
//! - 轮转沿用 logger 的 .1/.2 命名，链在文件之间连续；verify 按从旧到新校验。
//! - 字段级脱敏：password/secret/token/密钥/密码/令牌/cookie/authorization 等
//!   一律写成 ***，不记录原始值。
//! - 文件只追加（OpenOptions::append），不提供删除/改写 API。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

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

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn ensure_init() {
    INIT.get_or_init(|| {
        let actor = env("NEBULA_AUDIT_ACTOR").unwrap_or_else(|| "engine".to_string());
        let mut state = State { sink: None, actor };
        if let Some(path) = env("NEBULA_AUDIT_FILE") {
            let max_bytes = env("NEBULA_AUDIT_MAX_BYTES")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(DEFAULT_MAX_BYTES)
                .clamp(1, MAX_MAX_BYTES);
            let max_files = env("NEBULA_AUDIT_MAX_FILES")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(DEFAULT_MAX_FILES)
                .clamp(1, MAX_MAX_FILES);
            if let Ok(sink) = open_sink(Path::new(&path), max_bytes, max_files) {
                state.sink = Some(sink);
            }
        }
        let cell = STATE.get_or_init(|| Mutex::new(state));
        // 如果 STATE 已被并发初始化抢先，保留先到的状态。
        let _ = cell;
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

/// 关闭审计文件输出（之后 record 为无操作）。
pub fn close_file() {
    if STATE.get().is_some() {
        state().sink = None;
    }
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
    Ok(())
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
