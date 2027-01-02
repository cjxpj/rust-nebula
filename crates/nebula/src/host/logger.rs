//! 结构化日志（S8）：级别、字段、trace/span 上下文、JSON Lines 与文本两种格式、
//! 以及按大小轮转的文件输出。

use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// 单个日志文件默认上限：10 MiB。
pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 默认保留的历史文件个数。
pub const DEFAULT_MAX_FILES: usize = 5;
/// 单文件上限的硬上限：1 GiB。
pub const MAX_MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// 历史文件个数的硬上限。
pub const MAX_MAX_FILES: usize = 100;
/// 单条日志内容的字节上限，超长截断并标记 truncated。
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// 日志级别，数值越大越严重。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace = 0,
    Debug = 1,
    Info = 2,
    Warn = 3,
    Error = 4,
    Off = 5,
}

impl Level {
    /// 解析级别名，接受英文与中文别名。
    pub fn parse(text: &str) -> Option<Level> {
        match text.trim().to_ascii_lowercase().as_str() {
            "trace" | "跟踪" => Some(Level::Trace),
            "debug" | "调试" => Some(Level::Debug),
            "info" | "information" | "信息" => Some(Level::Info),
            "warn" | "warning" | "警告" => Some(Level::Warn),
            "error" | "err" | "错误" => Some(Level::Error),
            "off" | "none" | "silent" | "关闭" => Some(Level::Off),
            _ => None,
        }
    }

    /// 级别名（小写英文，写进 JSON 与文本）。
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "trace",
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
            Level::Off => "off",
        }
    }

    fn from_u8(v: u8) -> Level {
        match v {
            0 => Level::Trace,
            1 => Level::Debug,
            2 => Level::Info,
            3 => Level::Warn,
            4 => Level::Error,
            _ => Level::Off,
        }
    }
}

/// 输出格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// 2026-10-28T14:20:23.153+08:00 INFO  `[目标]` 消息 key=value
    Text,
    /// 每行一个 JSON 对象。
    Json,
}

impl Format {
    /// 解析格式名，接受 json/jsonl/文本/text。
    pub fn parse(text: &str) -> Option<Format> {
        match text.trim().to_ascii_lowercase().as_str() {
            "json" | "jsonl" | "json-line" | "jsonlines" => Some(Format::Json),
            "text" | "plain" | "line" | "文本" => Some(Format::Text),
            _ => None,
        }
    }

    /// 格式名。
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Text => "text",
        }
    }
}

struct Sink {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    max_files: usize,
}

struct State {
    format: Format,
    stdout: bool,
    sink: Option<Sink>,
}

impl State {
    fn open_sink(&mut self, path: &Path, max_bytes: u64, max_files: usize) -> io::Result<()> {
        let max_bytes = max_bytes.clamp(1, MAX_MAX_BYTES);
        let max_files = max_files.min(MAX_MAX_FILES);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        self.sink = Some(Sink {
            path: path.to_path_buf(),
            file,
            size,
            max_bytes,
            max_files,
        });
        Ok(())
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);

fn initial_state() -> State {
    let level = Level::parse(&crate::host::settings::log_level()).unwrap_or(Level::Info);
    let format = Format::parse(&crate::host::settings::log_format()).unwrap_or(Format::Text);
    let stdout = crate::host::settings::log_stdout();
    let max_bytes = crate::host::settings::log_max_bytes().clamp(1, MAX_MAX_BYTES);
    let max_files = crate::host::settings::log_max_files().min(MAX_MAX_FILES);

    let mut state = State {
        format,
        stdout,
        sink: None,
    };
    if let Some(path) = crate::host::settings::log_file() {
        // 文件打不开时退回纯标准输出，不因为日志配置让引擎起不来。
        let _ = state.open_sink(Path::new(&path), max_bytes, max_files);
    }
    LEVEL.store(level as u8, Ordering::Relaxed);
    state
}

fn state() -> MutexGuard<'static, State> {
    let cell = STATE.get_or_init(|| Mutex::new(initial_state()));
    cell.lock().unwrap_or_else(|e| e.into_inner())
}

/// 当前生效的日志级别。
pub fn current_level() -> Level {
    Level::from_u8(LEVEL.load(Ordering::Relaxed))
}

/// 设置日志级别，返回设置前的级别。
pub fn set_level(level: Level) -> Level {
    let old = current_level();
    LEVEL.store(level as u8, Ordering::Relaxed);
    old
}

/// 修改输出格式。
pub fn set_format(format: Format) {
    state().format = format;
}

