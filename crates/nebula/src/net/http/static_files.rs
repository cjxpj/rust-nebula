use super::*;

/// 流式静态响应体：响应头按元数据先写，正文在 `write_response` 里从文件复制。
///
/// 只在 `static_fallback` 到 `write_response` 之间存在于线程局部；取走即清空，
/// 任何写失败路径都由 `File` 的 Drop 关闭句柄，不会泄漏到下一个请求。
pub(super) struct StaticResponseFile {
    /// 文件句柄；HEAD 不打开文件，只用元数据里的长度（此时为 `None`）。
    pub(super) file: Option<std::fs::File>,
    /// 单段/整文件发送时的起始偏移。
    pub(super) offset: u64,
    /// 实际发送的字节数，同时作为 Content-Length。
    pub(super) len: u64,
    /// 响应状态（200 / 206）。
    pub(super) status: u16,
    /// 多段 Range 的逐段计划；`None` 表示单段或整文件。
    pub(super) multipart: Option<StaticMultipart>,
}

/// 多段 Range 的 multipart 计划：段头预先生成，正文逐段从文件流式复制。
pub(super) struct StaticMultipart {
    /// 每段的头（`--boundary` 行到空行），与 `ranges` 一一对应。
    pub(super) part_heads: Vec<Vec<u8>>,
    /// (起始偏移, 长度)。
    pub(super) ranges: Vec<(u64, u64)>,
    /// 结束边界行 `--boundary--\r\n`。
    pub(super) tail: Vec<u8>,
}

/// 静态回退：站点根目录 public/<path>，/ 映射为 index.wn。
///
/// 先取元数据（不读正文），按 Accept-Encoding 选择同目录的 `<path>.br` /
/// `<path>.gz` 预压缩文件（只读，不现场压缩）；ETag / Last-Modified / Range
/// 都针对实际发送的字节计算，并处理 If-None-Match / If-Modified-Since /
/// If-Range 与单段/多段 Range。正文通过线程局部的 [`StaticResponseFile`] 交给
/// `write_response` 流式复制，不把整个文件读进内存。
pub(super) fn static_fallback(path: &str) -> Option<HttpResponse> {
    let rel = if path == "/" {
        "index.wn"
    } else {
        path.trim_start_matches('/')
    };
    let base = public_root().to_string_lossy().to_string();
    serve_static(&base, rel, None)
}

/// 直出任意文件（供 `$输出静态` 使用，复用静态回退的协商与流式发送）。
///
/// 返回 false 表示文件不存在或无法作为静态资源提供，调用方按 404 处理。
pub(crate) fn serve_static_file(path: &std::path::Path, cache_control: Option<&str>) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    let base = parent.to_string_lossy();
    let rel = name.to_string_lossy();
    match serve_static(&base, &rel, cache_control) {
        Some(resp) => {
            set_response_status(resp.status);
            set_response_header("Content-Type", &resp.content_type);
            true
        }
        None => false,
    }
}

