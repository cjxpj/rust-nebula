use super::*;

#[test]
fn target_path_is_normalized_after_decoding() {
    assert_eq!(normalize_target_path("/a/../b"), "/b");
    assert_eq!(
        normalize_target_path("/..%2f..%2fetc/passwd"),
        "/etc/passwd"
    );
    assert_eq!(normalize_target_path("/a/./b//c"), "/a/b/c");
    assert_eq!(normalize_target_path("/a/%2e%2e/b"), "/b");
    assert_eq!(normalize_target_path("/a%5c..%5cb"), "/b");
    assert_eq!(normalize_target_path("/"), "/");
}

#[test]
fn gzip_only_for_accepted_text_responses() {
    use flate2::read::GzDecoder;
    let mut h = HashMap::new();
    h.insert("accept-encoding".to_string(), "br, gzip;q=0.8".to_string());
    set_request_headers(&h);
    let text = vec![b'a'; 4096];
    let (vary, gz) = dynamic_gzip("text/plain; charset=utf-8", &text, &HashMap::new());
    assert!(vary, "可压缩类型应声明 Vary");
    let gz = gz.expect("客户端接受 gzip 时应压缩");
    let mut out = Vec::new();
    GzDecoder::new(&gz[..]).read_to_end(&mut out).unwrap();
    assert_eq!(out, text);

    // 二进制类型、短正文、显式拒绝都不压缩。
    let (vary, gz) = dynamic_gzip("image/png", &text, &HashMap::new());
    assert!(!vary && gz.is_none());
    let (_, gz) = dynamic_gzip("text/plain", b"tiny", &HashMap::new());
    assert!(gz.is_none());
    h.insert("accept-encoding".to_string(), "gzip;q=0".to_string());
    set_request_headers(&h);
    let (vary, gz) = dynamic_gzip("text/plain", &text, &HashMap::new());
    assert!(vary && gz.is_none(), "q=0 表示明确拒绝");
    assert!(accepts_gzip("*"));
    assert!(!accepts_gzip("identity"));
}

#[test]
fn websocket_origin_must_match_host() {
    let mut h = HashMap::new();
    h.insert("host".to_string(), "127.0.0.1:8080".to_string());
    assert!(ws_origin_allowed(&h), "无 Origin 的本地客户端应放行");
    h.insert("origin".to_string(), "http://127.0.0.1:8080".to_string());
    assert!(ws_origin_allowed(&h), "同源 Origin 应放行");
    h.insert("origin".to_string(), "http://evil.example".to_string());
    assert!(!ws_origin_allowed(&h), "跨站 Origin 必须拒绝");
    h.insert("origin".to_string(), "null".to_string());
    assert!(!ws_origin_allowed(&h), "null Origin 必须拒绝");
}

#[test]
fn ws_writer_thread_exits_after_finish() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let client = thread::spawn(move || TcpStream::connect(addr).unwrap());
    let (server, _) = listener.accept().unwrap();
    let writer = WsWriter::with_limits(server, 1024, 64 * 1024, false, "/test").unwrap();
    let weak = Arc::downgrade(&writer.inner);
    writer.finish();
    drop(writer);

    let mut client = client.join().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = [0u8; 1];
    assert_eq!(client.read(&mut buf).unwrap_or(0), 0, "写线程应关闭套接字");

    for _ in 0..200 {
        if weak.upgrade().is_none() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("写线程未在 finish 后退出（句柄泄漏）");
}

#[test]
fn range_parser_handles_common_forms() {
    assert_eq!(parse_byte_ranges("bytes=0-4", 10), Some(Ok(vec![(0, 4)])));
    assert_eq!(parse_byte_ranges("bytes=5-", 10), Some(Ok(vec![(5, 9)])));
    assert_eq!(parse_byte_ranges("bytes=-3", 10), Some(Ok(vec![(7, 9)])));
    assert_eq!(parse_byte_ranges("bytes=0-99", 10), Some(Ok(vec![(0, 9)])));
    assert_eq!(parse_byte_ranges("bytes=10-", 10), Some(Err(())));
    assert_eq!(parse_byte_ranges("bytes=5-2", 10), Some(Err(())));
    assert_eq!(
        parse_byte_ranges("bytes=0-1,3-4", 10),
        Some(Ok(vec![(0, 1), (3, 4)]))
    );
    assert_eq!(parse_byte_ranges("bytes=0-0", 0), Some(Err(())));
    assert_eq!(parse_byte_ranges("items=0-1", 10), None);
    // 超过 8 段：忽略 Range，回退完整 200。
    assert_eq!(
        parse_byte_ranges("bytes=0-0,1-1,2-2,3-3,4-4,5-5,6-6,7-7,8-8", 10),
        None
    );
    // 总长超过文件长度 2 倍：忽略 Range；恰好 2 倍仍允许。
    assert_eq!(parse_byte_ranges("bytes=0-9,0-9,0-9", 10), None);
    assert_eq!(
        parse_byte_ranges("bytes=0-9,0-9", 10),
        Some(Ok(vec![(0, 9), (0, 9)]))
    );
    // 语法无法识别时忽略整个头，而不是 416。
    assert_eq!(parse_byte_ranges("bytes=abc", 10), None);
    // 多段中只要有一段越界就整体 416。
    assert_eq!(parse_byte_ranges("bytes=0-1,20-", 10), Some(Err(())));
}

