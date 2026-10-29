//! Nebula 审计日志核心：只追加 JSON Lines、SHA-256 哈希链、按大小轮转、字段脱敏与链校验。
//!
//! 本 crate 是引擎（nebula::audit）与库管理器（nebula-pkg::audit）共用的实现，
//! 让两个工具写出同一种审计格式并共用同一套校验逻辑，同时避免 pkg 依赖引擎。
//! 只依赖 serde_json、sha2 与 chrono，不引入网络或引擎依赖。
//!
//! - Writer::open 打开（或恢复）审计文件，Writer::append 逐条追加；
//! - verify 从最旧归档到当前文件校验 seq 连续、prev 链接与 hash 重算；
//! - sanitize_fields 按字段名脱敏，scrub_text 处理 URL userinfo 与敏感查询参数。
//!
//! 记录格式：{"seq", "ts", "event", "outcome", "actor", "fields"?} 为被哈希正文，
//! hash = SHA-256(prev + "\n" + body)，随后追加 prev 与 hash 两个字段。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use chrono::{Local, SecondsFormat};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// 默认单文件上限：10 MiB。
pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 单文件上限的最大值：1 GiB。
pub const MAX_MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// 默认保留的归档数量。
pub const DEFAULT_MAX_FILES: usize = 5;
/// 归档数量的最大值。
pub const MAX_MAX_FILES: usize = 100;
/// 单条记录最多字段数。
pub const MAX_FIELDS: usize = 64;
/// 字段名最大字节数。
pub const MAX_FIELD_KEY_BYTES: usize = 64;
/// 字段值最大字节数。
pub const MAX_FIELD_VALUE_BYTES: usize = 512;
/// 事件名最大字节数。
pub const MAX_EVENT_BYTES: usize = 64;
/// 操作者最大字节数。
pub const MAX_ACTOR_BYTES: usize = 128;
/// 单行记录最大字节数（含换行）。
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// 创世哈希：64 个 0，第一条记录的 prev。
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const TAIL_SCAN_BYTES: usize = 128 * 1024;

/// 一个已打开的审计文件（带哈希链状态）。
#[derive(Debug)]
pub struct Writer {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    max_files: usize,
    seq: u64,
    last_hash: String,
}

impl Writer {
    /// 打开（不存在则创建）审计文件，并从尾部恢复 seq 与 last_hash。
    ///
    /// max_bytes 夹到 1 – MAX_MAX_BYTES，max_files 夹到 1 – MAX_MAX_FILES。
    pub fn open(path: impl AsRef<Path>, max_bytes: u64, max_files: usize) -> io::Result<Writer> {
        let path = path.as_ref();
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
        Ok(Writer {
            path: path.to_path_buf(),
            file,
            size,
            max_bytes: max_bytes.clamp(1, MAX_MAX_BYTES),
            max_files: max_files.clamp(1, MAX_MAX_FILES),
            seq,
            last_hash,
        })
    }

    /// 当前审计文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 最后一条记录的序号；空文件为 0。
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// 最后一条记录的 hash；空文件为创世哈希。
    pub fn last_hash(&self) -> &str {
        &self.last_hash
    }