/// 静态资源核心：按 Accept-Encoding 选择同目录预压缩副本，处理条件请求与 Range，
/// 正文通过线程局部交给 `write_response` 流式发送。
pub(super) fn serve_static(base: &str, rel: &str, cache_control: Option<&str>) -> Option<HttpResponse> {
    let accept_encoding = request_header("accept-encoding");
    let (meta, encoding) = serve_static_meta(base, rel, accept_encoding.as_deref())?;
    let len = meta.len;
    let mime = meta.mime.to_string();
    let etag = meta.etag(encoding);
    let modified_secs = meta
        .modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    // If-None-Match 优先；只要请求带了该头，就按 RFC 7232 忽略 If-Modified-Since。
    let not_modified = match request_header("if-none-match") {
        Some(inm) => etag_matches(&inm, &etag),
        None => match (request_header("if-modified-since"), modified_secs) {
            (Some(ims), Some(modified)) => parse_http_date_secs(&ims)
                .map(|since| modified <= since)
                .unwrap_or(false),
            _ => false,
        },
    };
    if not_modified {
        // 304 只需元数据：不打开文件，也不产生正文。
        set_static_headers(&etag, meta.modified, cache_control);
        set_static_content_coding(encoding);
        return Some(HttpResponse {
            status: 304,
            content_type: mime,
            body: Vec::new(),
        });
    }
    let range_allowed = match request_header("if-range") {
        Some(value) => {
            let value = value.trim();
            if value.starts_with("W/") {
                false
            } else if value.starts_with('"') {
                etag_matches(value, &etag)
            } else {
                parse_http_date_secs(value)
                    .map(|secs| modified_secs == Some(secs))
                    .unwrap_or(false)
            }
        }
        None => true,
    };
    let mut selected_ranges: Option<Vec<(u64, u64)>> = None;
    if range_allowed {
        if let Some(raw) = request_header("range") {
            match parse_byte_ranges(&raw, len) {
                Some(Ok(ranges)) => selected_ranges = Some(ranges),
                Some(Err(())) => {
                    // 416 没有响应体，不发送 Content-Encoding；ETag 仍对应所选表示。
                    set_static_headers(&etag, meta.modified, cache_control);
                    set_response_header("Content-Range", &format!("bytes */{len}"));
                    return Some(HttpResponse {
                        status: 416,
                        content_type: mime,
                        body: Vec::new(),
                    });
                }
                None => {}
            }
        }
    }
    // 多段 Range 只对 identity 表示启用：multipart 正文本身没有再编码，整体再发
    // Content-Encoding 会让客户端按压缩格式解码 multipart 边界。预压缩表示遇到
    // 多段请求时忽略 Range 返回 200（单段 Range 仍按压缩后的实际字节切片）。
    if selected_ranges
        .as_ref()
        .map(|r| r.len() > 1)
        .unwrap_or(false)
        && encoding.is_some()
    {
        selected_ranges = None;
    }
    // 只有 200/206 需要文件句柄；HEAD 不打开文件，长度由元数据决定。
    let head_only = request_info()
        .map(|i| i.method.eq_ignore_ascii_case("HEAD"))
        .unwrap_or(false);
    let file = if head_only {
        None
    } else {
        Some(open_static(&meta.path).ok()?)
    };
    set_static_headers(&etag, meta.modified, cache_control);
    set_static_content_coding(encoding);
    match selected_ranges {
        Some(ranges) if ranges.len() > 1 => {
            let plan = build_static_multipart(&mime, len, &ranges);
            let total = static_multipart_len(&plan);
            set_static_response_file(StaticResponseFile {
                file,
                offset: 0,
                len: total,
                status: 206,
                multipart: Some(plan),
            });
            Some(HttpResponse {
                status: 206,
                content_type: format!("multipart/byteranges; boundary={STATIC_RANGE_BOUNDARY}"),
                body: Vec::new(),
            })
        }
        Some(ranges) => {
            let (start, end) = ranges[0];
            set_response_header("Content-Range", &format!("bytes {start}-{end}/{len}"));
            set_static_response_file(StaticResponseFile {
                file,
                offset: start,
                len: end - start + 1,
                status: 206,
                multipart: None,
            });
            Some(HttpResponse {
                status: 206,
                content_type: mime,
                body: Vec::new(),
            })
        }
        None => {
            set_static_response_file(StaticResponseFile {
                file,
                offset: 0,
                len,
                status: 200,
                multipart: None,
            });
            Some(HttpResponse {
                status: 200,
                content_type: mime,
                body: Vec::new(),
            })
        }
    }
}

/// 多段 Range 的固定 boundary。
///
/// 固定值让响应可预测、便于测试与抓包比对；multipart 的边界只需不与段内容冲突，
/// 每个段头都带长度/范围，客户端按 boundary 解析即可。
pub(super) const STATIC_RANGE_BOUNDARY: &str = "NEBULA-STATIC-BYTERANGES-7f3c9a1d";

/// 单次请求允许的最大 Range 段数；超过则忽略 Range 返回完整 200。
pub(super) const MAX_STATIC_RANGES: usize = 8;

