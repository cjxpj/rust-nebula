//! 流式 `multipart/form-data` 解析：普通字段留在内存，文件字段边读边写入
//! 每次请求独立的受管临时目录，避免把整个上传缓冲进内存。

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rand::rngs::OsRng;
use rand::RngCore;

use crate::host::settings;
use crate::base::fs::tempdir;

/// 单个 multipart 部分头部允许的最大字节数。
const MAX_PART_HEADER_BYTES: usize = 16 * 1024;
/// 起始 boundary 行允许的最大字节数。
const MAX_BOUNDARY_LINE_BYTES: usize = 1024;
/// 每次从底层读取的块大小。
const READ_CHUNK_BYTES: usize = 64 * 1024;
/// 流式正文总上限的硬上限；settings 与 `MULTIPART_MAX_BYTES` 都会被压到它以下。
pub const MAX_CONFIGURED_STREAM_BODY_BYTES: u64 = 1024 * 1024 * 1024;

/// 一次请求的解析上限，单位均为字节（文件个数除外）。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 整个请求正文（含 boundary 与头部）的上限。
    pub max_total: u64,
    /// 单个文件内容的上限。
    pub max_file: u64,
    /// 文件字段个数上限。
    pub max_files: usize,
    /// 单个普通字段内容的上限。
    pub max_field: u64,
}

impl Limits {
    /// 从 [`settings`] 读取限制；`MULTIPART_MAX_BYTES == 0` 时回退到
    /// `fallback_total`（通常是服务器的普通请求体上限）。
    ///
    /// `max_total` 还要与流式正文总上限取较小者，见 [`resolve_max_total`]。
    pub fn from_settings(fallback_total: usize) -> Limits {
        Limits::from_parts(
            settings::multipart_max_bytes(),
            settings::http_max_stream_body_bytes(),
            fallback_total,
            settings::multipart_max_file_bytes() as u64,
            settings::multipart_max_files(),
            settings::multipart_max_field_bytes() as u64,
        )
    }

    /// 用服务器实例的运行期上限构造；`configured_*` 为 0 时沿用各自的回退语义。
    pub fn from_parts(
        configured_multipart: usize,
        configured_stream: usize,
        fallback_total: usize,
        max_file: u64,
        max_files: usize,
        max_field: u64,
    ) -> Limits {
        Limits {
            max_total: resolve_max_total(
                configured_multipart,
                stream_body_limit_from(configured_stream),
                fallback_total,
            ),
            max_file,
            max_files,
            max_field,
        }
    }
}

/// 流式正文的配置总上限（字节）；0 表示不额外收紧，只保留硬上限。
///
/// 这一项只约束 chunked 读取器与 multipart 解析器；普通请求的定长正文仍然
/// 只受服务器的普通请求体上限约束。
pub fn stream_body_limit() -> u64 {
    stream_body_limit_from(settings::http_max_stream_body_bytes())
}

/// 按给定配置值计算流式正文上限；0 表示只保留硬上限。
pub fn stream_body_limit_from(configured: usize) -> u64 {
    if configured == 0 {
        MAX_CONFIGURED_STREAM_BODY_BYTES
    } else {
        (configured as u64).min(MAX_CONFIGURED_STREAM_BODY_BYTES)
    }
}

/// 计算一次 multipart 请求允许的正文总字节数。
///
/// `configured_multipart` 是 `MULTIPART_MAX_BYTES`，为 0 时回退到
/// `fallback_total`；结果同时被 `stream_cap` 与硬上限压低，且至少为 1，
/// 避免把"没配置"误解成"拒绝一切上传"。
pub fn resolve_max_total(configured_multipart: usize, stream_cap: u64, fallback: usize) -> u64 {
    let base = if configured_multipart == 0 {
        fallback as u64
    } else {
        configured_multipart as u64
    };
    base.min(stream_cap)
        .min(MAX_CONFIGURED_STREAM_BODY_BYTES)
        .max(1)
}

/// 结构化解析错误：HTTP 层据此返回 413 / 400 / 500。
#[derive(Debug)]
pub enum MultipartError {
    /// 超过总大小、单文件、文件个数或普通字段限制。
    TooLarge { what: &'static str, limit: u64 },
    /// 请求格式错误（boundary、头部、结束标记等）。
    BadRequest(&'static str),
    /// 临时文件或底层读取的 IO 错误。
    Io(io::Error),
}

impl std::fmt::Display for MultipartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MultipartError::TooLarge { what, limit } => {
                write!(f, "上传内容超过限制：{}（上限 {}）", what, limit)
            }
            MultipartError::BadRequest(reason) => write!(f, "multipart 格式错误：{}", reason),
            MultipartError::Io(e) => write!(f, "multipart 读取失败：{}", e),
        }
    }
}

impl std::error::Error for MultipartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MultipartError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for MultipartError {
    fn from(e: io::Error) -> Self {
        MultipartError::Io(e)
    }
}