#[test]
fn health_endpoints_expose_status_and_metrics() {
    let req = |method: &str, path: &str, remote: &str| HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        params: HashMap::new(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: Vec::new(),
        remote_addr: remote.to_string(),
    };

    let server = create("127.0.0.1:1", Arc::new(RouteRegistry::default()));
    let resp = health_endpoint(&req("GET", "/healthz", "127.0.0.1:1"), &server).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"ok\n");

    set_ready(false);
    let resp = health_endpoint(&req("GET", "/readyz", "127.0.0.1:1"), &server).unwrap();
    assert_eq!(resp.status, 503);
    assert_eq!(resp.body, b"not ready\n");
    set_ready(true);

    let resp = health_endpoint(&req("GET", "/metrics", "203.0.113.9:1"), &server).unwrap();
    assert_eq!(resp.status, 403);
    let resp = health_endpoint(&req("GET", "/metrics", "[::1]:1"), &server).unwrap();
    assert_eq!(resp.status, 200);
    let text = String::from_utf8_lossy(&resp.body);
    assert!(text.contains("nebula_http_requests_total"));
    assert!(text.contains("nebula_http_active_connections"));
    assert!(text.contains("nebula_build_info{version="));

    let resp = health_endpoint(&req("POST", "/healthz", "127.0.0.1:1"), &server).unwrap();
    assert_eq!(resp.status, 405);
    assert!(health_endpoint(&req("GET", "/nope", "127.0.0.1:1"), &server).is_none());
}

#[test]
fn per_ip_connection_slots_are_bounded_and_released() {
    let ip: IpAddr = "127.0.0.99".parse().unwrap();
    assert_eq!(
        canonical_ip("::ffff:127.0.0.99".parse().unwrap()),
        ip,
        "IPv4-mapped IPv6 应归一为 IPv4"
    );
    let first = reserve_conn(Some(ip), 1).expect("第一个连接应被接受");
    assert!(reserve_conn(Some(ip), 1).is_none(), "超过每 IP 上限应拒绝");
    drop(first);
    let second = reserve_conn(Some(ip), 1).expect("释放后应可再次连接");
    drop(second);

    let mut counts = HashMap::new();
    assert!(reserve_ip_slot(&mut counts, ip, 2));
    assert!(reserve_ip_slot(&mut counts, ip, 2));
    assert!(!reserve_ip_slot(&mut counts, ip, 2));
    release_ip_slot(&mut counts, ip);
    assert!(reserve_ip_slot(&mut counts, ip, 2));
    release_ip_slot(&mut counts, ip);
    release_ip_slot(&mut counts, ip);
    assert!(counts.is_empty());
}

#[test]
fn per_ip_limit_parser_rejects_out_of_range() {
    assert_eq!(parse_max_conns_per_ip("64"), Some(64));
    assert_eq!(parse_max_conns_per_ip("0"), Some(0));
    assert_eq!(
        parse_max_conns_per_ip("4096"),
        Some(MAX_CONFIGURED_CONNS_PER_IP)
    );
    assert_eq!(parse_max_conns_per_ip("4097"), None);
    assert_eq!(parse_max_conns_per_ip("-1"), None);
    assert_eq!(parse_max_conns_per_ip(""), None);
}

#[test]
fn server_limits_can_be_read_and_overridden_by_name() {
    let mut limits = ServerLimits::default();
    assert_eq!(
        limits.get("最大连接数").unwrap(),
        crate::host::settings::http_max_conns().to_string()
    );
    limits.set("WS消息上限", "8MB").unwrap();
    assert_eq!(limits.ws_max_message, 8 * 1024 * 1024);
    assert_eq!(limits.get("WS消息上限").unwrap(), (8 * 1024 * 1024).to_string());
    // 0 对 WS 消息上限非法；对超时类合法，表示不限制。
    assert!(limits.set("WS消息上限", "0").is_err());
    limits.set("HTTP2空闲超时", "0").unwrap();
    assert_eq!(limits.h2_idle_timeout_ms, 0);
    assert!(limits.set("不存在的上限", "1").is_err());
    assert!(limits.get("不存在的上限").is_none());
}