/// 生成多段 Range 的 multipart 计划（只拼段头，正文仍留在文件里）。
pub(super) fn build_static_multipart(mime: &str, file_len: u64, ranges: &[(u64, u64)]) -> StaticMultipart {
    let mut part_heads = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        part_heads.push(
            format!(
                "--{STATIC_RANGE_BOUNDARY}\r\nContent-Type: {mime}\r\nContent-Range: bytes {start}-{end}/{file_len}\r\n\r\n"
            )
            .into_bytes(),
        );
    }
    let tail = format!("--{STATIC_RANGE_BOUNDARY}--\r\n").into_bytes();
    StaticMultipart {
        part_heads,
        ranges: ranges.iter().map(|&(s, e)| (s, e - s + 1)).collect(),
        tail,
    }
}

/// 多段响应的 Content-Length：每段（头 + 字节 + CRLF）+ 结束边界。
pub(super) fn static_multipart_len(plan: &StaticMultipart) -> u64 {
    plan.part_heads
        .iter()
        .zip(plan.ranges.iter())
        .fold(0u64, |acc, (head, &(_, len))| {
            acc.saturating_add(head.len() as u64)
                .saturating_add(len)
                .saturating_add(2)
        })
        .saturating_add(plan.tail.len() as u64)
}

pub(super) fn set_static_response_file(file: StaticResponseFile) {
    RESP_FILE.with(|f| *f.borrow_mut() = Some(file));
}

pub(super) fn take_static_response_file() -> Option<StaticResponseFile> {
    RESP_FILE.with(|f| f.borrow_mut().take())
}

/// 写入静态资源公共缓存/条件响应头。
///
/// Vary 无条件发送：同一 URL 至少有 identity / br / gzip 多种表示，304 也必须带，
/// 否则中间缓存可能把压缩字节复用给未协商的客户端。
pub(super) fn set_static_headers(
    etag: &str,
    modified: Option<std::time::SystemTime>,
    cache_control: Option<&str>,
) {
    set_response_header("ETag", etag);
    set_response_header("Accept-Ranges", "bytes");
    set_response_header(
        "Cache-Control",
        cache_control.unwrap_or("public, max-age=0, must-revalidate"),
    );
    set_response_header("Vary", "Accept-Encoding");
    if let Some(t) = modified {
        let dt: chrono::DateTime<chrono::Utc> = t.into();
        set_response_header(
            "Last-Modified",
            &dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        );
    }
}

/// 发送 Content-Encoding；identity 不写该头。
pub(super) fn set_static_content_coding(encoding: Option<StaticEncoding>) {
    if let Some(enc) = encoding {
        set_response_header("Content-Encoding", enc.content_coding());
    }
}

pub(super) fn etag_matches(header: &str, etag: &str) -> bool {
    header.split(',').any(|part| {
        let part = part.trim();
        part == "*" || part == etag || part.strip_prefix("W/").map(|p| p == etag).unwrap_or(false)
    })
}

/// 解析 HTTP-date（只接受 IMF-fixdate：`Sun, 06 Nov 1994 08:49:37 GMT`），返回 Unix 秒。
pub(super) fn parse_http_date_secs(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let base = raw.strip_suffix(" GMT")?;
    let naive = chrono::NaiveDateTime::parse_from_str(base, "%a, %d %b %Y %H:%M:%S").ok()?;
    Some(chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc).timestamp())
}

/// 解析 Range 头，最多 8 段。
///
/// 返回值：
/// - `None`：忽略 Range 按完整 200 返回。包括不是 `bytes=` 单位、语法无法识别、
///   超过 [`MAX_STATIC_RANGES`] 段，以及所有段总字节数超过文件长度 2 倍
///   （防止重复/重叠段把小请求放大成大响应）。
/// - `Some(Err(()))`：语法合法但不可满足（起点 >= 文件长度、后缀长度为 0、
///   结束早于开始、文件为空），按 416 处理。
/// - `Some(Ok(ranges))`：按请求顺序返回 `(start, end)` 闭区间。
///
/// 段之间允许乱序、重叠或重复：不合并、也不因此返回 416，由上面的 2 倍总长
/// 上限兜底放大风险。单段请求也走这里，再由调用方走流式单段路径。
pub(super) fn parse_byte_ranges(raw: &str, len: u64) -> Option<Result<Vec<(u64, u64)>, ()>> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("bytes=")?;
    let mut ranges = Vec::new();
    for part in rest.split(',') {
        let part = part.trim();
        if part.is_empty() {
            // 语法错误按 RFC 9110 忽略整个 Range 头。
            return None;
        }
        if ranges.len() >= MAX_STATIC_RANGES {
            return None;
        }
        match parse_single_range(part, len)? {
            Ok(range) => ranges.push(range),
            Err(()) => return Some(Err(())),
        }
    }
    if ranges.is_empty() {
        return None;
    }
    let total = ranges.iter().fold(0u64, |acc, &(start, end)| {
        acc.saturating_add(end - start + 1)
    });
    if total > len.saturating_mul(2) {
        return None;
    }
    Some(Ok(ranges))
}