/// 开关标准输出（false 时只写文件）。
pub fn set_stdout(enabled: bool) {
    state().stdout = enabled;
}

/// 配置轮转日志文件；已存在的文件按大小继续追加。
pub fn set_file(path: &Path, max_bytes: u64, max_files: usize) -> io::Result<()> {
    state().open_sink(path, max_bytes, max_files)
}

/// 关闭文件输出（继续写标准输出）。
pub fn close_file() {
    if let Some(cell) = STATE.get() {
        cell.lock().unwrap_or_else(|e| e.into_inner()).sink = None;
    }
}

/// 当前日志文件路径（未配置文件时为空）。
pub fn current_file() -> Option<PathBuf> {
    state().sink.as_ref().map(|s| s.path.clone())
}

thread_local! {
    static CTX: RefCell<TraceCtx> = const { RefCell::new(TraceCtx {
        trace: None,
        spans: Vec::new(),
    }) };
}

struct TraceCtx {
    trace: Option<String>,
    spans: Vec<(String, String)>,
}

/// 生成 n 字节的随机十六进制串（失败时退化为时间戳）。
fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    if rand::rngs::OsRng.try_fill_bytes(&mut buf).is_ok() {
        let mut out = String::with_capacity(bytes * 2);
        for b in buf {
            out.push_str(&format!("{:02x}", b));
        }
        out
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        format!("{:016x}", nanos)
    }
}

/// 开始一个追踪，返回 trace_id（32 位十六进制）。重复调用会替换当前追踪。
pub fn trace_begin(_name: &str) -> String {
    let id = random_hex(16);
    CTX.with(|c| {
        let mut c = c.borrow_mut();
        c.trace = Some(id.clone());
        c.spans.clear();
    });
    id
}

/// 当前 trace_id。
pub fn trace_current() -> Option<String> {
    CTX.with(|c| c.borrow().trace.clone())
}

/// 结束当前追踪，返回被结束的 trace_id。
pub fn trace_end() -> Option<String> {
    CTX.with(|c| {
        let mut c = c.borrow_mut();
        c.spans.clear();
        c.trace.take()
    })
}

/// 开始一个 span，返回 span_id（16 位十六进制）。没有追踪时先自动开启一个。
pub fn span_begin(name: &str) -> String {
    if trace_current().is_none() {
        let _ = trace_begin("自动追踪");
    }
    let id = random_hex(8);
    CTX.with(|c| c.borrow_mut().spans.push((name.to_string(), id.clone())));
    id
}

/// 结束最近一个 span，返回 (名称, span_id)。
pub fn span_end() -> Option<(String, String)> {
    CTX.with(|c| c.borrow_mut().spans.pop())
}

/// 当前 span（名称, span_id）。
fn span_current() -> Option<(String, String)> {
    CTX.with(|c| c.borrow().spans.last().cloned())
}

fn timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%dT%H:%M:%S%.3f%:z")
        .to_string()
}

fn truncate_message(msg: &str) -> (String, bool) {
    if msg.len() <= MAX_MESSAGE_BYTES {
        return (msg.to_string(), false);
    }
    let mut cut = MAX_MESSAGE_BYTES;
    while cut > 0 && !msg.is_char_boundary(cut) {
        cut -= 1;
    }
    (msg[..cut].to_string(), true)
}

fn quote_value(text: &str) -> String {
    if text.is_empty() {
        "\"\"".to_string()
    } else if text
        .chars()
        .any(|c| c.is_whitespace() || c == '"' || c == '=')
    {
        format!("{:?}", text)
    } else {
        text.to_string()
    }
}

/// 写一条结构化日志。级别低于当前阈值时直接丢弃。
pub fn log(level: Level, target: &str, msg: &str, fields: &[(String, String)]) {
    if level == Level::Off || level < current_level() {
        return;
    }
    let ts = timestamp();
    let (msg, truncated) = truncate_message(msg);
    let trace = trace_current();
    let span = span_current();
    let scoped: Vec<(String, String)>;
    let fields = match crate::security::tenant::current() {
        Some(id) if !fields.iter().any(|(k, _)| k.eq_ignore_ascii_case("tenant")) => {
            scoped = {
                let mut v = fields.to_vec();
                v.push(("tenant".to_string(), id.as_str().to_string()));
                v
            };
            &scoped[..]
        }
        _ => fields,
    };

    let mut st = state();
    let line = match st.format {
        Format::Json => format!(
            "{}\n",
            json_record(
                &ts,
                level,
                target,
                &msg,
                fields,
                trace.as_deref(),
                span.as_ref(),
                truncated
            )
        ),
        Format::Text => format!(
            "{}\n",
            text_record(
                &ts,
                level,
                target,
                &msg,
                fields,
                trace.as_deref(),
                span.as_ref(),
                truncated
            )
        ),
    };
    if st.stdout {
        if level >= Level::Warn {
            let _ = io::stderr().write_all(line.as_bytes());
        } else {
            let _ = io::stdout().write_all(line.as_bytes());
        }
    }
    if let Some(sink) = st.sink.as_mut() {
        let _ = write_sink(sink, line.as_bytes());
    }
}