/// 一个已落盘的上传文件。
#[derive(Debug, Clone)]
pub struct UploadFile {
    /// 表单字段名。
    pub field: String,
    /// 客户端提供的原始文件名（仅用于展示，绝不用于拼接路径）。
    pub filename: String,
    /// 临时目录中的绝对路径；请求结束后随目录一起删除。
    pub path: PathBuf,
    /// 文件字节数。
    pub size: u64,
    /// 该部分的 `Content-Type`（可缺省）。
    pub content_type: Option<String>,
}

/// 一次请求的全部上传结果。
#[derive(Debug, Default)]
pub struct Uploads {
    fields: HashMap<String, String>,
    files: Vec<UploadFile>,
    dir: Option<PathBuf>,
    /// 本请求已落盘字节的全局预算占用；随 Uploads 一起释放。
    spool: Option<Arc<SpoolBudget>>,
}

/// 流式上传在路由与鉴权之前落盘的全局字节预算。
///
/// 计数在所有连接间共享：未认证来源无法用少量连接把磁盘写满，
/// 超过预算的请求直接按 413 拒绝。占用随 `Uploads` 析构归还。
#[derive(Debug, Default)]
pub(crate) struct SpoolBudget {
    written: AtomicU64,
}

/// 所有在途请求当前占用的落盘字节。
static SPOOL_BYTES: AtomicU64 = AtomicU64::new(0);

impl SpoolBudget {
    fn new() -> Arc<SpoolBudget> {
        Arc::new(SpoolBudget::default())
    }

    /// 记录即将写入的字节；超过全局预算时回滚并返回 413 错误。
    fn reserve(&self, n: u64) -> Result<(), MultipartError> {
        if n == 0 {
            return Ok(());
        }
        let limit = crate::host::settings::multipart_spool_max_bytes();
        let total = SPOOL_BYTES.fetch_add(n, Ordering::SeqCst) + n;
        if total > limit {
            SPOOL_BYTES.fetch_sub(n, Ordering::SeqCst);
            return Err(MultipartError::TooLarge {
                what: "并发上传落盘总量",
                limit,
            });
        }
        self.written.fetch_add(n, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for SpoolBudget {
    fn drop(&mut self) {
        let used = self.written.load(Ordering::SeqCst);
        if used > 0 {
            SPOOL_BYTES.fetch_sub(used, Ordering::SeqCst);
        }
    }
}

impl Uploads {
    /// 普通字段（同名重复时后出现的覆盖先出现的）。
    pub fn fields(&self) -> &HashMap<String, String> {
        &self.fields
    }

    /// 单个普通字段。
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    /// 全部文件，按请求中的出现顺序。
    pub fn files(&self) -> &[UploadFile] {
        &self.files
    }

    /// 某个字段名下的第 `index` 个文件。
    pub fn file(&self, field: &str, index: usize) -> Option<&UploadFile> {
        self.files.iter().filter(|f| f.field == field).nth(index)
    }

    /// 临时目录（没有文件时为 `None`）。
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }
}

impl Drop for Uploads {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = tempdir::remove(&dir);
        }
    }
}

thread_local! {
    static CURRENT: std::cell::RefCell<Option<Uploads>> = const { std::cell::RefCell::new(None) };
}

/// 安装当前请求的上传上下文，返回之前的值（供 HTTP 连接作用域保存/恢复）。
pub fn set_current(uploads: Option<Uploads>) -> Option<Uploads> {
    CURRENT.with(|c| std::mem::replace(&mut *c.borrow_mut(), uploads))
}

/// 在存在上传上下文时执行 `f`。
pub fn with_current<T>(f: impl FnOnce(&Uploads) -> T) -> Option<T> {
    CURRENT.with(|c| c.borrow().as_ref().map(f))
}

/// 判断 `Content-Type` 的主类型是否为 `multipart/form-data`。
pub fn is_multipart_form_data(content_type: &str) -> bool {
    content_type
        .split(';')
        .next()
        .map(|s| s.trim().eq_ignore_ascii_case("multipart/form-data"))
        .unwrap_or(false)
}

/// 从 `Content-Type` 中提取合法的 boundary；缺失或非法返回 `None`。
pub fn boundary_from_content_type(content_type: &str) -> Option<String> {
    let mut parts = split_params(content_type).into_iter();
    if !parts
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    for part in parts {
        let Some((key, value)) = part.trim().split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("boundary") {
            let raw = value.trim();
            let boundary = parse_param_value(raw).ok()?;
            return if valid_boundary(&boundary) {
                Some(boundary)
            } else {
                None
            };
        }
    }
    None
}

fn valid_boundary(boundary: &str) -> bool {
    let len = boundary.len();
    (1..=70).contains(&len)
        && boundary
            .bytes()
            .all(|b| (0x20..=0x7e).contains(&b) && b != b'"')
        && !boundary.ends_with(' ')
}

/// 解析边界流：`reader` 必须只覆盖本次请求正文（调用方用 `take` 限定）。
pub fn parse_stream<R: Read>(
    reader: &mut R,
    boundary: &str,
    limits: &Limits,
) -> Result<Uploads, MultipartError> {
    parse_stream_with_temp_prefix(reader, boundary, limits, "上传")
}

