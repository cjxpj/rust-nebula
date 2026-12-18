use super::*;

/// 流式响应输出端：HTTP/1.1 直接写 socket，HTTP/2 通过通道交给异步侧。
pub(crate) trait StreamSink {
    /// 写出响应头（第一片之前调用一次）。
    fn start(&mut self, status: u16, content_type: &str, extra: &[(String, String)]) -> std::io::Result<()>;
    /// 写出一段正文。
    fn chunk(&mut self, data: &[u8]) -> std::io::Result<()>;
    /// 结束正文。
    fn end(&mut self) -> std::io::Result<()>;
}

/// HTTP/1.1 直写端：`Transfer-Encoding: chunked`，每片立即 flush。
pub(super) struct DirectSink<S: Write> {
    pub(super) stream: *mut S,
    pub(super) keep_alive: bool,
}

impl<S: Write> StreamSink for DirectSink<S> {
    fn start(
        &mut self,
        status: u16,
        content_type: &str,
        extra: &[(String, String)],
    ) -> std::io::Result<()> {
        // 安全约束：安装方在派发请求期间持有该连接的可变引用，派发同步执行，
        // 流式写入只发生在这段窗口内；作用域结束后不会再经由该指针写入。
        let stream = unsafe { &mut *self.stream };
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: {}\r\nX-Content-Type-Options: nosniff\r\n",
            status,
            reason(status),
            content_type,
            if self.keep_alive { "keep-alive" } else { "close" }
        );
        if self.keep_alive {
            head.push_str(&format!(
                "Keep-Alive: timeout={}\r\n",
                crate::host::settings::HTTP_KEEPALIVE_IDLE_MS / 1000
            ));
        }
        for (k, v) in extra {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())
    }

    fn chunk(&mut self, data: &[u8]) -> std::io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let stream = unsafe { &mut *self.stream };
        let mut buf = Vec::with_capacity(data.len() + 16);
        buf.extend_from_slice(format!("{:x}\r\n", data.len()).as_bytes());
        buf.extend_from_slice(data);
        buf.extend_from_slice(b"\r\n");
        stream.write_all(&buf)?;
        stream.flush()
    }

    fn end(&mut self) -> std::io::Result<()> {
        let stream = unsafe { &mut *self.stream };
        stream.write_all(b"0\r\n\r\n")?;
        stream.flush()
    }
}

/// 流式响应作用域：安装输出端，结束时补最后一片与终止块。
pub(crate) struct StreamScope {
    pub(super) installed: bool,
}

impl StreamScope {
    /// 安装流式输出端；必须在派发请求前调用，派发结束后由 [`StreamScope::finish`] 收尾。
    pub(crate) fn install(sink: Box<dyn StreamSink>) -> Self {
        STREAM_SINK.with(|s| *s.borrow_mut() = Some(sink));
        STREAM_STARTED.with(|s| s.set(false));
        STREAM_FAILED.with(|s| s.set(false));
        STREAM_BUF.with(|b| b.borrow_mut().clear());
        StreamScope { installed: true }
    }

    /// 收尾：已写过响应头就写终止块。
    ///
    /// 返回 true 表示流式响应已完成，调用方不要再写普通响应。流式模式下正文
    /// 全部由 `$输出片段$` 下发，词库普通输出不再补发，避免与片段重复。
    pub(crate) fn finish(&self) -> bool {
        finish_stream()
    }
}

impl Drop for StreamScope {
    fn drop(&mut self) {
        if self.installed {
            STREAM_SINK.with(|s| *s.borrow_mut() = None);
        }
    }
}

/// 结束流式响应：已开始则写终止块，返回是否走过流式路径。
pub(super) fn finish_stream() -> bool {
    let started = STREAM_STARTED.with(|s| s.replace(false));
    if !started {
        return false;
    }
    // 流式响应不再走 write_response，静态文件计划在这里直接释放句柄。
    let _ = take_static_response_file();
    let failed = STREAM_FAILED.with(|f| f.replace(false));
    if !failed {
        let _ = STREAM_SINK.with(|s| match s.borrow_mut().as_mut() {
            Some(sink) => sink.end(),
            None => Ok(()),
        });
    }
    true
}