fn write_sink(sink: &mut Sink, line: &[u8]) -> io::Result<()> {
    if sink.max_bytes > 0 && sink.size + line.len() as u64 > sink.max_bytes && sink.size > 0 {
        rotate(sink)?;
    }
    sink.file.write_all(line)?;
    sink.file.flush()?;
    sink.size += line.len() as u64;
    Ok(())
}

fn archive_path(base: &Path, index: usize) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(format!(".{}", index));
    PathBuf::from(os)
}

fn rotate(sink: &mut Sink) -> io::Result<()> {
    let _ = sink.file.flush();
    if sink.max_files == 0 {
        sink.file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&sink.path)?;
        sink.size = 0;
        return Ok(());
    }
    let oldest = archive_path(&sink.path, sink.max_files);
    if oldest.exists() {
        let _ = fs::remove_file(&oldest);
    }
    for i in (1..sink.max_files).rev() {
        let from = archive_path(&sink.path, i);
        if from.exists() {
            let _ = fs::rename(&from, archive_path(&sink.path, i + 1));
        }
    }
    let _ = fs::rename(&sink.path, archive_path(&sink.path, 1));
    sink.file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&sink.path)?;
    sink.size = 0;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn json_record(
    ts: &str,
    level: Level,
    target: &str,
    msg: &str,
    fields: &[(String, String)],
    trace: Option<&str>,
    span: Option<&(String, String)>,
    truncated: bool,
) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("ts".into(), serde_json::Value::String(ts.to_string()));
    obj.insert(
        "level".into(),
        serde_json::Value::String(level.as_str().to_string()),
    );
    obj.insert("msg".into(), serde_json::Value::String(msg.to_string()));
    if !target.is_empty() {
        obj.insert(
            "target".into(),
            serde_json::Value::String(target.to_string()),
        );
    }
    if let Some(t) = trace {
        obj.insert("trace_id".into(), serde_json::Value::String(t.to_string()));
    }
    if let Some((name, id)) = span {
        obj.insert("span".into(), serde_json::Value::String(name.clone()));
        obj.insert("span_id".into(), serde_json::Value::String(id.clone()));
    }
    if !fields.is_empty() {
        let mut map = serde_json::Map::new();
        for (k, v) in fields {
            map.insert(k.clone(), serde_json::Value::String(v.clone()));
        }
        obj.insert("fields".into(), serde_json::Value::Object(map));
    }
    if truncated {
        obj.insert("truncated".into(), serde_json::Value::Bool(true));
    }
    serde_json::to_string(&serde_json::Value::Object(obj))
        .unwrap_or_else(|_| "{\"level\":\"error\",\"msg\":\"日志序列化失败\"}".to_string())
}

#[allow(clippy::too_many_arguments)]
fn text_record(
    ts: &str,
    level: Level,
    target: &str,
    msg: &str,
    fields: &[(String, String)],
    trace: Option<&str>,
    span: Option<&(String, String)>,
    truncated: bool,
) -> String {
    let mut out = String::with_capacity(msg.len() + 96);
    out.push_str(ts);
    out.push(' ');
    out.push_str(&level.as_str().to_uppercase());
    out.push(' ');
    if !target.is_empty() {
        out.push('[');
        out.push_str(target);
        out.push_str("] ");
    }
    out.push_str(msg);
    for (k, v) in fields {
        out.push(' ');
        out.push_str(k);
        out.push('=');
        out.push_str(&quote_value(v));
    }
    if let Some(t) = trace {
        out.push_str(" trace_id=");
        out.push_str(t);
    }
    if let Some((name, id)) = span {
        out.push_str(" span=");
        out.push_str(name);
        out.push_str(" span_id=");
        out.push_str(id);
    }
    if truncated {
        out.push_str(" truncated=true");
    }
    out
}