/// 同 [`parse_stream`]，但可以指定临时目录前缀（测试用来确认清理行为）。
pub(crate) fn parse_stream_with_temp_prefix<R: Read>(
    reader: &mut R,
    boundary: &str,
    limits: &Limits,
    temp_prefix: &str,
) -> Result<Uploads, MultipartError> {
    if !valid_boundary(boundary) {
        return Err(MultipartError::BadRequest("boundary 不合法"));
    }
    let delim = format!("\r\n--{}", boundary).into_bytes();
    let start = format!("--{}", boundary);
    let start_end = format!("{}--", start);

    let mut scan = Scanner::new(reader, limits.max_total);
    let mut line = scan.read_line(MAX_BOUNDARY_LINE_BYTES)?;
    // 容忍正文开头的一个空行（部分客户端会多写一个 CRLF）。
    if line.is_empty() {
        line = scan.read_line(MAX_BOUNDARY_LINE_BYTES)?;
    }
    let first = trim_ascii_end(&line);
    if first == start_end.as_bytes() {
        return Ok(Uploads::default());
    }
    if first != start.as_bytes() {
        return Err(MultipartError::BadRequest("起始 boundary 不正确"));
    }

    let mut uploads = Uploads::default();
    // 本请求的落盘预算占用；错误路径上随 uploads 一起释放。
    let budget = SpoolBudget::new();
    uploads.spool = Some(budget.clone());
    // 临时目录惰性创建；guard 在错误路径上也会删除目录。
    let mut guard = TempGuard::default();

    loop {
        let header_bytes = scan.read_headers()?;
        let part = parse_part_headers(&header_bytes)?;
        let name = part
            .name
            .clone()
            .filter(|n| !n.is_empty())
            .ok_or(MultipartError::BadRequest("部分缺少字段名"))?;

        if let Some(filename) = part.filename {
            if uploads.files.len() >= limits.max_files {
                return Err(MultipartError::TooLarge {
                    what: "上传文件数量",
                    limit: limits.max_files as u64,
                });
            }
            let dir = match &guard.0 {
                Some(dir) => dir.clone(),
                None => {
                    let dir = tempdir::create(temp_prefix)?;
                    guard.0 = Some(dir.clone());
                    dir
                }
            };
            let path = dir.join(format!(
                "{}-{:016x}.bin",
                uploads.files.len(),
                OsRng.next_u64()
            ));
            let file = open_private(&path)?;
            let mut sink = FileSink::new(file, limits.max_file, budget.clone());
            let found = scan.consume_until(&delim, |chunk| sink.write(chunk))?;
            if !found {
                return Err(MultipartError::BadRequest("文件部分缺少结束 boundary"));
            }
            uploads.files.push(UploadFile {
                field: name,
                filename,
                path,
                size: sink.size,
                content_type: part.content_type,
            });
        } else {
            let mut data: Vec<u8> = Vec::new();
            let found = scan.consume_until(&delim, |chunk| {
                let total = data.len() as u64 + chunk.len() as u64;
                if total > limits.max_field {
                    return Err(MultipartError::TooLarge {
                        what: "普通字段",
                        limit: limits.max_field,
                    });
                }
                data.extend_from_slice(chunk);
                Ok(())
            })?;
            if !found {
                return Err(MultipartError::BadRequest("字段部分缺少结束 boundary"));
            }
            uploads
                .fields
                .insert(name, String::from_utf8_lossy(&data).into_owned());
        }

        match scan.take_exact(2)?.as_slice() {
            b"\r\n" => {}
            b"--" => {
                scan.skip_optional_crlf();
                break;
            }
            _ => return Err(MultipartError::BadRequest("boundary 后缺少 CRLF")),
        }
    }

    uploads.dir = guard.0.take();
    Ok(uploads)
}

struct TempGuard(Option<PathBuf>);

impl Default for TempGuard {
    fn default() -> Self {
        TempGuard(None)
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = tempdir::remove(&dir);
        }
    }
}

fn open_private(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

struct FileSink {
    file: File,
    size: u64,
    max: u64,
    budget: Arc<SpoolBudget>,
}

impl FileSink {
    fn new(file: File, max: u64, budget: Arc<SpoolBudget>) -> FileSink {
        FileSink {
            file,
            size: 0,
            max,
            budget,
        }
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), MultipartError> {
        let size = self.size + chunk.len() as u64;
        if size > self.max {
            return Err(MultipartError::TooLarge {
                what: "单个上传文件",
                limit: self.max,
            });
        }
        // 先占全局预算再写盘；预算不足时整次请求按 413 结束。
        self.budget.reserve(chunk.len() as u64)?;
        self.file.write_all(chunk)?;
        self.size = size;
        Ok(())
    }
}

/// 在长度受限的内部缓冲区上扫描分隔符并消费数据。
struct Scanner<'a, R: Read> {
    reader: &'a mut R,
    buf: Vec<u8>,
    eof: bool,
    total: u64,
    max_total: u64,
}