#[test]
fn parse_body_limit_accepts_units_and_rejects_unsafe_values() {
    assert_eq!(parse_body_limit("1048576"), Some(1024 * 1024));
    assert_eq!(parse_body_limit("512KB"), Some(512 * 1024));
    assert_eq!(parse_body_limit("2mb"), Some(2 * 1024 * 1024));
    assert_eq!(parse_body_limit("1024k"), Some(1024 * 1024));
    assert_eq!(parse_body_limit("64MB"), Some(MAX_CONFIGURED_BODY_BYTES));
    assert_eq!(parse_body_limit("65MB"), None);
    assert_eq!(parse_body_limit("0"), None);
    assert_eq!(parse_body_limit("1.5MB"), None);
    assert_eq!(parse_body_limit(""), None);
}

#[test]
fn read_http_enforces_limit_and_rejects_bad_framing() {
    fn parse(raw: &[u8], max_body: usize) -> ReadHttp {
        let mut cursor = std::io::Cursor::new(raw.to_vec());
        read_http(&mut cursor, max_body).unwrap()
    }

    let exact = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloEXTRA";
    match parse(exact, 5) {
        ReadHttp::Request(p) => assert_eq!(p.body, b"hello"),
        _ => panic!("定长正文应被接受，且只取 Content-Length 字节"),
    }
    assert!(matches!(parse(exact, 4), ReadHttp::TooLarge));

    let short = b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhe";
    assert!(matches!(parse(short, 5), ReadHttp::BadRequest));

    let bad_len = b"POST / HTTP/1.1\r\nContent-Length: 5x\r\n\r\nhello";
    assert!(matches!(parse(bad_len, 5), ReadHttp::BadRequest));

    let chunked = b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\n0\r\nX-Check: 1\r\n\r\n";
    match parse(chunked, 5) {
        ReadHttp::Request(p) => assert_eq!(p.body, b"hello"),
        _ => panic!("分块正文应被接受"),
    }
    assert!(matches!(parse(chunked, 4), ReadHttp::TooLarge));

    let chunked_bad =
        b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloX\r\n0\r\n\r\n";
    assert!(matches!(parse(chunked_bad, 1024), ReadHttp::BadRequest));

    let cl_te =
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(parse(cl_te, 1024), ReadHttp::BadRequest));

    let duplicate_te = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(parse(duplicate_te, 1024), ReadHttp::BadRequest));

    let unknown_te = b"POST / HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n";
    assert!(matches!(parse(unknown_te, 1024), ReadHttp::BadRequest));

    let mixed = b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!";
    assert!(matches!(parse(mixed, 1024), ReadHttp::BadRequest));

    let same = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello";
    assert!(matches!(parse(same, 5), ReadHttp::Request(_)));

    let huge =
        b"POST / HTTP/1.1\r\nContent-Length: 99999999999999999999999999999999999999\r\n\r\n";
    assert!(matches!(parse(huge, 1024), ReadHttp::TooLarge));

    let no_body = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
    match parse(no_body, 1) {
        ReadHttp::Request(p) => assert!(p.body.is_empty()),
        _ => panic!("无正文的 GET 应正常解析"),
    }
}

#[test]
fn multipart_content_length_is_rejected_before_reading_the_body() {
    let limit = crate::net::http::multipart::Limits::from_settings(1024 * 1024).max_total;
    // 只有头部、没有正文：仍然必须提前 413，而不是读正文或报 400。
    let raw = format!(
        "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
        limit + 1
    );
    let mut cursor = std::io::Cursor::new(raw.into_bytes());
    assert!(matches!(
        read_http(&mut cursor, 1024 * 1024).unwrap(),
        ReadHttp::TooLarge
    ));
}