    /// 追加一条记录，返回写入的完整 JSONL 行（含结尾换行），供调用方转发或记录。
    ///
    /// 字段按名排序、按名脱敏、过滤空名；超过单行上限或序列化失败返回错误。
    pub fn append(
        &mut self,
        event: &str,
        outcome: &str,
        actor: &str,
        fields: &[(&str, &str)],
    ) -> io::Result<String> {
        let event = truncate_bytes(event.trim(), MAX_EVENT_BYTES);
        if event.is_empty() {
            return Err(io::Error::new(ErrorKind::InvalidInput, "审计事件不能为空"));
        }
        let outcome = truncate_bytes(outcome.trim(), 32);
        let actor = truncate_bytes(actor.trim(), MAX_ACTOR_BYTES);

        let seq = self.seq.saturating_add(1);
        let mut obj = Map::new();
        obj.insert("seq".to_string(), json!(seq));
        obj.insert("ts".to_string(), Value::String(now_ts()));
        obj.insert("event".to_string(), Value::String(event));
        obj.insert("outcome".to_string(), Value::String(outcome));
        obj.insert("actor".to_string(), Value::String(actor));
        let mut fields = sanitize_fields(fields);
        // 字段按名排序后落盘，保证同一组字段在任何调用顺序下哈希一致。
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        if !fields.is_empty() {
            let mut map = Map::new();
            for (k, v) in fields {
                map.insert(k, Value::String(v));
            }
            obj.insert("fields".to_string(), Value::Object(map));
        }
        let body = serde_json::to_string(&Value::Object(obj.clone()))
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("审计序列化失败：{e}")))?;
        let hash = chain_hash(&self.last_hash, &body);
        obj.insert("prev".to_string(), Value::String(self.last_hash.clone()));
        obj.insert("hash".to_string(), Value::String(hash.clone()));
        let mut line = serde_json::to_string(&Value::Object(obj))
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("审计序列化失败：{e}")))?;
        line.push('\n');
        if line.len() > MAX_LINE_BYTES {
            return Err(io::Error::new(ErrorKind::InvalidData, "审计记录过长"));
        }
        if self.size > 0 && self.size + line.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(line.as_bytes())?;
        self.file.flush()?;
        self.size += line.len() as u64;
        self.seq = seq;
        self.last_hash = hash;
        Ok(line)
    }

    fn rotate(&mut self) -> io::Result<()> {
        let _ = self.file.flush();
        let oldest = archive_path(&self.path, self.max_files);
        if oldest.exists() {
            fs::remove_file(&oldest)?;
        }
        for i in (1..self.max_files).rev() {
            let from = archive_path(&self.path, i);
            if from.exists() {
                fs::rename(&from, archive_path(&self.path, i + 1))?;
            }
        }
        if self.path.exists() {
            fs::rename(&self.path, archive_path(&self.path, 1))?;
        }
        self.file = open_log(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

/// 按 UTF-8 边界截断到最多 max 字节。
pub fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut cut = max;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text[..cut].to_string()
}

/// 字段名是否属于敏感信息（大小写不敏感）。
pub fn sensitive_key(key: &str) -> bool {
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

/// 过滤空字段名、按名脱敏、截断并排序，返回可稳定序列化的字段列表。
pub fn sanitize_fields(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    let out: Vec<(String, String)> = fields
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
        .collect();
    out
}

/// 把文本中的 URL userinfo 与敏感查询参数值替换为 ***。
///
/// 只处理带 :// 的绝对 URL；user:pass@host 改写为 ***@host，
/// ?token=...&name=... 中敏感参数的值改写为 ***，其余原样保留。
pub fn scrub_text(text: &str) -> String {
    if !text.contains("://") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        out.push_str(&rest[..idx + 3]);
        let after = &rest[idx + 3..];
        let end = after
            .find(|c: char| {
                c == '/'
                    || c == '?'
                    || c == '#'
                    || c.is_whitespace()
                    || matches!(c, '"' | '\'' | ')' | ']' | '}' | '>' | '，' | '。')
            })
            .unwrap_or(after.len());
        let authority = &after[..end];
        match authority.rfind('@') {
            Some(at) => {
                out.push_str("***@");
                out.push_str(&authority[at + 1..]);
            }
            None => out.push_str(authority),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    scrub_query(&out)
}

fn scrub_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(q) = rest.find('?') {
        out.push_str(&rest[..q + 1]);
        let after = &rest[q + 1..];
        let end = after
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '"' | '\'' | ')' | ']' | '}' | '>' | '，' | '。' | '#')
            })
            .unwrap_or(after.len());
        let query = &after[..end];
        let mut first = true;
        for pair in query.split('&') {
            if !first {
                out.push('&');
            }
            first = false;
            match pair.split_once('=') {
                Some((key, _)) if sensitive_query_key(key) => {
                    out.push_str(key);
                    out.push_str("=***");
                }
                _ => out.push_str(pair),
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn sensitive_query_key(key: &str) -> bool {
    let k = key.trim().to_ascii_lowercase();
    [
        "password",
        "passwd",
        "pwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "access_token",
        "authorization",
        "auth",
        "credential",
        "private_key",
        "signature",
        "sig",
    ]
    .iter()
    .any(|needle| k == *needle || k.ends_with(&format!("_{needle}")))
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

/// 计算链哈希：SHA-256(prev + "\n" + body)，小写十六进制。
pub fn chain_hash(prev: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    hex(&h.finalize())
}

/// 归档文件路径：base.N。
pub fn archive_path(base: &Path, index: usize) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(format!(".{}", index));
    PathBuf::from(os)
}

/// 是否为 64 位十六进制哈希。
pub fn valid_hash(text: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir() -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nebula-audit-{}-{}-{}",
            std::process::id(),
            n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn chain_is_written_and_verified() {
        let dir = temp_dir();
        let path = dir.join("audit.jsonl");
        let mut w = Writer::open(&path, 4096, 2).unwrap();
        w.append(
            "pkg.install",
            "success",
            "np",
            &[("package", "a/b"), ("signed", "false")],
        )
        .unwrap();
        w.append("pkg.remove", "failure", "np", &[("package", "a/b")])
            .unwrap();
        let report = verify(&path).unwrap();
        assert_eq!(report.records, 2);
        assert_eq!(report.first_seq, 1);
        assert!(!report.truncated);
        let line = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
        assert_eq!(value["prev"], GENESIS);
        assert_eq!(value["fields"]["package"], "a/b");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_keeps_chain_and_marks_truncated() {
        let dir = temp_dir();
        let path = dir.join("audit.jsonl");
        let mut w = Writer::open(&path, 420, 1).unwrap();
        for i in 0..8 {
            w.append("tick", "success", "test", &[("i", &i.to_string())])
                .unwrap();
        }
        assert!(archive_path(&path, 1).exists());
        let report = verify(&path).unwrap();
        assert!(report.records > 0);
        assert!(report.records < 8);
        assert!(report.truncated);
        assert!(report.first_seq > 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_record_is_detected() {
        let dir = temp_dir();
        let path = dir.join("audit.jsonl");
        let mut w = Writer::open(&path, 4096, 2).unwrap();
        w.append("tick", "success", "test", &[("a", "1")]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("\"a\":\"1\"", "\"a\":\"2\"")).unwrap();
        let err = verify(&path).unwrap_err();
        assert_eq!(err.line, 1);
        assert!(err.reason.contains("hash 不匹配"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_tail_is_rejected_on_open() {
        let dir = temp_dir();
        let path = dir.join("audit.jsonl");
        let mut w = Writer::open(&path, 4096, 2).unwrap();
        w.append("tick", "success", "test", &[("a", "1")]).unwrap();
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{not json}\n");
        fs::write(&path, text).unwrap();
        assert!(Writer::open(&path, 4096, 2).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fields_are_redacted_and_limited() {
        let out = sanitize_fields(&[
            ("token", "abc"),
            ("note", "ok"),
            ("", "dropped"),
            ("密码", "p"),
        ]);
        // 保持调用方顺序；排序由 Writer::append 落盘前完成。
        assert_eq!(
            out,
            vec![
                ("token".to_string(), "***".to_string()),
                ("note".to_string(), "ok".to_string()),
                ("密码".to_string(), "***".to_string()),
            ]
        );
        let long = "x".repeat(MAX_FIELD_VALUE_BYTES + 10);
        let out = sanitize_fields(&[("k", long.as_str())]);
        assert_eq!(out[0].1.len(), MAX_FIELD_VALUE_BYTES);
    }

    #[test]
    fn scrub_text_hides_userinfo_and_secrets() {
        assert_eq!(
            scrub_text("https://alice:s3cret@example.com/a.zip"),
            "https://***@example.com/a.zip"
        );
        let text = scrub_text("下载失败：https://example.com/x?token=abc&name=demo");
        assert!(text.contains("token=***"));
        assert!(text.contains("name=demo"));
        assert!(!text.contains("abc"));
        assert_eq!(scrub_text("plain text"), "plain text");
        assert_eq!(scrub_text("git@github.com:a/b"), "git@github.com:a/b");
    }
}