impl<'a, R: Read> Scanner<'a, R> {
    fn new(reader: &'a mut R, max_total: u64) -> Scanner<'a, R> {
        Scanner {
            reader,
            buf: Vec::new(),
            eof: false,
            total: 0,
            max_total,
        }
    }

    /// 再读一块到缓冲区；返回是否读到数据。
    fn refill(&mut self) -> Result<bool, MultipartError> {
        if self.eof {
            return Ok(false);
        }
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            match self.reader.read(&mut chunk) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(false);
                }
                Ok(n) => {
                    self.total += n as u64;
                    if self.total > self.max_total {
                        return Err(MultipartError::TooLarge {
                            what: "请求总大小",
                            limit: self.max_total,
                        });
                    }
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Ok(true);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(MultipartError::Io(e)),
            }
        }
    }

    /// 读取一行（不含 CRLF），长度超过 `max` 时返回 400。
    fn read_line(&mut self, max: usize) -> Result<Vec<u8>, MultipartError> {
        loop {
            if let Some(pos) = find_subslice(&self.buf, b"\r\n") {
                if pos > max {
                    return Err(MultipartError::BadRequest("行过长"));
                }
                let line = self.buf[..pos].to_vec();
                self.buf.drain(..pos + 2);
                return Ok(line);
            }
            if self.buf.len() > max {
                return Err(MultipartError::BadRequest("行过长"));
            }
            if !self.refill()? {
                return Err(MultipartError::BadRequest("行未结束"));
            }
        }
    }

    /// 读取一个部分的头部（不含结尾的空行），上限 [`MAX_PART_HEADER_BYTES`]。
    fn read_headers(&mut self) -> Result<Vec<u8>, MultipartError> {
        let mut headers: Vec<u8> = Vec::new();
        loop {
            // 头部可能跨任意多次底层读取，必须在累积缓冲区里找结束标记，
            // 不能只看本次读到的片段。
            headers.extend_from_slice(&self.buf);
            self.buf.clear();
            if let Some(pos) = find_subslice(&headers, b"\r\n\r\n") {
                if pos > MAX_PART_HEADER_BYTES {
                    return Err(MultipartError::BadRequest("部分头部过大"));
                }
                let rest = headers.split_off(pos + 4);
                headers.truncate(pos);
                self.buf = rest;
                return Ok(headers);
            }
            if headers.len() > MAX_PART_HEADER_BYTES {
                return Err(MultipartError::BadRequest("部分头部过大"));
            }
            if !self.refill()? {
                return Err(MultipartError::BadRequest("部分头部未结束"));
            }
        }
    }

    /// 消费到 `delim`（含）并丢弃分隔符；未找到返回 `false`。
    fn consume_until<F>(&mut self, delim: &[u8], mut sink: F) -> Result<bool, MultipartError>
    where
        F: FnMut(&[u8]) -> Result<(), MultipartError>,
    {
        loop {
            let found = loop {
                let Some(pos) = find_subslice(&self.buf, delim) else {
                    break None;
                };
                let suffix_end = pos + delim.len() + 2;
                if self.buf.len() < suffix_end {
                    if self.eof {
                        break None;
                    }
                    // 候选分隔符可能合法，先输出它前面的内容，保留候选再补数据。
                    if pos > 0 {
                        sink(&self.buf[..pos])?;
                        self.buf.drain(..pos);
                    }
                    if !self.refill()? {
                        // 已到 EOF；下一轮会因 self.eof 跳出。
                    }
                    continue;
                }
                match &self.buf[pos + delim.len()..suffix_end] {
                    b"\r\n" | b"--" => break Some(pos),
                    _ => {
                        // 不是分隔符：把它当内容。跳过其 CRLF，避免再次命中同一位置。
                        let take = pos + 2;
                        sink(&self.buf[..take])?;
                        self.buf.drain(..take);
                    }
                }
            };
            if let Some(pos) = found {
                sink(&self.buf[..pos])?;
                self.buf.drain(..pos + delim.len());
                return Ok(true);
            }
            // 保留 delim.len()-1 字节，防止分隔符跨两次读取。
            let keep = delim.len() - 1;
            if self.buf.len() > keep {
                let take = self.buf.len() - keep;
                sink(&self.buf[..take])?;
                self.buf.drain(..take);
            }
            if !self.refill()? {
                return Ok(false);
            }
        }
    }

    fn take_exact(&mut self, n: usize) -> Result<Vec<u8>, MultipartError> {
        while self.buf.len() < n {
            if !self.refill()? {
                return Err(MultipartError::BadRequest("请求正文提前结束"));
            }
        }
        let out = self.buf[..n].to_vec();
        self.buf.drain(..n);
        Ok(out)
    }

    /// 结束 boundary 后的 CRLF 可有可无；只在已经缓冲时消费，避免为等 epilogue 阻塞。
    fn skip_optional_crlf(&mut self) {
        if self.buf.starts_with(b"\r\n") {
            self.buf.drain(..2);
        }
    }
}

struct PartHeaders {
    name: Option<String>,
    filename: Option<String>,
    content_type: Option<String>,
}