#[test]
fn multipart_is_not_limited_by_the_ordinary_body_limit() {
    let body = b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--B--\r\n";

    // 定长：Content-Length 远超服务器普通上限，但 multipart 仍应按专用上限解析。
    let mut raw = Vec::new();
    raw.extend_from_slice(
        format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(body);
    let mut cursor = std::io::Cursor::new(raw);
    match read_http(&mut cursor, 8).unwrap() {
        ReadHttp::Request(p) => {
            let uploads = p.uploads.expect("multipart 应走流式解析");
            assert_eq!(uploads.field("a"), Some("hello"));
        }
        _ => panic!("定长 multipart 不应受服务器普通正文上限约束"),
    }

    // 分块：同样的正文走 chunked，上限由流式总上限与 MULTIPART_MAX_BYTES 决定。
    let mut raw = Vec::new();
    raw.extend_from_slice(b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nContent-Type: multipart/form-data; boundary=B\r\n\r\n");
    raw.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
    raw.extend_from_slice(body);
    raw.extend_from_slice(b"\r\n0\r\n\r\n");
    let mut cursor = std::io::Cursor::new(raw);
    match read_http(&mut cursor, 8).unwrap() {
        ReadHttp::Request(p) => {
            let uploads = p.uploads.expect("multipart 应走流式解析");
            assert_eq!(uploads.field("a"), Some("hello"));
            assert_eq!(p.body.len(), 0, "流式解析不应把正文留在内存里");
        }
        _ => panic!("分块 multipart 不应受服务器普通正文上限约束"),
    }
}

#[test]
fn etag_matching_accepts_lists_and_weak_tags() {
    let meta = crate::net::http::static_files::StaticMeta {
        path: std::path::PathBuf::new(),
        len: 5,
        modified: None,
        mime: "text/plain",
        etag_base: "5-0".to_string(),
    };
    let etag = meta.etag(None);
    assert!(etag_matches("*", &etag));
    assert!(etag_matches(&format!("\"other\", {etag}"), &etag));
    assert!(etag_matches(&format!("W/{}", etag), &etag));
    assert!(!etag_matches("\"other\"", &etag));

    // 同一字节的 identity / br / gzip 表示必须得到不同 ETag。
    let br = meta.etag(Some(crate::net::http::static_files::StaticEncoding::Br));
    let gzip = meta.etag(Some(crate::net::http::static_files::StaticEncoding::Gzip));
    assert_ne!(br, etag);
    assert_ne!(gzip, etag);
    assert_ne!(br, gzip);
    assert!(br.ends_with("-br\""));
    assert!(gzip.ends_with("-gzip\""));
}

#[test]
fn status_reasons_cover_routing_and_cache_responses() {
    assert_eq!(reason(405), "Method Not Allowed");
    assert_eq!(reason(304), "Not Modified");
    assert_eq!(reason(206), "Partial Content");
    assert_eq!(reason(416), "Range Not Satisfiable");
    assert_eq!(reason(503), "Service Unavailable");
    assert_eq!(reason(599), "Unknown");
}

#[test]
fn static_file_direct_output_negotiates_encoding_and_cache() {
    let dir = std::env::temp_dir().join(format!("nebula_out_static_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("app.js");
    std::fs::write(&file, b"console.log(1)").unwrap();
    std::fs::write(dir.join("app.js.br"), b"BR").unwrap();
    std::fs::write(dir.join("app.js.gz"), b"GZ").unwrap();

    let mut headers = HashMap::new();
    headers.insert("accept-encoding".to_string(), "br, gzip".to_string());
    set_request_headers(&headers);
    assert!(serve_static_file(&file, Some("public, max-age=31536000")));
    let out = take_response_headers();
    assert_eq!(take_response_status(), 200);
    assert_eq!(out.get("Content-Encoding").map(String::as_str), Some("br"));
    assert_eq!(
        out.get("Cache-Control").map(String::as_str),
        Some("public, max-age=31536000")
    );
    assert_eq!(out.get("Vary").map(String::as_str), Some("Accept-Encoding"));
    let etag = out.get("ETag").cloned().expect("应返回 ETag");
    drop(take_static_response_file().expect("200 应准备文件句柄"));

    headers.insert("if-none-match".to_string(), etag);
    set_request_headers(&headers);
    assert!(serve_static_file(&file, Some("no-cache")));
    assert_eq!(take_response_status(), 304);
    assert!(
        take_static_response_file().is_none(),
        "304 不应打开文件句柄"
    );
    let out = take_response_headers();
    assert_eq!(
        out.get("Cache-Control").map(String::as_str),
        Some("no-cache")
    );

    assert!(!serve_static_file(&dir.join("missing.js"), None));
    let _ = std::fs::remove_dir_all(&dir);
}

fn header_pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn ip_addr(text: &str) -> IpAddr {
    text.parse().expect("测试用 IP 应合法")
}

/// 真实 TCP + handle_conn：模拟信任代理时 accept 阶段只占全局名额。
fn spawn_accepted(
    listener: &Arc<TcpListener>,
    server: &Arc<HttpServer>,
    per_ip: usize,
) -> thread::JoinHandle<()> {
    let listener = listener.clone();
    let server = server.clone();
    thread::spawn(move || {
        let (stream, peer) = listener.accept().expect("应接受连接");
        let guard =
            reserve_conn(Some(canonical_ip(peer.ip())), per_ip).expect("全局名额应可用");
        let _ = handle_conn(stream, server, guard);
    })
}

/// 通过真实 TCP 发一次请求，返回原始响应文本。
fn serve_one(
    addr: SocketAddr,
    listener: &Arc<TcpListener>,
    server: &Arc<HttpServer>,
    request: &str,
) -> String {
    let handle = spawn_accepted(listener, server, 0);
    let mut client = TcpStream::connect(addr).expect("连接失败");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client.write_all(request.as_bytes()).unwrap();
    let mut out = String::new();
    client.read_to_string(&mut out).unwrap_or_default();
    handle.join().unwrap();
    out
}

#[test]
fn keepalive_serves_two_requests_on_one_connection() {
    fn read_one(client: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = client.read(&mut tmp).expect("读取响应失败");
            assert!(n > 0, "长连接不应在第二个请求前关闭");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..p]).to_string();
                let len = head
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if buf.len() >= p + 4 + len {
                    return String::from_utf8_lossy(&buf).to_string();
                }
            }
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = create(&addr.to_string(), Arc::new(RouteRegistry::default()));
    server.running.store(true, Ordering::SeqCst);
    let listener = Arc::new(listener);
    let handle = spawn_accepted(&listener, &server, 0);
    let mut client = TcpStream::connect(addr).expect("连接失败");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    client
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let first = read_one(&mut client);
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    assert!(
        first.to_ascii_lowercase().contains("connection: keep-alive"),
        "HTTP/1.1 默认应复用连接：{first}"
    );

    client
        .write_all(b"GET /readyz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .unwrap();
    let second = read_one(&mut client);
    assert!(second.starts_with("HTTP/1.1 200"), "{second}");
    assert!(second.contains("ready"), "{second}");
    assert!(
        second.to_ascii_lowercase().contains("connection: close"),
        "Connection: close 应关闭连接：{second}"
    );
    handle.join().unwrap();
}

#[test]
fn client_ip_respects_custom_platform_header_names() {
    // 模拟 cloudflare 反代：peer 是受信回环代理，真实客户端在 CF-Connecting-IP 里。
    let proxy = ip_addr("127.0.0.1");
    let client = ip_addr("198.51.100.7");
    let headers = header_pairs(&[("CF-Connecting-IP", "198.51.100.7")]);

    let cf_names: Vec<String> = ["cf-connecting-ip", "x-forwarded-for"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        client_ip_with_names_inner(proxy, &headers, true, &[], &cf_names),
        client,
        "平台头表包含 CF-Connecting-IP 时应取到真实 IP"
    );

    // 历史默认头表不含该头，取不到就退回 peer，证明头名表确实生效。
    let default_names = crate::host::settings::default_client_ip_headers();
    assert_eq!(
        client_ip_with_names_inner(proxy, &headers, true, &[], &default_names),
        proxy,
        "默认头表读不到 CF-Connecting-IP，应回退到对端地址"
    );

    // 优先级：CF 头在 XFF 之前；两个头都在时取 CF 的值。
    let both = header_pairs(&[
        ("CF-Connecting-IP", "198.51.100.7"),
        ("X-Forwarded-For", "198.51.100.9"),
    ]);
    assert_eq!(
        client_ip_with_names_inner(proxy, &both, true, &[], &cf_names),
        client,
        "CF 头优先级应高于 XFF"
    );
}

#[test]
fn proxy_protocol_is_per_server_instance() {
    let routes = Arc::new(RouteRegistry::default());
    let nginx_srv = create("127.0.0.1:18091", routes.clone());
    let cf_srv = create("127.0.0.1:18092", routes.clone());
    let plain_srv = create("127.0.0.1:18093", routes);

    nginx_srv.set_proxy_protocol("nginx");
    cf_srv.set_proxy_protocol("cloudflare");

    // 各实例读到各自的头表，互不影响。
    assert!(nginx_srv.effective_client_ip_policy().0);
    assert_eq!(
        nginx_srv.effective_client_ip_policy().1,
        vec!["x-forwarded-for", "x-real-ip"]
    );
    assert_eq!(
        cf_srv.effective_client_ip_policy().1,
        vec!["cf-connecting-ip", "x-forwarded-for"]
    );
    // 未设置的实例走全局回退（默认 TRUST_PROXY=false，不采信）。
    let (trust, names) = plain_srv.effective_client_ip_policy();
    assert!(!trust, "未设代理协议的实例应沿用全局默认（不采信）");
    assert_eq!(names, crate::host::settings::default_client_ip_headers());

    // getter 返回设置原文；清空后回退。
    assert_eq!(nginx_srv.proxy_protocol(), "nginx");
    nginx_srv.set_proxy_protocol("");
    assert_eq!(nginx_srv.proxy_protocol(), "");
    assert!(!nginx_srv.effective_client_ip_policy().0);

    // 直连：设了但完全不采信。
    cf_srv.set_proxy_protocol("直连");
    assert!(!cf_srv.effective_client_ip_policy().0);
    assert_eq!(cf_srv.proxy_protocol(), "直连");

    nginx_srv.close();
    cf_srv.close();
    plain_srv.close();
}

#[test]
fn client_ip_ignores_forwarded_headers_without_trust() {
    let peer = ip_addr("203.0.113.10");
    let headers = header_pairs(&[
        ("X-Forwarded-For", "198.51.100.7"),
        ("X-Real-IP", "198.51.100.8"),
    ]);
    assert_eq!(
        client_ip_with(peer, &headers, false, &["127.0.0.0/8"]),
        peer,
        "未开启 TRUST_PROXY 时不得读取转发头"
    );
    assert_eq!(
        client_ip_with(ip_addr("127.0.0.1"), &headers, false, &[]),
        ip_addr("127.0.0.1"),
        "默认配置下回环代理也不采信"
    );
}

#[test]
fn client_ip_reads_xff_from_trusted_loopback_proxy() {
    let headers = header_pairs(&[("x-forwarded-for", "198.51.100.7")]);
    let client = ip_addr("198.51.100.7");
    assert_eq!(
        client_ip_with(ip_addr("127.0.0.1"), &headers, true, &[]),
        client
    );
    assert_eq!(
        client_ip_with(ip_addr("127.0.0.2"), &headers, true, &[]),
        client
    );
    assert_eq!(client_ip_with(ip_addr("::1"), &headers, true, &[]), client);
    assert_eq!(
        client_ip_with(ip_addr("::ffff:127.0.0.1"), &headers, true, &[]),
        client,
        "IPv4-mapped 对端也应视为受信回环代理"
    );
}

#[test]
fn client_ip_chain_skips_trusted_proxies_from_the_right() {
    let trusted = ["127.0.0.0/8", "10.0.0.0/8"];
    let proxy = ip_addr("127.0.0.1");
    let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9, 10.1.2.3, 127.0.0.1")]);
    assert_eq!(
        client_ip_with(proxy, &headers, true, &trusted),
        ip_addr("203.0.113.9"),
        "应从右往左跳过受信代理，取第一个非受信地址"
    );
    let only_proxies = header_pairs(&[("x-forwarded-for", "10.1.2.3, 127.0.0.1")]);
    assert_eq!(
        client_ip_with(proxy, &only_proxies, true, &trusted),
        proxy,
        "整条链都是受信代理时回退到对端地址"
    );
}

#[test]
fn client_ip_rejects_forged_address_from_untrusted_peer() {
    let peer = ip_addr("198.51.100.5");
    let headers = header_pairs(&[("x-forwarded-for", "10.0.0.1")]);
    assert_eq!(
        client_ip_with(peer, &headers, true, &["127.0.0.0/8"]),
        peer,
        "非受信来源伪造私网地址不得生效"
    );
    assert_eq!(
        client_ip_with(peer, &headers, true, &["::ffff:10.0.0.0/104"]),
        peer,
        "IPv4-mapped 网段也不能扩大受信范围"
    );
}

#[test]
fn client_ip_ignores_malformed_forwarded_entries() {
    let proxy = ip_addr("127.0.0.1");
    for bad in [
        "",
        " ",
        "not-an-ip",
        "300.1.1.1",
        "1.2.3.4:8080",
        "[::1]",
        "1.2.3.4/8",
    ] {
        let headers = header_pairs(&[("x-forwarded-for", bad)]);
        assert_eq!(
            client_ip_with(proxy, &headers, true, &[]),
            proxy,
            "畸形转发地址 {bad:?} 应回退到 peer"
        );
    }
    let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9, bad, 127.0.0.1")]);
    assert_eq!(
        client_ip_with(proxy, &headers, true, &[]),
        ip_addr("203.0.113.9"),
        "链中畸形项应被跳过，不打断更左侧的有效地址"
    );
}

#[test]
fn client_ip_uses_x_real_ip_only_when_xff_has_no_client() {
    let proxy = ip_addr("127.0.0.1");
    let real = header_pairs(&[("x-real-ip", "198.51.100.8")]);
    assert_eq!(
        client_ip_with(proxy, &real, true, &[]),
        ip_addr("198.51.100.8")
    );
    let both = header_pairs(&[
        ("x-forwarded-for", "10.1.2.3, 127.0.0.1"),
        ("x-real-ip", "198.51.100.8"),
    ]);
    assert_eq!(
        client_ip_with(proxy, &both, true, &["127.0.0.0/8", "10.0.0.0/8"]),
        ip_addr("198.51.100.8"),
        "XFF 只剩受信代理时才回退到 X-Real-IP"
    );
    let proxy_only = header_pairs(&[("x-real-ip", "127.0.0.1")]);
    assert_eq!(
        client_ip_with(proxy, &proxy_only, true, &[]),
        proxy,
        "X-Real-IP 本身是受信代理地址时不采信"
    );
}

#[test]
fn client_ip_trusted_proxies_support_cidr() {
    let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9")]);
    let client = ip_addr("203.0.113.9");
    assert_eq!(
        client_ip_with(ip_addr("10.5.6.7"), &headers, true, &["10.0.0.0/8"]),
        client
    );
    assert_eq!(
        client_ip_with(ip_addr("11.5.6.7"), &headers, true, &["10.0.0.0/8"]),
        ip_addr("11.5.6.7"),
        "网段外的来源不受信"
    );
    let trusted6 = ["2001:db8::/32"];
    assert_eq!(
        client_ip_with(ip_addr("2001:db8:1::5"), &headers, true, &trusted6),
        client
    );
    assert_eq!(
        client_ip_with(ip_addr("2001:db9::5"), &headers, true, &trusted6),
        ip_addr("2001:db9::5")
    );
    assert_eq!(
        client_ip_with(ip_addr("10.5.6.7"), &headers, true, &["10.5.6.7"]),
        client,
        "精确地址也应可配"
    );
    assert_eq!(
        client_ip_with(ip_addr("10.5.6.7"), &headers, true, &["10.1.2.3/8"]),
        client,
        "主机位非 0 的网段按网络地址归一"
    );
    assert_eq!(
        client_ip_with(
            ip_addr("::ffff:10.5.6.7"),
            &headers,
            true,
            &["::ffff:10.0.0.0/104"]
        ),
        client,
        "IPv4-mapped 网段应归一为 IPv4 前缀"
    );
}

#[test]
fn client_ip_rejects_malformed_trusted_proxy_entries() {
    let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9")]);
    let peer = ip_addr("10.5.6.7");
    for bad in [
        "10.0.0.0/33",
        "10.0.0.0/",
        "10.0.0.0/abc",
        "10.0.0.0/8/9",
        "10.0.0.0/ 8",
        "not-an-ip/8",
        "",
    ] {
        assert_eq!(
            client_ip_with(peer, &headers, true, &[bad]),
            peer,
            "畸形可信代理配置 {bad:?} 不应受信"
        );
    }
}

#[test]
fn client_ip_normalizes_ipv4_mapped_addresses() {
    let headers = header_pairs(&[("x-forwarded-for", "::ffff:198.51.100.7")]);
    assert_eq!(
        client_ip_with(ip_addr("::ffff:127.0.0.1"), &headers, true, &[]),
        ip_addr("198.51.100.7")
    );
    let trusted = header_pairs(&[("x-forwarded-for", "127.0.0.1")]);
    assert_eq!(
        client_ip_with(ip_addr("::ffff:127.0.0.1"), &trusted, true, &[]),
        ip_addr("127.0.0.1"),
        "归一后与普通回环共享信任判断"
    );
}

#[test]
fn client_ip_bounds_forwarded_headers() {
    let proxy = ip_addr("127.0.0.1");
    let long = format!("{}, 203.0.113.77", "1".repeat(MAX_FORWARDED_ENTRY_LEN + 16));
    let headers = header_pairs(&[("x-forwarded-for", &long)]);
    assert_eq!(
        client_ip_with(proxy, &headers, true, &[]),
        ip_addr("203.0.113.77"),
        "超长单项应被忽略而不是解析失败"
    );

    let mut chain = vec!["203.0.113.77".to_string()];
    chain.extend((0..MAX_FORWARDED_HOPS + 8).map(|_| "10.0.0.1".to_string()));
    let headers = header_pairs(&[("x-forwarded-for", &chain.join(", "))]);
    let trusted = ["127.0.0.0/8", "10.0.0.0/8"];
    assert_eq!(
        client_ip_with(proxy, &headers, true, &trusted),
        proxy,
        "超过 32 项时只解析最右侧 32 项"
    );
}

#[test]
fn per_ip_slots_rebind_to_forwarded_client_ip() {
    let proxy = ip_addr("127.0.0.1");
    // 用独立的测试网段，避免与并行测试的同一真实 IP 名额冲突。
    let client_a = ip_addr("198.18.0.1");
    let client_b = ip_addr("198.18.0.2");

    let mut first = reserve_conn(Some(proxy), 0).expect("全局名额应可用");
    assert!(first.rebind(client_a, 1), "应改绑到真实客户端 A");
    assert!(
        reserve_conn(Some(client_a), 1).is_none(),
        "同一真实 IP 的第二个连接应受限"
    );

    let mut second = reserve_conn(Some(proxy), 0).expect("全局名额应可用");
    assert!(second.rebind(client_b, 1), "不同真实 IP 应可改绑");
    assert!(
        reserve_conn(Some(client_b), 1).is_none(),
        "客户端 B 也应受限"
    );

    drop(first);
    let mut third = reserve_conn(Some(proxy), 0).expect("全局名额应可用");
    assert!(third.rebind(client_a, 1), "客户端 A 释放后应可再次连接");
    drop(third);
    drop(second);

    let probe = reserve_conn(Some(proxy), 1).expect("代理地址本身不应残留名额");
    drop(probe);
}

#[test]
fn metrics_loopback_check_uses_forwarded_client_ip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = create(&addr.to_string(), Arc::new(RouteRegistry::default()));
    server.set_proxy_trust(true, &["127.0.0.0/8"]);
    let listener = Arc::new(listener);

    let public = "GET /metrics HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 203.0.113.9\r\nConnection: close\r\n\r\n";
    let out = serve_one(addr, &listener, &server, public);
    assert!(
        out.starts_with("HTTP/1.1 403"),
        "公网客户端经代理访问 /metrics 应 403：{out}"
    );

    let loopback = "GET /metrics HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 127.0.0.7\r\nConnection: close\r\n\r\n";
    let out = serve_one(addr, &listener, &server, loopback);
    assert!(
        out.starts_with("HTTP/1.1 200"),
        "回环客户端经代理访问 /metrics 应 200：{out}"
    );
    assert!(out.contains("nebula_http_requests_total"));

    // 关闭代理信任后，同一颗伪造头必须被忽略：此时携带转发头本身视为可疑来源，
    // 不能因为对端地址是回环就放行 /metrics。
    server.set_proxy_trust(false, &[]);
    let out = serve_one(addr, &listener, &server, public);
    assert!(
        out.starts_with("HTTP/1.1 403"),
        "未开启 TRUST_PROXY 时不得凭伪造 XFF 访问 /metrics：{out}"
    );
}

#[test]
fn per_ip_limit_counts_forwarded_client_ip_on_real_listener() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "GET",
        "/hold",
        Arc::new(|_req: &HttpRequest| {
            thread::sleep(Duration::from_millis(1500));
            HttpResponse::text("ok")
        }),
    );
    let server = create(&addr.to_string(), routes);
    server.set_max_conns_per_ip(1).unwrap();
    server.set_proxy_trust(true, &["127.0.0.0/8"]);
    let listener = Arc::new(listener);
    let request = |xff: &str| {
        format!(
            "GET /hold HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: {xff}\r\nConnection: close\r\n\r\n"
        )
    };

    let mut first = TcpStream::connect(addr).unwrap();
    first.write_all(request("203.0.113.1").as_bytes()).unwrap();
    let h1 = spawn_accepted(&listener, &server, 0);
    thread::sleep(Duration::from_millis(300));

    // 同一真实客户端 IP 的第二个连接：应先占满名额而被直接关闭。
    let mut second = TcpStream::connect(addr).unwrap();
    second.write_all(request("203.0.113.1").as_bytes()).unwrap();
    let h2 = spawn_accepted(&listener, &server, 0);
    second
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = [0u8; 1];
    let n = second
        .read(&mut buf)
        .expect("超限连接应被直接关闭，而不是超时");
    assert_eq!(n, 0, "同一真实客户端 IP 不应收到响应");
    h2.join().unwrap();

    // 不同真实客户端 IP 不受同一条上限影响（若仍按代理地址计数则会被拒绝）。
    let mut third = TcpStream::connect(addr).unwrap();
    third.write_all(request("203.0.113.2").as_bytes()).unwrap();
    let h3 = spawn_accepted(&listener, &server, 0);
    third
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let mut out = String::new();
    third.read_to_string(&mut out).unwrap();
    assert!(
        out.starts_with("HTTP/1.1 200"),
        "不同真实客户端 IP 不应受同一上限限制：{out}"
    );

    first
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let mut first_out = String::new();
    first.read_to_string(&mut first_out).unwrap();
    assert!(
        first_out.starts_with("HTTP/1.1 200"),
        "第一个连接应正常响应：{first_out}"
    );
    h1.join().unwrap();
    h3.join().unwrap();
}