/// 当前请求是否已经进入流式输出（已写出响应头）。
pub(crate) fn stream_started() -> bool {
    STREAM_STARTED.with(|s| s.get())
}

/// 写出一段流式响应，供 `$输出片段$` 使用。
///
/// 有输出端时直接下发并返回 true；没有输出端（HTTP/2、HEAD、非 HTTP 环境）时
/// 暂存到线程局部，等响应组装阶段并入正文，返回 false。
pub fn write_stream_chunk(bytes: &[u8]) -> bool {
    if STREAM_SINK.with(|s| s.borrow().is_some()) {
        if STREAM_FAILED.with(|f| f.get()) {
            return true;
        }
        if !STREAM_STARTED.with(|s| s.get()) {
            let (status, content_type, extra) = stream_meta();
            let ok = STREAM_SINK.with(|s| match s.borrow_mut().as_mut() {
                Some(sink) => sink.start(status, &content_type, &extra).is_ok(),
                None => false,
            });
            if !ok {
                STREAM_FAILED.with(|f| f.set(true));
                return true;
            }
            STREAM_STARTED.with(|s| s.set(true));
        }
        let ok = STREAM_SINK.with(|s| match s.borrow_mut().as_mut() {
            Some(sink) => sink.chunk(bytes).is_ok(),
            None => false,
        });
        if !ok {
            STREAM_FAILED.with(|f| f.set(true));
        }
        return true;
    }
    if request_info().is_some() {
        STREAM_BUF.with(|b| b.borrow_mut().extend_from_slice(bytes));
    }
    false
}

/// 取走暂存的流式片段（无则空）。
pub(crate) fn take_stream_buffer() -> Vec<u8> {
    STREAM_BUF.with(|b| std::mem::take(&mut *b.borrow_mut()))
}

/// 组装流式响应头：状态、Content-Type、业务头、CORS 与 Cookie。
pub(super) fn stream_meta() -> (u16, String, Vec<(String, String)>) {
    let status = match peek_response_status() {
        0 => 200,
        s => s,
    };
    let headers = RESP_HEADERS.with(|h| h.borrow().clone());
    let content_type = headers
        .get("Content-Type")
        .or_else(|| headers.get("content-type"))
        .cloned()
        .unwrap_or_else(|| "text/plain; charset=utf-8".to_string());
    let mut extra: Vec<(String, String)> = Vec::new();
    for (k, v) in &headers {
        let k = k.trim();
        if !valid_header_name(k)
            || k.eq_ignore_ascii_case("content-type")
            || k.eq_ignore_ascii_case("content-length")
            || k.eq_ignore_ascii_case("transfer-encoding")
            || k.eq_ignore_ascii_case("connection")
            || v.contains(['\r', '\n'])
        {
            continue;
        }
        extra.push((k.to_string(), v.trim().to_string()));
    }
    if cors_enabled() {
        if let Some(origin) = cors_allow_origin() {
            extra.push(("Access-Control-Allow-Origin".to_string(), origin.clone()));
            extra.push((
                "Access-Control-Allow-Headers".to_string(),
                "Authorization, Content-Type, X-CSRF-Token, X-Requested-With, X-WS-Token".to_string(),
            ));
            extra.push((
                "Access-Control-Allow-Methods".to_string(),
                "GET, POST, PUT, PATCH, DELETE, OPTIONS".to_string(),
            ));
            if origin != "*" {
                extra.push(("Vary".to_string(), "Origin".to_string()));
            }
        }
    }
    for cookie in take_response_cookies() {
        if cookie.contains(['\r', '\n', '\0']) {
            continue;
        }
        extra.push(("Set-Cookie".to_string(), cookie));
    }
    (status, content_type, extra)
}

pub(super) fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