fn parse_part_headers(raw: &[u8]) -> Result<PartHeaders, MultipartError> {
    let text =
        std::str::from_utf8(raw).map_err(|_| MultipartError::BadRequest("部分头部不是 UTF-8"))?;
    let mut disposition: Option<String> = None;
    let mut content_type: Option<String> = None;
    for line in text.split("\r\n") {
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once(':')
            .ok_or(MultipartError::BadRequest("部分头部缺少冒号"))?;
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "content-disposition" => {
                if disposition.is_some() {
                    return Err(MultipartError::BadRequest("重复的 Content-Disposition"));
                }
                disposition = Some(value.to_string());
            }
            "content-type" => {
                if content_type.is_none() {
                    content_type = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    let disposition = disposition.ok_or(MultipartError::BadRequest("缺少 Content-Disposition"))?;
    let part = parse_disposition(&disposition)?;
    Ok(PartHeaders {
        name: part.name,
        filename: part.filename,
        content_type,
    })
}

struct Disposition {
    name: Option<String>,
    filename: Option<String>,
}

fn parse_disposition(value: &str) -> Result<Disposition, MultipartError> {
    let mut parts = split_params(value).into_iter();
    let kind = parts.next().unwrap_or("").trim();
    if !kind.eq_ignore_ascii_case("form-data") {
        return Err(MultipartError::BadRequest(
            "Content-Disposition 不是 form-data",
        ));
    }
    let mut name = None;
    let mut filename = None;
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (key, raw) = part.split_once('=').ok_or(MultipartError::BadRequest(
            "Content-Disposition 参数缺少等号",
        ))?;
        let key = key.trim().to_ascii_lowercase();
        let value = parse_param_value(raw.trim())?;
        match key.as_str() {
            "name" => name = Some(value),
            "filename" => filename = Some(value),
            _ => {}
        }
    }
    Ok(Disposition { name, filename })
}

/// 按分号拆分参数，忽略引号内的分号。
fn split_params(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if in_quotes => escaped = true,
            b'"' => in_quotes = !in_quotes,
            b';' if !in_quotes => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// 解析参数值：支持双引号包裹与 `\\"` / `\\\\` 转义。
fn parse_param_value(raw: &str) -> Result<String, MultipartError> {
    if let Some(inner) = raw.strip_prefix('"') {
        let inner = inner
            .strip_suffix('"')
            .ok_or(MultipartError::BadRequest("参数引号未闭合"))?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some(next) => out.push(next),
                    None => return Err(MultipartError::BadRequest("参数转义不完整")),
                },
                '"' => return Err(MultipartError::BadRequest("参数包含未转义的引号")),
                _ => out.push(c),
            }
        }
        Ok(out)
    } else {
        Ok(raw.to_string())
    }
}