/// 解析单个 `start-end` / `start-` / `-suffix` 段。
///
/// `None` 表示语法无法识别（忽略整个 Range 头）；`Some(Err(()))` 表示语法合法
/// 但越界/不可满足（416）。
pub(super) fn parse_single_range(spec: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    if len == 0 {
        return Some(Err(()));
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let (start, end) = if a.is_empty() {
        let suffix: u64 = b.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        (len.saturating_sub(suffix), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        if start >= len {
            return Some(Err(()));
        }
        let end = if b.is_empty() {
            len - 1
        } else {
            b.parse::<u64>().ok()?.min(len - 1)
        };
        (start, end)
    };
    if end < start {
        return Some(Err(()));
    }
    Some(Ok((start, end)))
}

pub(super) fn split_target(target: &str) -> (String, HashMap<String, String>) {
    let mut query = HashMap::new();
    let (path, q) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    if let Some(q) = q {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let k = percent_encoding::percent_decode_str(k)
                    .decode_utf8_lossy()
                    .to_string();
                let v = percent_encoding::percent_decode_str(v)
                    .decode_utf8_lossy()
                    .to_string();
                query.insert(k, v);
            }
        }
    }
    (normalize_target_path(path), query)
}

/// URL 路径规范化：先 percent-decode，再消掉 . / .. / 重复斜杠。
/// 路由、静态回退与 输出文件 都必须拿到这个规范路径，否则 ..%2f 可穿越根目录。
pub(super) fn normalize_target_path(path: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    let decoded = decoded.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// 静态资源的预压缩表示（与资源同目录的 `<文件>.br` / `<文件>.gz`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticEncoding {
    /// Brotli。
    Br,
    /// gzip。
    Gzip,
}

/// 客户端对静态资源可接受编码的解析结果。
///
/// identity 始终作为回退表示，因此不单独记录；这里只表示能否选择预压缩文件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncodingPreference {
    /// 是否接受 `br`。
    pub br: bool,
    /// 是否接受 `gzip`（含历史别名 `x-gzip`）。
    pub gzip: bool,
}

/// 解析 `Accept-Encoding` 的 q 值，只关心静态预压缩支持的 `br` / `gzip`。
///
/// - 逗号分隔、编码名不区分大小写，`;q=<0..1>` 为权重；
/// - `q=0` 表示不接受，非法 q 值同样按不接受处理；
/// - `*` 为未显式列出的编码提供默认权重，显式条目优先；
/// - 缺失或空头不选择任何预压缩表示；`identity` 与未知编码直接忽略，
///   因为回退路径始终发送原文件。
pub fn parse_accept_encoding(header: &str) -> EncodingPreference {
    let mut br_q: Option<u16> = None;
    let mut gzip_q: Option<u16> = None;
    let mut wildcard_q: Option<u16> = None;
    for part in header.split(',') {
        let mut pieces = part.split(';');
        let name = pieces.next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let q = pieces
            .filter_map(|p| {
                let (k, v) = p.split_once('=')?;
                if k.trim().eq_ignore_ascii_case("q") {
                    Some(v.trim())
                } else {
                    None
                }
            })
            .next()
            .map(|v| parse_qvalue(v).unwrap_or(0))
            .unwrap_or(1000);
        if name.eq_ignore_ascii_case("br") {
            br_q = Some(q);
        } else if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
            gzip_q = Some(q);
        } else if name == "*" {
            wildcard_q = Some(q);
        }
    }
    EncodingPreference {
        br: br_q.or(wildcard_q).unwrap_or(0) > 0,
        gzip: gzip_q.or(wildcard_q).unwrap_or(0) > 0,
    }
}