pub(super) fn write_response<S: Write>(
    stream: &mut S,
    resp: &HttpResponse,
    extra: &HashMap<String, String>,
    keep_alive: bool,
) -> std::io::Result<()> {
    // 静态资源走流式发送时，正文长度/状态由线程局部的文件计划决定；这里先取走，
    // 保证任何返回路径（包括写失败）都不会把句柄留给下一个请求。
    let static_body = take_static_response_file();
    let status = static_body
        .as_ref()
        .map(|f| f.status)
        .unwrap_or(resp.status);
    // content_type 可能来自网页词库的 输出头部 / 宿主直接构造的响应，
    // 不能假设它已经过 set_response_header 的过滤；这里统一兜底。
    let content_type =
        if resp.content_type.is_empty() || resp.content_type.contains(['\r', '\n', '\0']) {
            "application/octet-stream"
        } else {
            resp.content_type.as_str()
        };
    // HEAD 与 GET 共用路由与响应，按 HTTP 语义只发头、不发正文；
    // Content-Length 仍按 GET 的正文长度计算。
    let head_only = request_info()
        .map(|i| i.method.eq_ignore_ascii_case("HEAD"))
        .unwrap_or(false);
    // 动态正文按 Accept-Encoding 协商 gzip：静态文件已有预压缩表示，不在这里处理。
    let (vary_encoding, gzip_body) = if static_body.is_none() {
        dynamic_gzip(content_type, &resp.body, extra)
    } else {
        (false, None)
    };
    let body: &[u8] = gzip_body.as_deref().unwrap_or(&resp.body);
    let content_length = static_body
        .as_ref()
        .map(|f| f.len)
        .unwrap_or(body.len() as u64);
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: {}\r\nX-Content-Type-Options: nosniff\r\n",
        status,
        reason(status),
        content_type,
        content_length,
        if keep_alive { "keep-alive" } else { "close" }
    );
    if gzip_body.is_some() {
        head.push_str("Content-Encoding: gzip\r\n");
    }
    if vary_encoding {
        head.push_str("Vary: Accept-Encoding\r\n");
    }
    if keep_alive {
        head.push_str(&format!(
            "Keep-Alive: timeout={}\r\n",
            crate::host::settings::HTTP_KEEPALIVE_IDLE_MS / 1000
        ));
    }
    for (k, v) in extra {
        let k = k.trim();
        // 连接管理/长度/类型由本函数统一写，业务头只做透传补充。
        if !valid_header_name(k)
            || k.eq_ignore_ascii_case("content-type")
            || k.eq_ignore_ascii_case("content-length")
            || k.eq_ignore_ascii_case("transfer-encoding")
            || k.eq_ignore_ascii_case("connection")
            || v.contains(['\r', '\n'])
        {
            continue;
        }
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v.trim());
        head.push_str("\r\n");
    }
    if cors_enabled() {
        if let Some(origin) = cors_allow_origin() {
            head.push_str("Access-Control-Allow-Origin: ");
            head.push_str(&origin);
            head.push_str("\r\n");
            head.push_str("Access-Control-Allow-Headers: Authorization, Content-Type, X-CSRF-Token, X-Requested-With, X-WS-Token\r\n");
            head.push_str("Access-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS\r\n");
            if origin != "*" {
                head.push_str("Vary: Origin\r\n");
            }
        }
    }
    for cookie in take_response_cookies() {
        if cookie.contains(['\r', '\n', '\0']) {
            continue;
        }
        head.push_str("Set-Cookie: ");
        head.push_str(&cookie);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if static_body.is_some() {
        // 静态正文来自文件，无法与头部合并到一次写出；NODELAY 已保证不再等 ACK。
        stream.write_all(head.as_bytes())?;
        if !head_only {
            if let Some(sf) = static_body {
                write_static_body(stream, sf)?;
            }
        }
        return Ok(());
    }
    if head_only {
        stream.write_all(head.as_bytes())?;
        return Ok(());
    }
    // 小响应把头部与正文合并成一次写出，避免两个小包各占一个 TCP 段。
    if head.len() + body.len() <= 64 * 1024 {
        let mut buf = head.into_bytes();
        buf.extend_from_slice(body);
        return stream.write_all(&buf);
    }
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}

