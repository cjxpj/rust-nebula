use super::*;

#[derive(Clone, Default)]
pub struct ServerRequestInfo {
    pub url_path: String,
    pub method: String,
    pub query: HashMap<String, String>,
    pub remote_addr: String,
}

/// 设置当前线程的请求上下文（处理请求前调用）。
pub fn set_request_info(info: ServerRequestInfo) {
    CURRENT_REQ.with(|c| *c.borrow_mut() = Some(info));
    REQ_HEADERS.with(|h| h.borrow_mut().clear());
    REQ_SECURE.with(|s| s.set(false));
    CSRF_CURRENT.with(|c| *c.borrow_mut() = None);
    RESP_HEADERS.with(|h| h.borrow_mut().clear());
    RESP_COOKIES.with(|c| c.borrow_mut().clear());
    RESP_STATUS.with(|s| s.set(0));
    RESP_BODY.with(|b| *b.borrow_mut() = None);
    STREAM_STARTED.with(|s| s.set(false));
    STREAM_FAILED.with(|s| s.set(false));
    STREAM_BUF.with(|b| b.borrow_mut().clear());
    // 上一个请求若在写响应前异常退出，未消费的文件句柄在这里兜底关闭。
    RESP_FILE.with(|f| *f.borrow_mut() = None);
}

/// 记录当前请求头（键统一小写）。必须在 set_request_info 之后调用。
pub fn set_request_headers(headers: &HashMap<String, String>) {
    REQ_HEADERS.with(|h| {
        let mut out = h.borrow_mut();
        out.clear();
        for (k, v) in headers {
            out.insert(k.to_ascii_lowercase(), v.clone());
        }
    });
}

/// 当前请求是否为 TLS 连接（用于 Secure Cookie 自动判定）。
pub fn set_request_secure(secure: bool) {
    REQ_SECURE.with(|s| s.set(secure));
}

/// 当前请求是否经 TLS。
pub fn request_is_secure() -> bool {
    REQ_SECURE.with(|s| s.get())
}

/// 读取当前请求头（名称不区分大小写）。
pub fn request_header(name: &str) -> Option<String> {
    let key = name.to_ascii_lowercase();
    REQ_HEADERS.with(|h| h.borrow().get(&key).cloned())
}

/// 读取当前请求的 Cookie 值（RFC 6265 的 name=value 对，名称区分大小写）。
pub fn request_cookie(name: &str) -> Option<String> {
    let raw = request_header("cookie")?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// 本次请求已生成的 CSRF 令牌（避免一次响应里生成多个不同令牌）。
pub fn cached_csrf() -> Option<String> {
    CSRF_CURRENT.with(|c| c.borrow().clone())
}

/// 缓存本次请求的 CSRF 令牌。
pub fn set_cached_csrf(token: &str) {
    CSRF_CURRENT.with(|c| *c.borrow_mut() = Some(token.to_string()));
}

/// 读取当前请求上下文。
pub fn request_info() -> Option<ServerRequestInfo> {
    CURRENT_REQ.with(|c| c.borrow().clone())
}

/// 记录一条响应头。名称/值里的 CR/LF 一律拒绝，避免响应头注入。
pub fn set_response_header(k: &str, v: &str) {
    let name = k.trim();
    if name.is_empty() || name.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
        return;
    }
    RESP_HEADERS.with(|h| h.borrow_mut().insert(name.to_string(), v.to_string()));
}

/// 取走已记录的响应头。
pub fn take_response_headers() -> HashMap<String, String> {
    RESP_HEADERS.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

/// 记录一条 Set-Cookie（同名覆盖；值由 `$设置cookie` 组装好）。
pub fn push_response_cookie(name: &str, line: String) {
    RESP_COOKIES.with(|c| {
        let mut v = c.borrow_mut();
        match v.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = line,
            None => v.push((name.to_string(), line)),
        }
    });
}