/// 解析 q 值（0..=1）为千分比；非法值返回 None。
fn parse_qvalue(raw: &str) -> Option<u16> {
    let value: f64 = raw.parse().ok()?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return None;
    }
    Some((value * 1000.0).round() as u16)
}

/// 静态资源的元数据：只做 `stat`，不读取正文，供流式发送使用。
#[derive(Clone, Debug)]
pub struct StaticMeta {
    /// 实际要发送的文件路径（协商命中时是 `.br` / `.gz` 变体）。
    pub path: std::path::PathBuf,
    /// 文件长度（字节）。
    pub len: u64,
    /// 修改时间（读取失败时为 None）。
    pub modified: Option<std::time::SystemTime>,
    /// 响应的 Content-Type（预压缩变体沿用原文件类型）。
    pub mime: &'static str,
    /// ETag 基础值（不含引号与编码后缀），形如 `<长度 hex>-<修改时间 ns hex>`。
    pub etag_base: String,
}

/// 静态文件内容与缓存元数据。
pub struct StaticAsset {
    pub data: Vec<u8>,
    pub mime: &'static str,
    pub modified: Option<std::time::SystemTime>,
}

/// 解析静态资源路径：拒绝 `..`、点文件与越出 base_dir 的路径。
fn resolve_static_file(
    base_dir: &str,
    rel: &str,
) -> Option<(std::path::PathBuf, std::fs::Metadata)> {
    let rel = rel.trim_start_matches(['/', '\\']);
    if rel.contains("..") {
        return None;
    }
    let mut p = std::path::PathBuf::from(base_dir);
    let mut pushed = false;
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        // 静态资源不允许点文件/点目录（.env、.git/config 等），避免误发布。
        if seg.starts_with('.') {
            return None;
        }
        p.push(seg);
        pushed = true;
    }
    if !pushed {
        return None;
    }
    let root = std::fs::canonicalize(base_dir).ok()?;
    let full = std::fs::canonicalize(&p).ok()?;
    if !full.starts_with(&root) {
        return None;
    }
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((full, meta))
}

/// 读取静态文件（相对 base_dir），带路径穿越防护；返回内容、MIME 与修改时间。
pub fn serve_static_asset(base_dir: &str, rel: &str) -> Option<StaticAsset> {
    let (full, meta) = resolve_static_file(base_dir, rel)?;
    let data = std::fs::read(&full).ok()?;
    let mime = mime_type(full.to_string_lossy().as_ref());
    Some(StaticAsset {
        data,
        mime,
        modified: meta.modified().ok(),
    })
}

/// 读取静态文件元数据（只 stat，不读正文）。`path` 是已解析的绝对路径。
pub fn static_meta(path: &std::path::Path) -> std::io::Result<StaticMeta> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "静态资源不是普通文件",
        ));
    }
    // 与旧 ETag 完全一致：长度 hex - 修改时间纳秒 hex；取不到时间时用 0。
    let stamp = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(StaticMeta {
        path: path.to_path_buf(),
        len: meta.len(),
        modified: meta.modified().ok(),
        mime: mime_type(path.to_string_lossy().as_ref()),
        etag_base: format!("{:x}-{:x}", meta.len(), stamp),
    })
}