/// 值的类型名（用于错误提示）。
pub fn value_kind(value: &crate::runtime::core::value::Value) -> &'static str {
    match value {
        crate::runtime::core::value::Value::Null => "空值",
        crate::runtime::core::value::Value::Bool(_) => "布尔",
        crate::runtime::core::value::Value::Number(_) => "数值",
        crate::runtime::core::value::Value::Str(_) => "文本",
        crate::runtime::core::value::Value::Bytes(_) => "字节",
        crate::runtime::core::value::Value::List(_) => "列表",
        crate::runtime::core::value::Value::Tuple(_) => "参数组",
        crate::runtime::core::value::Value::Map(_) => "映射",
        crate::runtime::core::value::Value::Class(_) => "类实例",
        crate::runtime::core::value::Value::Func(_) => "函数",
        crate::runtime::core::value::Value::Ptr(_) => "指针",
        crate::runtime::core::value::Value::Time(_) => "时间",
        crate::runtime::core::value::Value::Error(_) => "错误",
        crate::runtime::core::value::Value::Result(_) => "结果",
        crate::runtime::core::value::Value::Task(_) => "任务",
        crate::runtime::core::value::Value::Ctx(_) => "上下文",
    }
}

/// 把内置函数传进来的 Map 参数转成日志字段。
pub fn fields_from_map(value: &crate::runtime::core::value::Value) -> Result<Vec<(String, String)>, String> {
    match value {
        crate::runtime::core::value::Value::Null => Ok(Vec::new()),
        crate::runtime::core::value::Value::Map(map) => Ok(map
            .iter()
            .map(|(k, v)| (k, crate::runtime::core::value::convert::any_to_string(&v)))
            .collect()),
        other => Err(format!(
            "日志字段必须是映射，得到的是 {}",
            value_kind(other)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_parse_accepts_aliases() {
        assert_eq!(Level::parse("INFO"), Some(Level::Info));
        assert_eq!(Level::parse(" 警告 "), Some(Level::Warn));
        assert_eq!(Level::parse("关闭"), Some(Level::Off));
        assert_eq!(Level::parse("verbose"), None);
    }

    #[test]
    fn level_ordering_is_stable() {
        assert!(Level::Trace < Level::Info);
        assert!(Level::Error > Level::Warn);
        assert_eq!(Level::from_u8(4), Level::Error);
    }

    #[test]
    fn format_parse_accepts_aliases() {
        assert_eq!(Format::parse("jsonl"), Some(Format::Json));
        assert_eq!(Format::parse("文本"), Some(Format::Text));
        assert_eq!(Format::parse("xml"), None);
    }

    #[test]
    fn long_messages_are_truncated_on_char_boundary() {
        let msg = "日".repeat(MAX_MESSAGE_BYTES);
        let (cut, truncated) = truncate_message(&msg);
        assert!(truncated);
        assert!(cut.len() <= MAX_MESSAGE_BYTES);
        assert!(cut.chars().all(|c| c == '日'));
    }

    #[test]
    fn text_record_contains_fields_and_context() {
        let fields = vec![
            ("用户".to_string(), "a b".to_string()),
            ("耗时".to_string(), "12".to_string()),
        ];
        let span = ("查询".to_string(), "00ff".to_string());
        let line = text_record(
            "2026-10-28T14:00:00.000+08:00",
            Level::Warn,
            "数据库",
            "慢查询",
            &fields,
            Some("abcd"),
            Some(&span),
            false,
        );
        assert!(line.starts_with("2026-10-28T14:00:00.000+08:00 WARN [数据库] 慢查询"));
        assert!(line.contains("用户=\"a b\""));
        assert!(line.contains("耗时=12"));
        assert!(line.contains("trace_id=abcd"));
        assert!(line.contains("span=查询 span_id=00ff"));
    }

    #[test]
    fn json_record_is_valid_json() {
        let fields = vec![("k".to_string(), "v".to_string())];
        let line = json_record(
            "t",
            Level::Error,
            "目标",
            "出错",
            &fields,
            Some("aa"),
            None,
            true,
        );
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["level"], "error");
        assert_eq!(v["msg"], "出错");
        assert_eq!(v["fields"]["k"], "v");
        assert_eq!(v["trace_id"], "aa");
        assert_eq!(v["truncated"], true);
    }

    #[test]
    fn archive_path_appends_index() {
        let p = archive_path(Path::new("app.log"), 3);
        assert_eq!(p.to_string_lossy(), "app.log.3");
    }
}