/// 取走已记录的 Set-Cookie 行。
pub fn take_response_cookies() -> Vec<String> {
    RESP_COOKIES.with(|c| {
        std::mem::take(&mut *c.borrow_mut())
            .into_iter()
            .map(|(_, line)| line)
            .collect()
    })
}

/// Cookie 名是否为合法的 RFC 6265 token。
pub fn valid_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_ascii_control() || c.is_whitespace() || "()<>@,;:\\\"/[]?={}".contains(c))
}

/// 组装并记录一条 Set-Cookie。默认安全属性由调用方传入：
/// HttpOnly、SameSite=Lax、HTTPS 下 Secure 由上层决定。
pub fn push_cookie(
    name: &str,
    value: &str,
    max_age: i64,
    path: &str,
    http_only: bool,
    same_site: &str,
    secure: bool,
) -> Result<(), String> {
    if !valid_cookie_name(name) {
        return Err(format!("Cookie 名称不合法：{}", name));
    }
    if value.chars().any(|c| c == ';' || c.is_ascii_control()) {
        return Err("Cookie 值不能包含分号、控制字符或换行（请先编码）".to_string());
    }
    if path.chars().any(|c| c == ';' || c.is_ascii_control()) {
        return Err("Cookie 路径不能包含分号、控制字符或换行".to_string());
    }
    let same = match same_site.trim() {
        "" | "lax" | "Lax" => "Lax",
        "strict" | "Strict" => "Strict",
        "none" | "None" => "None",
        other => return Err(format!("SameSite 只能是 Lax/Strict/None：{}", other)),
    };
    if same == "None" && !secure {
        return Err("SameSite=None 必须同时启用 Secure".to_string());
    }
    let mut line = format!("{}={}", name, value);
    if !path.is_empty() {
        line.push_str(&format!("; Path={}", path));
    }
    if http_only {
        line.push_str("; HttpOnly");
    }
    line.push_str(&format!("; SameSite={}", same));
    if max_age != 0 {
        line.push_str(&format!("; Max-Age={}", max_age));
    }
    if secure {
        line.push_str("; Secure");
    }
    push_response_cookie(name, line);
    Ok(())
}

/// 记录响应状态。
pub fn set_response_status(code: u16) {
    RESP_STATUS.with(|s| s.set(code));
}

/// 取走响应状态（0 表示未设置）。
pub fn take_response_status() -> u16 {
    RESP_STATUS.with(|s| s.replace(0))
}

/// 查看响应状态但不取走（0 表示未设置）。
pub fn peek_response_status() -> u16 {
    RESP_STATUS.with(|s| s.get())
}

/// 记录原始响应体（字节级）。供 $输出文件$ 等直出二进制内容。
pub fn set_response_body(body: Vec<u8>) {
    RESP_BODY.with(|b| *b.borrow_mut() = Some(body));
}

/// 取走已记录的原始响应体（None 表示未设置）。
pub fn take_response_body() -> Option<Vec<u8>> {
    RESP_BODY.with(|b| b.borrow_mut().take())
}

pub(super) static CORS_ENABLED: AtomicBool = AtomicBool::new(false);

/// 设置全局 CORS 开关（由控制面板按配置 / 服务器 设置跨域 调用）。
pub fn set_cors(enabled: bool) {
    CORS_ENABLED.store(enabled, Ordering::SeqCst);
}

/// 当前是否启用 CORS。
pub fn cors_enabled() -> bool {
    CORS_ENABLED.load(Ordering::SeqCst)
}

/// 计算本请求应回显的 `Access-Control-Allow-Origin`。
///
/// 白名单为空时沿用旧行为返回 `*`；配置白名单后只回显命中的来源，
/// 不命中则不发送任何 CORS 头（失败关闭）。
pub(crate) fn cors_allow_origin() -> Option<String> {
    cors_origin_for(request_header("origin").as_deref())
}