/// 打开静态文件用于流式发送；不读取正文。
pub fn open_static(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// 解析 `<rel>.br` / `<rel>.gz` 预压缩文件的路径与元数据（不读正文）。
fn resolve_static_precompressed(
    base_dir: &str,
    rel: &str,
    encoding: StaticEncoding,
) -> Option<(std::path::PathBuf, std::fs::Metadata)> {
    let sibling = format!("{}.{}", rel.trim_end_matches(['/', '\\']), encoding.ext());
    resolve_static_file(base_dir, &sibling)
}

/// 按 `Accept-Encoding` 解析静态表示，只返回元数据，不读取正文。
///
/// 原文件必须存在（预压缩文件只是同一资源的变体）。返回的 encoding 为
/// `None` 时表示按 identity 发送；不会现场压缩，也不使用部署方未生成的文件。
/// 预压缩变体沿用原文件的 Content-Type 与修改时间语义。
pub fn serve_static_meta(
    base_dir: &str,
    rel: &str,
    accept_encoding: Option<&str>,
) -> Option<(StaticMeta, Option<StaticEncoding>)> {
    let (full, _) = resolve_static_file(base_dir, rel)?;
    let mime = mime_type(full.to_string_lossy().as_ref());
    let preference = parse_accept_encoding(accept_encoding.unwrap_or(""));
    let mut chosen: (std::path::PathBuf, Option<StaticEncoding>) = (full, None);
    // 服务端偏好 br：只要客户端接受且文件存在就优先，避免同一资源出现两套缓存键。
    if preference.br {
        if let Some((path, _)) = resolve_static_precompressed(base_dir, rel, StaticEncoding::Br) {
            chosen = (path, Some(StaticEncoding::Br));
        }
    }
    if chosen.1.is_none() && preference.gzip {
        if let Some((path, _)) = resolve_static_precompressed(base_dir, rel, StaticEncoding::Gzip) {
            chosen = (path, Some(StaticEncoding::Gzip));
        }
    }
    let mut meta = static_meta(&chosen.0).ok()?;
    // 编码变体沿用原文件类型，不能把 .br/.gz 后缀当成 application/gzip。
    meta.mime = mime;
    Some((meta, chosen.1))
}

/// 按 `Accept-Encoding` 读取静态表示：优先 `.br`，其次 `.gz`，否则原文件。
///
/// 保留给需要完整字节的调用方（小文件、嵌入资源、测试）；HTTP 静态路径用
/// [`serve_static_meta`] + [`open_static`] 流式发送，避免整文件读入内存。
pub fn serve_static_negotiated(
    base_dir: &str,
    rel: &str,
    accept_encoding: Option<&str>,
) -> Option<(StaticAsset, Option<StaticEncoding>)> {
    let (meta, encoding) = serve_static_meta(base_dir, rel, accept_encoding)?;
    let data = std::fs::read(&meta.path).ok()?;
    Some((
        StaticAsset {
            data,
            mime: meta.mime,
            modified: meta.modified,
        },
        encoding,
    ))
}

/// 读取静态文件（相对 base_dir），带路径穿越防护；返回 (内容, MIME)。
pub fn serve_static_bytes(base_dir: &str, rel: &str) -> Option<(Vec<u8>, &'static str)> {
    serve_static_asset(base_dir, rel).map(|a| (a.data, a.mime))
}

/// 按扩展名推断 MIME 类型（供静态资源托管使用）。
pub fn mime_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "wn" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "map" => "application/json; charset=utf-8",
        "txt" | "n" | "log" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "wasm" => "application/wasm",
        "gz" => "application/gzip",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_assets_reject_dotfiles() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_static_dot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let public = dir.join("public");
        std::fs::create_dir_all(public.join(".git")).unwrap();
        std::fs::create_dir_all(public.join("sub")).unwrap();
        std::fs::write(public.join(".env"), b"SECRET=1").unwrap();
        std::fs::write(public.join(".git/config"), b"[core]").unwrap();
        std::fs::write(public.join("sub/.hidden"), b"hidden").unwrap();
        std::fs::write(public.join("visible.txt"), b"ok").unwrap();
        let base = public.to_string_lossy().to_string();
        assert!(serve_static_asset(&base, ".env").is_none());
        assert!(serve_static_asset(&base, ".git/config").is_none());
        assert!(serve_static_asset(&base, "sub/.hidden").is_none());
        assert_eq!(
            serve_static_asset(&base, "visible.txt").map(|a| a.data),
            Some(b"ok".to_vec())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_public_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_static_enc_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("public")).unwrap();
        dir
    }

    #[test]
    fn accept_encoding_understands_qvalues_and_wildcards() {
        let p = parse_accept_encoding("gzip, br");
        assert!(p.br && p.gzip);

        let p = parse_accept_encoding("gzip;q=0, br;q=0");
        assert!(!p.br && !p.gzip, "q=0 表示不接受");

        let p = parse_accept_encoding("gzip;q=0.001, br;q=0.000");
        assert!(!p.br, "q=0.000 等价于不接受");
        assert!(p.gzip);

        let p = parse_accept_encoding("*");
        assert!(p.br && p.gzip, "通配符覆盖未列出的编码");

        let p = parse_accept_encoding("*;q=0");
        assert!(!p.br && !p.gzip);

        let p = parse_accept_encoding("gzip;q=0, *");
        assert!(p.br, "显式 q=0 不应被通配符覆盖");
        assert!(!p.gzip);

        let p = parse_accept_encoding(" BR ; q=0.5 , GZip ");
        assert!(p.br && p.gzip, "编码名不区分大小写");

        let p = parse_accept_encoding("identity;q=0, *;q=0");
        assert!(!p.br && !p.gzip, "identity 不参与预压缩选择");

        let p = parse_accept_encoding("");
        assert!(!p.br && !p.gzip, "缺失/空头不选择压缩表示");

        let p = parse_accept_encoding("br;q=bogus");
        assert!(!p.br, "非法 q 值按不接受处理");

        let p = parse_accept_encoding("x-gzip");
        assert!(!p.br && p.gzip, "x-gzip 视为 gzip 的历史别名");
    }

    #[test]
    fn static_negotiation_prefers_br_then_gzip() {
        let dir = temp_public_dir("negotiate");
        let public = dir.join("public");
        std::fs::write(public.join("a.txt"), b"plain").unwrap();
        std::fs::write(public.join("a.txt.br"), b"br-bytes").unwrap();
        std::fs::write(public.join("a.txt.gz"), b"gz-bytes").unwrap();
        std::fs::write(public.join("only.txt"), b"plain-only").unwrap();
        std::fs::write(public.join("orphan.txt.br"), b"orphan-br").unwrap();
        let base = public.to_string_lossy().to_string();

        let (asset, encoding) = serve_static_negotiated(&base, "a.txt", Some("gzip, br")).unwrap();
        assert_eq!(encoding, Some(StaticEncoding::Br), "同时接受时优先 br");
        assert_eq!(asset.data, b"br-bytes".to_vec());
        assert_eq!(asset.mime, "text/plain; charset=utf-8");

        let (asset, encoding) = serve_static_negotiated(&base, "a.txt", Some("gzip")).unwrap();
        assert_eq!(encoding, Some(StaticEncoding::Gzip));
        assert_eq!(asset.data, b"gz-bytes".to_vec());
        assert_eq!(asset.mime, "text/plain; charset=utf-8");

        let (asset, encoding) =
            serve_static_negotiated(&base, "a.txt", Some("br;q=0, gzip;q=0")).unwrap();
        assert_eq!(encoding, None, "q=0 时回退 identity");
        assert_eq!(asset.data, b"plain".to_vec());

        let (asset, encoding) = serve_static_negotiated(&base, "a.txt", None).unwrap();
        assert_eq!(encoding, None, "没有 Accept-Encoding 时不选预压缩表示");
        assert_eq!(asset.data, b"plain".to_vec());

        let (asset, encoding) =
            serve_static_negotiated(&base, "only.txt", Some("gzip, br")).unwrap();
        assert_eq!(encoding, None, "没有预压缩文件时回退 identity");
        assert_eq!(asset.data, b"plain-only".to_vec());

        assert!(
            serve_static_negotiated(&base, "orphan.txt", Some("br")).is_none(),
            "只有侧车文件、原文件缺失时仍应 404"
        );
        assert!(serve_static_negotiated(&base, "missing.txt", Some("br")).is_none());
        assert!(serve_static_negotiated(&base, "../outside.txt", Some("br")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl StaticEncoding {
    /// 预压缩文件的扩展名（不含点）。
    pub const fn ext(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Gzip => "gz",
        }
    }

    /// `Content-Encoding` 响应头取值。
    pub const fn content_coding(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Gzip => "gzip",
        }
    }
}

impl StaticMeta {
    /// 生成带表示编码后缀的强 ETag；identity 不带后缀。
    pub fn etag(&self, encoding: Option<StaticEncoding>) -> String {
        match encoding {
            Some(enc) => format!("\"{}-{}\"", self.etag_base, enc.content_coding()),
            None => format!("\"{}\"", self.etag_base),
        }
    }
}