fn trim_ascii_end(mut line: &[u8]) -> &[u8] {
    while let Some((&last, rest)) = line.split_last() {
        if last == b' ' || last == b'\t' {
            line = rest;
        } else {
            break;
        }
    }
    line
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits {
            max_total: 1 << 20,
            max_file: 1 << 20,
            max_files: 8,
            max_field: 1 << 20,
        }
    }

    fn parse(body: &[u8], boundary: &str, limits: &Limits) -> Result<Uploads, MultipartError> {
        crate::api::test_support::isolated_app_dir();
        let mut cursor = io::Cursor::new(body);
        parse_stream(&mut cursor, boundary, limits)
    }

    fn push_part(
        out: &mut Vec<u8>,
        boundary: &str,
        disposition: &str,
        content_type: Option<&str>,
        data: &[u8],
    ) {
        out.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
        out.extend_from_slice(format!("Content-Disposition: {}\r\n", disposition).as_bytes());
        if let Some(ct) = content_type {
            out.extend_from_slice(format!("Content-Type: {}\r\n", ct).as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }

    fn finish(out: &mut Vec<u8>, boundary: &str) {
        out.extend_from_slice(format!("--{}--\r\n", boundary).as_bytes());
    }

    #[test]
    fn parses_field_and_file_and_cleans_up() {
        let b = "----nebula-test";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"标题\"",
            None,
            "你好".as_bytes(),
        );
        push_part(
            &mut body,
            b,
            "form-data; name=\"文件\"; filename=\"测试.txt\"",
            Some("text/plain"),
            b"hello\r\nworld",
        );
        finish(&mut body, b);

        let uploads = parse(&body, b, &limits()).unwrap();
        assert_eq!(uploads.field("标题"), Some("你好"));
        assert_eq!(uploads.files().len(), 1);
        let f = &uploads.files()[0];
        assert_eq!(f.field, "文件");
        assert_eq!(f.filename, "测试.txt");
        assert_eq!(f.size, 12);
        assert_eq!(f.content_type.as_deref(), Some("text/plain"));
        assert_eq!(std::fs::read(&f.path).unwrap(), b"hello\r\nworld");

        let path = f.path.clone();
        let dir = uploads.dir().unwrap().to_path_buf();
        assert!(path.exists());
        assert!(dir.exists());
        drop(uploads);
        crate::api::test_support::assert_removed(&path, "上传临时文件");
        crate::api::test_support::assert_removed(&dir, "上传临时目录");
    }

    #[test]
    fn parses_empty_file() {
        let b = "B";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"empty.bin\"",
            None,
            b"",
        );
        finish(&mut body, b);
        let uploads = parse(&body, b, &limits()).unwrap();
        let f = &uploads.files()[0];
        assert_eq!(f.size, 0);
        assert_eq!(std::fs::read(&f.path).unwrap(), b"");
        assert_eq!(uploads.dir().unwrap(), f.path.parent().unwrap());
    }

    #[test]
    fn keeps_boundary_lookalike_in_content() {
        let b = "B";
        let data = b"a\r\n--Bx\r\n--Bnot\r\nb";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"x.bin\"",
            None,
            data,
        );
        finish(&mut body, b);
        let uploads = parse(&body, b, &limits()).unwrap();
        assert_eq!(std::fs::read(&uploads.files()[0].path).unwrap(), data);
    }

    #[test]
    fn keeps_crlf_in_field_value() {
        let b = "B";
        let mut body = Vec::new();
        push_part(&mut body, b, "form-data; name=\"m\"", None, b"a\r\nb");
        finish(&mut body, b);
        let uploads = parse(&body, b, &limits()).unwrap();
        assert_eq!(uploads.field("m"), Some("a\r\nb"));
    }

    #[test]
    fn rejects_missing_final_boundary() {
        let b = "B";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"x\"",
            None,
            b"data",
        );
        let err = parse(&body, b, &limits()).unwrap_err();
        assert!(matches!(err, MultipartError::BadRequest(_)), "{err}");
    }

    #[test]
    fn rejects_wrong_start_boundary() {
        let mut body = Vec::new();
        push_part(&mut body, "OTHER", "form-data; name=\"a\"", None, b"1");
        finish(&mut body, "OTHER");
        let err = parse(&body, "B", &limits()).unwrap_err();
        assert!(matches!(err, MultipartError::BadRequest(_)), "{err}");
    }

    #[test]
    fn accepts_empty_multipart() {
        let uploads = parse(b"--B--\r\n", "B", &limits()).unwrap();
        assert!(uploads.fields().is_empty());
        assert!(uploads.files().is_empty());
        assert!(uploads.dir().is_none());
    }

    #[test]
    fn accepts_final_boundary_without_crlf() {
        let mut body = Vec::new();
        push_part(&mut body, "B", "form-data; name=\"a\"", None, b"1");
        body.extend_from_slice(b"--B--");
        let uploads = parse(&body, "B", &limits()).unwrap();
        assert_eq!(uploads.field("a"), Some("1"));
    }

    #[test]
    fn field_only_has_no_temp_dir() {
        let mut body = Vec::new();
        push_part(&mut body, "B", "form-data; name=\"a\"", None, b"1");
        finish(&mut body, "B");
        let uploads = parse(&body, "B", &limits()).unwrap();
        assert!(uploads.dir().is_none());
        assert!(uploads.files().is_empty());
    }

    #[test]
    fn total_limit_is_enforced() {
        let mut body = Vec::new();
        push_part(&mut body, "B", "form-data; name=\"a\"", None, b"0123456789");
        finish(&mut body, "B");
        let mut lim = limits();
        lim.max_total = 16;
        let err = parse(&body, "B", &lim).unwrap_err();
        match err {
            MultipartError::TooLarge { what, .. } => assert_eq!(what, "请求总大小"),
            other => panic!("expected total limit, got {other}"),
        }
    }

    #[test]
    fn file_limit_is_enforced() {
        let mut body = Vec::new();
        push_part(
            &mut body,
            "B",
            "form-data; name=\"f\"; filename=\"x\"",
            None,
            b"12345",
        );
        finish(&mut body, "B");
        let mut lim = limits();
        lim.max_file = 4;
        let err = parse(&body, "B", &lim).unwrap_err();
        match err {
            MultipartError::TooLarge { what, .. } => assert_eq!(what, "单个上传文件"),
            other => panic!("expected file limit, got {other}"),
        }
    }

    #[test]
    fn file_count_limit_is_enforced() {
        let mut body = Vec::new();
        for i in 0..2 {
            push_part(
                &mut body,
                "B",
                &format!("form-data; name=\"f{i}\"; filename=\"x{i}\""),
                None,
                b"",
            );
        }
        finish(&mut body, "B");
        let mut lim = limits();
        lim.max_files = 1;
        let err = parse(&body, "B", &lim).unwrap_err();
        match err {
            MultipartError::TooLarge { what, .. } => assert_eq!(what, "上传文件数量"),
            other => panic!("expected file count limit, got {other}"),
        }
    }

    #[test]
    fn field_limit_is_enforced() {
        let mut body = Vec::new();
        push_part(&mut body, "B", "form-data; name=\"a\"", None, b"abcd");
        finish(&mut body, "B");
        let mut lim = limits();
        lim.max_field = 3;
        let err = parse(&body, "B", &lim).unwrap_err();
        match err {
            MultipartError::TooLarge { what, .. } => assert_eq!(what, "普通字段"),
            other => panic!("expected field limit, got {other}"),
        }
    }

    #[test]
    fn parses_with_one_byte_reads() {
        crate::api::test_support::isolated_app_dir();
        struct Trickle<R>(R);
        impl<R: Read> Read for Trickle<R> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if buf.is_empty() {
                    return Ok(0);
                }
                self.0.read(&mut buf[..1])
            }
        }
        let b = "----trickle";
        let data = b"line1\r\nline2--not-a-boundary";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"x\"",
            None,
            data,
        );
        finish(&mut body, b);
        let mut reader = Trickle(io::Cursor::new(body));
        let uploads = parse_stream(&mut reader, b, &limits()).unwrap();
        assert_eq!(std::fs::read(&uploads.files()[0].path).unwrap(), data);
    }

    #[test]
    fn quoted_filename_keeps_semicolon_and_escaped_quote() {
        let mut body = Vec::new();
        push_part(
            &mut body,
            "B",
            "form-data; name=\"f\"; filename=\"a;b\\\"c.txt\"",
            None,
            b"x",
        );
        finish(&mut body, "B");
        let uploads = parse(&body, "B", &limits()).unwrap();
        assert_eq!(uploads.files()[0].filename, "a;b\"c.txt");
    }

    #[test]
    fn filename_cannot_escape_temp_dir() {
        let mut body = Vec::new();
        push_part(
            &mut body,
            "B",
            "form-data; name=\"f\"; filename=\"../../evil.txt\"",
            None,
            b"x",
        );
        finish(&mut body, "B");
        let uploads = parse(&body, "B", &limits()).unwrap();
        let f = &uploads.files()[0];
        let dir = uploads.dir().unwrap();
        assert!(f.path.starts_with(dir));
        assert!(!f
            .path
            .components()
            .any(|c| c == std::path::Component::ParentDir));
    }

    #[test]
    fn content_type_boundary_parsing() {
        assert_eq!(
            boundary_from_content_type("multipart/form-data; boundary=abc").as_deref(),
            Some("abc")
        );
        assert_eq!(
            boundary_from_content_type("Multipart/Form-Data; charset=utf-8; BOUNDARY=\"a b\"")
                .as_deref(),
            Some("a b")
        );
        assert_eq!(
            boundary_from_content_type("multipart/form-data; charset; boundary=abc").as_deref(),
            Some("abc")
        );
        assert!(boundary_from_content_type("multipart/form-data").is_none());
        assert!(boundary_from_content_type("multipart/form-data; boundary=").is_none());
        assert!(
            boundary_from_content_type("application/x-www-form-urlencoded; boundary=abc").is_none()
        );
        let too_long = "multipart/form-data; boundary=".to_string() + &"a".repeat(71);
        assert!(boundary_from_content_type(&too_long).is_none());
        assert!(is_multipart_form_data("MULTIPART/FORM-DATA; boundary=x"));
        assert!(!is_multipart_form_data("multipart/mixed; boundary=x"));
    }

    #[test]
    fn rejects_missing_field_name() {
        let mut body = Vec::new();
        push_part(&mut body, "B", "form-data; filename=\"x\"", None, b"1");
        finish(&mut body, "B");
        let err = parse(&body, "B", &limits()).unwrap_err();
        assert!(matches!(err, MultipartError::BadRequest(_)), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn file_permissions_are_0600() {
        use std::os::unix::fs::PermissionsExt;
        let mut body = Vec::new();
        push_part(
            &mut body,
            "B",
            "form-data; name=\"f\"; filename=\"x\"",
            None,
            b"secret",
        );
        finish(&mut body, "B");
        let uploads = parse(&body, "B", &limits()).unwrap();
        let mode = std::fs::metadata(&uploads.files()[0].path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    fn temp_dirs(prefix: &str) -> Vec<PathBuf> {
        let tag = format!("{}-{}-", prefix, std::process::id());
        let Ok(entries) = std::fs::read_dir(tempdir::root()) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with(&tag))
                    .unwrap_or(false)
            })
            .collect()
    }

    /// 每次读取时记录一次临时目录快照，用来证明失败前确实创建过临时目录。
    struct DirProbe<'a> {
        inner: io::Cursor<&'a [u8]>,
        prefix: String,
        seen: Vec<PathBuf>,
    }

    impl Read for DirProbe<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.seen.extend(temp_dirs(&self.prefix));
            self.inner.read(buf)
        }
    }

    fn parse_with_probe(
        body: &[u8],
        boundary: &str,
        limits: &Limits,
        prefix: &str,
    ) -> (Result<Uploads, MultipartError>, Vec<PathBuf>) {
        crate::api::test_support::isolated_app_dir();
        let mut probe = DirProbe {
            inner: io::Cursor::new(body),
            prefix: prefix.to_string(),
            seen: Vec::new(),
        };
        let out = parse_stream_with_temp_prefix(&mut probe, boundary, limits, prefix);
        (out, probe.seen)
    }

    #[test]
    fn stream_cap_and_multipart_limit_resolve_to_the_smaller() {
        assert_eq!(resolve_max_total(0, 16 << 20, 1 << 20), 1 << 20);
        assert_eq!(resolve_max_total(8 << 20, 4 << 20, 1 << 20), 4 << 20);
        assert_eq!(resolve_max_total(4 << 20, 8 << 20, 1 << 20), 4 << 20);
        assert_eq!(
            resolve_max_total(usize::MAX, u64::MAX, 0),
            MAX_CONFIGURED_STREAM_BODY_BYTES,
            "流式总上限必须压在硬上限以内"
        );
        assert_eq!(resolve_max_total(0, u64::MAX, 0), 1, "上限不能归零");
    }

    #[test]
    fn multipart_total_is_independent_of_the_ordinary_body_limit() {
        let fallback = 1 << 20;
        let limits = Limits::from_settings(fallback);
        let expected = (settings::multipart_max_bytes() as u64).min(stream_body_limit());
        assert_eq!(limits.max_total, expected);
        // 默认 multipart 上限是 256 MiB，不应被服务器的 1 MiB 普通正文上限压低。
        assert!(limits.max_total > fallback as u64, "{}", limits.max_total);
        assert!(limits.max_total <= MAX_CONFIGURED_STREAM_BODY_BYTES);
    }

    #[test]
    fn total_overrun_after_writing_a_file_removes_temp_dir() {
        let prefix = "j1-total-overrun";
        let b = "B";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"big.bin\"",
            None,
            &vec![b'x'; 60 * 1024],
        );
        push_part(
            &mut body,
            b,
            "form-data; name=\"m\"",
            None,
            &vec![b'y'; 40 * 1024],
        );
        finish(&mut body, b);
        assert!(body.len() > 64 * 1024, "正文要跨过第一次 64KiB 读取");

        let lim = Limits {
            max_total: 96 * 1024,
            ..limits()
        };
        let (out, seen) = parse_with_probe(&body, b, &lim, prefix);
        match out.unwrap_err() {
            MultipartError::TooLarge { what, limit } => {
                assert_eq!(what, "请求总大小");
                assert_eq!(limit, 96 * 1024);
            }
            other => panic!("期望总大小超限，实际 {other}"),
        }
        // 失败之前临时目录与文件确实已经创建（fixture 依赖这一点）。
        assert!(!seen.is_empty(), "解析中途应能观察到临时目录");
        let leftovers = temp_dirs(prefix);
        crate::api::test_support::assert_no_leftovers(
            leftovers.is_empty(),
            &format!("超限后临时目录应已清理，实际残留：{leftovers:?}"),
        );
    }

    #[test]
    fn file_overrun_removes_temp_dir() {
        let prefix = "j1-file-overrun";
        let b = "B";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"x.bin\"",
            None,
            &vec![b'z'; 80 * 1024],
        );
        finish(&mut body, b);
        // 超过 64KiB 读取块，保证超限前至少发生一次 refill，从而能观察到临时目录。
        let lim = Limits {
            max_file: 70 * 1024,
            ..limits()
        };
        let (out, seen) = parse_with_probe(&body, b, &lim, prefix);
        match out.unwrap_err() {
            MultipartError::TooLarge { what, limit } => {
                assert_eq!(what, "单个上传文件");
                assert_eq!(limit, 70 * 1024);
            }
            other => panic!("期望单文件超限，实际 {other}"),
        }
        assert!(!seen.is_empty(), "解析中途应能观察到临时目录");
        let leftovers = temp_dirs(prefix);
        crate::api::test_support::assert_no_leftovers(
            leftovers.is_empty(),
            &format!("超限后临时目录应已清理，实际残留：{leftovers:?}"),
        );
    }

    #[test]
    fn chunked_multipart_overrun_reports_too_large_and_cleans_up() {
        crate::api::test_support::isolated_app_dir();
        let prefix = "j1-chunked-overrun";
        let b = "B";
        let mut body = Vec::new();
        push_part(
            &mut body,
            b,
            "form-data; name=\"f\"; filename=\"x.bin\"",
            None,
            b"hello",
        );
        push_part(&mut body, b, "form-data; name=\"m\"", None, &[b'a'; 4096]);
        finish(&mut body, b);

        let mut wire = Vec::new();
        for chunk in body.chunks(1024) {
            wire.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            wire.extend_from_slice(chunk);
            wire.extend_from_slice(b"\r\n");
        }
        wire.extend_from_slice(b"0\r\n\r\n");

        let lim = Limits::from_settings(1 << 20);
        let mut reader = crate::net::http::chunked::ChunkedReader::new(&[], &wire[..], 2048);
        let err = parse_stream_with_temp_prefix(&mut reader, b, &lim, prefix).unwrap_err();
        assert!(matches!(err, MultipartError::Io(_)), "{err}");
        assert!(
            matches!(reader.error(), Some(crate::net::http::chunked::ChunkError::TooLarge)),
            "分块解码器应保留 TooLarge 结构化原因"
        );
        let leftovers = temp_dirs(prefix);
        crate::api::test_support::assert_no_leftovers(
            leftovers.is_empty(),
            &format!("超限后临时目录应已清理，实际残留：{leftovers:?}"),
        );
    }
}