/// 按来源头计算应回显的 CORS 来源；HTTP/2 路径在异步线程上直接传请求头值。
pub(crate) fn cors_origin_for(origin: Option<&str>) -> Option<String> {
    let allow = crate::host::settings::list_of("CORS_ALLOW_ORIGINS", crate::host::settings::CORS_ALLOW_ORIGINS);
    if allow.is_empty() {
        return Some("*".to_string());
    }
    let origin = origin?.trim();
    if origin.is_empty() {
        return None;
    }
    allow
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(origin))
        .then(|| origin.to_string())
}

/// 记录当前请求的原始请求体并解析出表单字段（处理请求前调用）。
pub fn set_request_body(body: Vec<u8>) {
    let mut form = parse_body_form(&body);
    // 流式 multipart 的正文不在 body 中，普通字段来自上传上下文。
    if let Some(fields) = crate::net::http::multipart::with_current(|u| u.fields().clone()) {
        form.extend(fields);
    }
    REQ_BODY.with(|b| *b.borrow_mut() = body);
    REQ_FORM.with(|f| *f.borrow_mut() = form);
}

/// 当前请求的原始请求体（无则空）。
pub fn request_body() -> Vec<u8> {
    REQ_BODY.with(|b| b.borrow().clone())
}

/// 当前请求解析出的表单字段（无则空表）。
pub fn request_form() -> HashMap<String, String> {
    REQ_FORM.with(|f| f.borrow().clone())
}

/// 取单个表单字段（供 $post key$ 使用）。
pub fn request_form_get(key: &str) -> Option<String> {
    REQ_FORM.with(|f| f.borrow().get(key).cloned())
}

/// 解析请求体为表单字段：application/json 取顶层标量字段，其余按 urlencoded 解析。
pub(super) fn parse_body_form(body: &[u8]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if body.is_empty() {
        return m;
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(trimmed)
        {
            for (k, v) in o {
                let s = match v {
                    serde_json::Value::String(s) => s,
                    serde_json::Value::Null => continue,
                    other => other.to_string(),
                };
                m.insert(k, s);
            }
            return m;
        }
    }
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        m.insert(url_decode_body(k), url_decode_body(v));
    }
    m
}

/// urlencoded 解码（+ 视作空格，%xx 解码）。
pub(super) fn url_decode_body(s: &str) -> String {
    percent_encoding::percent_decode_str(&s.replace('+', " "))
        .decode_utf8_lossy()
        .to_string()
}

pub(super) struct ParsedHttp {
    pub(super) method: String,
    pub(super) target: String,
    pub(super) headers: HashMap<String, String>,
    pub(super) body: Vec<u8>,
    /// 流式 multipart 的解析结果；正文没有进入 `body`。
    pub(super) uploads: Option<crate::net::http::multipart::Uploads>,
    /// 客户端是否希望复用连接（HTTP/1.1 默认复用，HTTP/1.0 需显式 keep-alive）。
    pub(super) keep_alive: bool,
    /// 本次请求是否精确停在字节边界，可安全复用连接（chunked 解码会预读，故不可复用）。
    pub(super) reusable: bool,
}

/// 一次读取的结果：客户端直接关闭、请求过大、请求格式错误、服务端错误或完整请求。
pub(super) enum ReadHttp {
    Empty,
    /// 请求头在绝对截止时间内没有收完（Slowloris）。
    HeaderTimeout,
    TooLarge,
    BadRequest,
    InternalError,
    Request(ParsedHttp),
}

/// 按服务器实例的运行期上限与普通请求体上限，计算一次 multipart 请求的限制。
pub(super) fn multipart_limits(srv: &ServerLimits, max_body: usize) -> crate::net::http::multipart::Limits {
    crate::net::http::multipart::Limits::from_parts(
        srv.multipart_max_bytes,
        srv.stream_body_bytes,
        max_body,
        srv.multipart_max_file_bytes as u64,
        srv.multipart_max_files,
        srv.multipart_max_field_bytes as u64,
    )
}