/// 动态响应 gzip：返回「是否随 Accept-Encoding 变化」与压缩结果。
///
/// 只压缩文本类且超过阈值的正文；业务显式设置 Content-Encoding 或客户端不接受时跳过。
pub(super) fn dynamic_gzip(
    content_type: &str,
    body: &[u8],
    extra: &HashMap<String, String>,
) -> (bool, Option<Vec<u8>>) {
    if body.is_empty()
        || extra
            .keys()
            .any(|k| k.eq_ignore_ascii_case("content-encoding"))
        || !compressible_type(content_type)
    {
        return (false, None);
    }
    let min = crate::host::settings::usize_of("HTTP_GZIP_MIN_BYTES", crate::host::settings::HTTP_GZIP_MIN_BYTES);
    if body.len() < min {
        return (false, None);
    }
    if !crate::host::settings::bool_of("HTTP_GZIP", crate::host::settings::HTTP_GZIP) {
        return (true, None);
    }
    let Some(accept) = request_header("accept-encoding") else {
        return (true, None);
    };
    if !accepts_gzip(&accept) {
        return (true, None);
    }
    let mut enc = flate2::write::GzEncoder::new(
        Vec::with_capacity(body.len() / 2),
        flate2::Compression::fast(),
    );
    if enc.write_all(body).is_err() {
        return (true, None);
    }
    match enc.finish() {
        // 压缩后反而变大（极短正文）时退回原始正文。
        Ok(out) if out.len() < body.len() => (true, Some(out)),
        _ => (true, None),
    }
}

/// 可压缩的响应类型：文本 / JSON / JS / XML / SVG。
pub(super) fn compressible_type(content_type: &str) -> bool {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // 事件流不能被整段缓冲压缩，流式路径也不经过这里，显式排除更稳妥。
    !ct.starts_with("text/event-stream")
        && (ct.starts_with("text/")
            || ct.contains("json")
            || ct.contains("javascript")
            || ct.contains("xml")
            || ct.contains("svg"))
}

/// 解析 Accept-Encoding 是否接受 gzip（显式 `gzip` / `x-gzip` 优先于 `*`）。
pub(super) fn accepts_gzip(value: &str) -> bool {
    let mut wildcard = None;
    for part in value.split(',') {
        let mut segs = part.trim().split(';');
        let token = segs.next().unwrap_or("").trim().to_ascii_lowercase();
        let q = segs
            .find_map(|p| {
                let (k, v) = p.trim().split_once('=')?;
                if k.trim().eq_ignore_ascii_case("q") {
                    v.trim().parse::<f32>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(1.0);
        match token.as_str() {
            "gzip" | "x-gzip" => return q > 0.0,
            "*" => wildcard = Some(q > 0.0),
            _ => {}
        }
    }
    wildcard.unwrap_or(false)
}

/// 把线程局部里的静态文件计划写进响应体。
///
/// 单段：seek 到 offset 后精确复制 len 字节；多段：逐段写预生成的段头，seek 到
/// 段起点复制段长，再写 CRLF，最后写结束边界。复制少于预期说明文件在发送期间
/// 被截断，返回错误让调用方关闭连接，避免客户端拿到与 Content-Length 不符的正文。
pub(super) fn write_static_body<S: Write>(stream: &mut S, sf: StaticResponseFile) -> std::io::Result<()> {
    let StaticResponseFile {
        file,
        offset,
        len,
        multipart,
        ..
    } = sf;
    let Some(mut file) = file else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "静态响应缺少文件句柄",
        ));
    };
    match multipart {
        Some(plan) => {
            for (head, &(start, part_len)) in plan.part_heads.iter().zip(plan.ranges.iter()) {
                stream.write_all(head)?;
                file.seek(SeekFrom::Start(start))?;
                let copied = std::io::copy(&mut (&mut file).take(part_len), &mut *stream)?;
                if copied != part_len {
                    return Err(static_truncated());
                }
                stream.write_all(b"\r\n")?;
            }
            stream.write_all(&plan.tail)?;
        }
        None => {
            if offset != 0 {
                file.seek(SeekFrom::Start(offset))?;
            }
            let copied = std::io::copy(&mut (&mut file).take(len), &mut *stream)?;
            if copied != len {
                return Err(static_truncated());
            }
        }
    }
    Ok(())
}

/// 文件在发送期间变短（被截断/替换）时的错误。
pub(super) fn static_truncated() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "静态文件在发送过程中被截断",
    )
}

pub(super) fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

pub(super) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 从 `from` 起检查是否出现没有前置 CR 的 LF（多字节边界向前多看一个字节）。
pub(super) fn has_bare_lf(buf: &[u8], from: usize) -> bool {
    let start = from.saturating_sub(1);
    buf[start..]
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b'\n' && (start + i == 0 || buf[start + i - 1] != b'\r'))
}