/// 从任意字节流读取一个 HTTP/1.1 请求（头部 + 正文）。
/// TLS 流与明文 TcpStream 共用，避免两套解析逻辑出现安全差异。
///
/// 支持 Content-Length 定长正文和 Transfer-Encoding: chunked；分块正文按块增量解码，
/// 累计超过上限立即返回 413；分块 + multipart 时把增量解码器直接交给流式解析器，
/// 正文不进入内存。
///
/// 正文总字节上限的统一策略：普通请求（定长与 chunked）只受 `max_body` 约束；
/// 流式 multipart 受 `min(HTTP_MAX_STREAM_BODY_BYTES, MULTIPART_MAX_BYTES)`
/// 约束（`MULTIPART_MAX_BYTES == 0` 时回退到 `max_body`），见
/// [`crate::net::http::multipart::resolve_max_total`]。multipart 的 Content-Length 超过该
/// 上限时在读取正文之前直接 413；chunked 则在累计超限的块边界 413，并停止读取、
/// 丢弃已落盘的临时文件。
///
/// 重复且不一致的 Content-Length、非数字长度、不支持的 Transfer-Encoding、
/// 同时出现 Content-Length 与 Transfer-Encoding（请求走私），以及提前断开的正文
/// 都返回 400。
pub(super) fn read_http_pending<S: Read>(
    stream: &mut S,
    pending: &mut Vec<u8>,
    max_body: usize,
    header_timeout: Duration,
    srv_limits: &ServerLimits,
) -> std::io::Result<ReadHttp> {
    // 长连接：上一次请求多读到的字节在这里继续使用，保证流水线请求不丢失。
    let mut buf: Vec<u8> = std::mem::take(pending);
    let mut tmp = [0u8; 4096];
    let mut scanned = 0usize;
    // 请求头阶段用绝对截止时间，而不是「每次读超时就从头计时」：
    // 慢速客户端持续发 1 字节也无法把连接无限续期。
    let header_started = Instant::now();
    let header_end = loop {
        // 先看缓冲区里是否已经有完整请求头（长连接上次多读的流水线字节），避免无谓阻塞。
        if let Some(end) = find_subslice(&buf, b"\r\n\r\n").map(|p| p + 4) {
            if has_bare_lf(&buf[..end], scanned) {
                return Ok(ReadHttp::BadRequest);
            }
            break end;
        }
        if header_started.elapsed() > header_timeout {
            return Ok(ReadHttp::HeaderTimeout);
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(ReadHttp::Empty);
        }
        buf.extend_from_slice(&tmp[..n]);
        // 头部区域只允许 CRLF；裸 LF 会让不同实现的边界判定产生分歧。
        // 已经收全头部时只检查到头部结束，避免把正文里的 LF 当成格式错误。
        let found = find_subslice(&buf, b"\r\n\r\n").map(|p| p + 4);
        let header_limit = found.unwrap_or(buf.len());
        if has_bare_lf(&buf[..header_limit], scanned) {
            return Ok(ReadHttp::BadRequest);
        }
        scanned = buf.len();
        if let Some(end) = found {
            break end;
        }
        if header_started.elapsed() > header_timeout {
            return Ok(ReadHttp::HeaderTimeout);
        }
        if buf.len() > (1 << 20) {
            return Ok(ReadHttp::TooLarge);
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    // 请求行必须严格是「方法 SP 目标 SP 版本」，多空格/缺版本一律 400。
    let mut rl = req_line.split(' ');
    let method = rl.next().unwrap_or("").to_string();
    let target = rl.next().unwrap_or("").to_string();
    let version = rl.next().unwrap_or("");
    if method.is_empty()
        || target.is_empty()
        || rl.next().is_some()
        || !valid_header_name(&method)
        || !matches!(version, "HTTP/1.1" | "HTTP/1.0")
    {
        return Ok(ReadHttp::BadRequest);
    }
    // 源服务器不接受 absolute-form；否则前置代理与源站会解析出不同的路径。
    let target_head = target.get(..8).unwrap_or(&target).to_ascii_lowercase();
    if target_head.starts_with("http://") || target_head.starts_with("https://") {
        return Ok(ReadHttp::BadRequest);
    }

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut content_length: Option<usize> = None;
    let mut transfer_encodings: Vec<String> = Vec::new();
    let mut framing_bad = false;
    for l in lines {
        if l.is_empty() {
            continue;
        }
        // obs-fold（续行）已废弃，且在代理链里无法安全地重建原值。
        if l.starts_with(' ') || l.starts_with('\t') {
            return Ok(ReadHttp::BadRequest);
        }
        let Some((raw_name, raw_value)) = l.split_once(':') else {
            return Ok(ReadHttp::BadRequest);
        };
        let name = raw_name.trim();
        if name.is_empty() || name.len() > 1024 || !valid_header_name(name) {
            return Ok(ReadHttp::BadRequest);
        }
        let k = name.to_ascii_lowercase();
        let v = raw_value.trim().to_string();
        // 重复的 Authorization / Host 会让边缘设备与源站看到不同身份，直接拒绝。
        if let Some(prev) = headers.get(&k) {
            if (k == "authorization" || k == "host") && prev != &v {
                framing_bad = true;
            }
        }
        if k == "content-length" {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                framing_bad = true;
            } else {
                match v.parse::<usize>() {
                    Ok(n) => match content_length {
                        Some(old) if old != n => framing_bad = true,
                        Some(_) => {}
                        None => content_length = Some(n),
                    },
                    // 纯数字但超出 usize：一定大于上限，按 413 处理。
                    Err(_) => return Ok(ReadHttp::TooLarge),
                }
            }
        } else if k == "transfer-encoding" {
            transfer_encodings.push(v.clone());
        }
        headers.insert(k, v);
    }
    if framing_bad {
        return Ok(ReadHttp::BadRequest);
    }
    // RFC 9112：HTTP/1.1 必须携带 Host，缺失时按 400 处理。
    if version == "HTTP/1.1" && !headers.contains_key("host") {
        return Ok(ReadHttp::BadRequest);
    }

    // 只接受恰好一个 chunked 或一个 identity。重复、未知编码、chunked 与 identity
    // 混用都无法安全确定正文边界，统一按 400 拒绝。
    let mut chunked = false;
    let mut identity = false;
    let mut te_bad = false;
    for value in &transfer_encodings {
        for raw in value.split(',') {
            match raw.trim().to_ascii_lowercase().as_str() {
                "chunked" if !chunked => chunked = true,
                "identity" if !identity => identity = true,
                _ => te_bad = true,
            }
        }
    }
    if te_bad
        || (chunked && identity)
        || (!transfer_encodings.is_empty() && content_length.is_some())
    {
        return Ok(ReadHttp::BadRequest);
    }

    // 本次请求在 buf 中实际消耗到的位置；用于把多读到的流水线字节留给下一次请求。
    let mut consumed = header_end;
    // chunked 解码器会预读，无法可靠还原边界，因此分块请求不参与长连接复用。
    let mut reusable = true;
    let mut uploads: Option<crate::net::http::multipart::Uploads> = None;
    let body = if chunked {
        reusable = false;
        let prefix = &buf[header_end..];
        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        // 分块 + 流式 multipart：把增量解码器直接交给 multipart 解析器，正文边解码
        // 边落盘，不先聚合成 Vec。开关关闭时仍走下面的整体缓冲路径。
        if crate::host::settings::MULTIPART_STREAM
            && crate::net::http::multipart::is_multipart_form_data(content_type)
        {
            let Some(boundary) = crate::net::http::multipart::boundary_from_content_type(content_type) else {
                return Ok(ReadHttp::BadRequest);
            };
            // chunked 没有 Content-Length，正文总字节上限由 multipart 专用上限与流式
            // 总上限取较小者（普通请求体上限只约束非 multipart 正文）。解析器不需要
            // 长度提示（等价于传 None），这里也不伪造 Content-Length，否则会提前截断
            // 或把下一个请求读进正文。
            let limits = multipart_limits(srv_limits, max_body);
            let mut reader =
                chunked::ChunkedReader::new(prefix, &mut *stream, limits.max_total as usize);
            match crate::net::http::multipart::parse_stream(&mut reader, &boundary, &limits) {
                Ok(parsed) => {
                    // 解析器停在结束 boundary；把剩余的块尾与 trailer 也读掉，既校验
                    // framing，也保证字节流精确停在请求边界。
                    match reader.drain() {
                        Ok(()) => {
                            debug_assert!(reader.is_done(), "chunked 解码器没有停在请求边界");
                            uploads = Some(parsed);
                            Vec::new()
                        }
                        Err(ChunkError::Io(e)) => return Err(e),
                        Err(ChunkError::TooLarge) => return Ok(ReadHttp::TooLarge),
                        Err(ChunkError::Malformed) => return Ok(ReadHttp::BadRequest),
                    }
                }
                Err(crate::net::http::multipart::MultipartError::TooLarge { .. }) => {
                    return Ok(ReadHttp::TooLarge)
                }
                Err(crate::net::http::multipart::MultipartError::BadRequest(_)) => {
                    return Ok(ReadHttp::BadRequest)
                }
                Err(crate::net::http::multipart::MultipartError::Io(_)) => {
                    // 解析器把分块解码器的 io::Error 包装成 Io；结构化原因还在解码器
                    // 里，按它还原 413/400，其余（连接中断等）按 500 处理。
                    match reader.error() {
                        Some(ChunkError::TooLarge) => return Ok(ReadHttp::TooLarge),
                        Some(ChunkError::Malformed) => return Ok(ReadHttp::BadRequest),
                        _ => return Ok(ReadHttp::InternalError),
                    }
                }
            }
        } else {
            match chunked::decode(prefix, stream, max_body) {
                Ok(body) => body,
                Err(ChunkError::Io(e)) => return Err(e),
                Err(ChunkError::TooLarge) => return Ok(ReadHttp::TooLarge),
                Err(ChunkError::Malformed) => return Ok(ReadHttp::BadRequest),
            }
        }
    } else {
        let content_length = content_length.unwrap_or(0);
        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        // 流式 multipart：正文不进入内存，直接解析到临时文件；定长正文按
        // Content-Length 截断，避免把流水线里的下一个请求读进正文。
        if crate::host::settings::MULTIPART_STREAM
            && crate::net::http::multipart::is_multipart_form_data(content_type)
        {
            let Some(boundary) = crate::net::http::multipart::boundary_from_content_type(content_type) else {
                return Ok(ReadHttp::BadRequest);
            };
            // 已知长度：超过 multipart 总上限（含流式总上限）时在读正文之前拒绝，
            // 不创建临时目录，也不消耗连接上的正文。
            let limits = multipart_limits(srv_limits, max_body);
            if content_length as u64 > limits.max_total {
                return Ok(ReadHttp::TooLarge);
            }
            let prefix = &buf[header_end..];
            let mut reader = std::io::Cursor::new(prefix)
                .chain(stream)
                .take(content_length as u64);
            match crate::net::http::multipart::parse_stream(&mut reader, &boundary, &limits) {
                Ok(parsed) => {
                    uploads = Some(parsed);
                    consumed = header_end.saturating_add(content_length);
                    Vec::new()
                }
                Err(crate::net::http::multipart::MultipartError::TooLarge { .. }) => {
                    return Ok(ReadHttp::TooLarge)
                }
                Err(crate::net::http::multipart::MultipartError::BadRequest(_)) => {
                    return Ok(ReadHttp::BadRequest)
                }
                Err(crate::net::http::multipart::MultipartError::Io(_)) => return Ok(ReadHttp::InternalError),
            }
        } else {
            if content_length > max_body {
                return Ok(ReadHttp::TooLarge);
            }
            let Some(body_end) = header_end.checked_add(content_length) else {
                return Ok(ReadHttp::TooLarge);
            };
            while buf.len() < body_end {
                let n = stream.read(&mut tmp)?;
                if n == 0 {
                    return Ok(ReadHttp::BadRequest);
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            // 只取 Content-Length 指定的字节；多读到的流水线字节留给下一次请求。
            consumed = body_end;
            buf[header_end..body_end].to_vec()
        }
    };
    // 把超出本次请求的字节保留给下一个请求；chunked 无法确定边界，直接丢弃并关闭。
    if reusable {
        let cut = consumed.min(buf.len());
        *pending = buf.split_off(cut);
    } else {
        pending.clear();
    }
    let keep_alive = connection_keep_alive(version, &headers);
    Ok(ReadHttp::Request(ParsedHttp {
        method,
        target,
        headers,
        body,
        uploads,
        keep_alive,
        reusable,
    }))
}

/// HTTP/1.1 默认复用连接；HTTP/1.0 只有显式 `Connection: keep-alive` 才复用。
pub(super) fn connection_keep_alive(version: &str, headers: &HashMap<String, String>) -> bool {
    let tokens = headers
        .get("connection")
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_default();
    let has = |token: &str| tokens.split(',').any(|t| t.trim() == token);
    if version == "HTTP/1.0" {
        has("keep-alive")
    } else {
        !has("close")
    }
}

/// 测试用简化入口：单次读取，忽略流水线残留。
#[cfg(test)]
pub(super) fn read_http<S: Read>(stream: &mut S, max_body: usize) -> std::io::Result<ReadHttp> {
    let mut pending = Vec::new();
    read_http_pending(
        stream,
        &mut pending,
        max_body,
        Duration::from_millis(crate::host::settings::HTTP_HEADER_TIMEOUT_MS),
        &ServerLimits::default(),
    )
}

pub(super) fn write_error<S: Write>(stream: &mut S, status: u16, text: &str) -> std::io::Result<()> {
    let mut resp = HttpResponse::text(text);
    resp.status = status;
    write_response(stream, &resp, &HashMap::new(), false)
}

pub(super) fn write_too_large<S: Write>(stream: &mut S) -> std::io::Result<()> {
    write_error(stream, 413, "Payload Too Large")
}

pub(super) fn write_bad_request<S: Write>(stream: &mut S) -> std::io::Result<()> {
    write_error(stream, 400, "Bad Request")
}

pub(super) fn write_request_timeout<S: Write>(stream: &mut S) -> std::io::Result<()> {
    write_error(stream, 408, "Request Timeout")
}

/// 超限响应写出后短暂丢弃剩余输入，避免 Windows 在未读数据上直接 RST 导致客户端收不到状态码。
pub(super) fn drain_briefly(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut buf = [0u8; 8192];
    let mut drained = 0usize;
    while drained < 256 * 1024 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(_) => break,
        }
    }
}

/// 把流式上传结果挂到当前线程；Drop 时恢复安装前的上下文并清理本次临时目录。
pub(super) struct UploadsScope {
    pub(super) previous: Option<crate::net::http::multipart::Uploads>,
}

impl Drop for UploadsScope {
    fn drop(&mut self) {
        // 返回值是本次上传，在这里析构并删除临时目录；previous 恢复为当前上下文。
        let _ = crate::net::http::multipart::set_current(self.previous.take());
    }
}

pub(super) fn install_uploads(uploads: Option<crate::net::http::multipart::Uploads>) -> UploadsScope {
    UploadsScope {
        previous: crate::net::http::multipart::set_current(uploads),
    }
}
