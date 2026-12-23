//! 预压缩静态资源（br/gzip）与条件请求、Range 的集成测试。

use std::collections::HashMap;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

mod common;

use nebula::net::http::http_types::RouteRegistry;
use nebula::net::http as httpd;
use nebula::base::paths as layout;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn wait_ready(addr: &str) {
    for _ in 0..100 {
        if TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("服务器未就绪：{addr}");
}

fn send(addr: &str, raw: &str) -> (u16, HashMap<String, String>, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let buf = common::read_http_response(&mut s, raw);
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, i + 4))
        .unwrap_or((buf.len(), buf.len()));
    let head = String::from_utf8_lossy(&buf[..split.0]).to_string();
    let body = buf[split.1..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    (status, headers, body)
}

fn header<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    headers.get(name).map(String::as_str)
}

const IDENTITY_BODY: &[u8] = b"console.log('identity');";
const BR_BODY: &[u8] = b"BR\x00\x01\x02-compressed";
const GZ_BODY: &[u8] = b"GZ\x00\x01\x02-compressed";

fn fixture(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_static_encoding_{tag}_{}",
        std::process::id()
    ));
    let public = dir.join("public");
    std::fs::create_dir_all(&public).unwrap();
    std::fs::write(public.join("app.js"), IDENTITY_BODY).unwrap();
    std::fs::write(public.join("app.js.br"), BR_BODY).unwrap();
    std::fs::write(public.join("app.js.gz"), GZ_BODY).unwrap();
    std::fs::write(public.join("plain.txt"), b"plain").unwrap();
    std::fs::write(public.join("only.txt"), b"only-plain").unwrap();
    std::fs::write(public.join("only.txt.gz"), b"only-gzip").unwrap();
    std::fs::write(public.join("stray.txt.br"), b"stray-br").unwrap();
    layout::set_app_dir_force(&dir.to_string_lossy());
    dir
}

#[test]
fn negotiation_prefers_br_then_gzip_and_falls_back_to_identity() {
    let _g = serial();
    let dir = fixture("negotiate");
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
    srv.start().unwrap();
    wait_ready(&addr);

    // 两者都可接受且文件都在：固定选 br，避免同一资源出现两套协商结果。
    let (status, headers, body) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip, br\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, BR_BODY);
    assert_eq!(header(&headers, "content-encoding"), Some("br"));
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));
    // Content-Type 取原文件类型，不能变成 application/gzip。
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        header(&headers, "content-length").and_then(|v| v.parse::<usize>().ok()),
        Some(BR_BODY.len())
    );
    let br_etag = headers.get("etag").cloned().expect("br 响应应带 ETag");
    assert!(br_etag.contains("-br"), "ETag 应区分表示：{br_etag}");

    // 只接受 gzip：回退到 .gz，仍沿用原文件 Content-Type。
    let (status, headers, body) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, GZ_BODY);
    assert_eq!(header(&headers, "content-encoding"), Some("gzip"));
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/javascript; charset=utf-8")
    );
    let gz_etag = headers.get("etag").cloned().expect("gzip 响应应带 ETag");
    assert!(gz_etag.contains("-gzip"));
    assert_ne!(br_etag, gz_etag, "不同表示不能共用 ETag");

    // q=0 表示明确不接受，全部为 0 时按 identity 发送。
    let (status, headers, body) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip;q=0, br;q=0\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, IDENTITY_BODY);
    assert_eq!(header(&headers, "content-encoding"), None);
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));
    let identity_etag = headers.get("etag").cloned().expect("identity 应带 ETag");
    assert_ne!(identity_etag, br_etag);

    // 单个编码 q=0 时另一个编码仍可命中。
    let (status, headers, body) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip;q=0, br\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, BR_BODY);
    assert_eq!(header(&headers, "content-encoding"), Some("br"));

    // 通配符等价于接受所有编码。
    let (status, headers, body) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: *\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, BR_BODY);
    assert_eq!(header(&headers, "content-encoding"), Some("br"));

    // 没有 Accept-Encoding：不选择客户端未协商的压缩表示。
    let (status, headers, body) = send(&addr, "GET /app.js HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(body, IDENTITY_BODY);
    assert_eq!(header(&headers, "content-encoding"), None);
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));

    // 不认识的编码：identity。
    let (status, headers, body) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: zstd\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, IDENTITY_BODY);
    assert_eq!(header(&headers, "content-encoding"), None);

    // 没有预压缩文件：identity，但仍带 Vary。
    let (status, headers, body) = send(
        &addr,
        "GET /plain.txt HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br, gzip\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, b"plain");
    assert_eq!(header(&headers, "content-encoding"), None);
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));

    // 只有 .gz，而客户端只接受 br：不能擅自发送 gzip。
    let (status, headers, body) = send(
        &addr,
        "GET /only.txt HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, b"only-plain");
    assert_eq!(header(&headers, "content-encoding"), None);

    // 只有 .gz 且客户端接受 gzip：命中。
    let (status, headers, body) = send(
        &addr,
        "GET /only.txt HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert_eq!(body, b"only-gzip");
    assert_eq!(header(&headers, "content-encoding"), Some("gzip"));

    // 孤立的 .br 不算资源：原文件缺失应 404。
    let (status, _, body) = send(
        &addr,
        "GET /stray.txt HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\n\r\n",
    );
    assert_eq!(status, 404);
    assert_eq!(body, b"not found");

    // HEAD 与 GET 头一致、无响应体。
    let (status, headers, body) = send(
        &addr,
        "HEAD /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\n\r\n",
    );
    assert_eq!(status, 200);
    assert!(body.is_empty());
    assert_eq!(header(&headers, "content-encoding"), Some("br"));
    assert_eq!(
        header(&headers, "content-length").and_then(|v| v.parse::<usize>().ok()),
        Some(BR_BODY.len())
    );
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/javascript; charset=utf-8")
    );

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn encoded_representation_keeps_conditional_and_range_semantics() {
    let _g = serial();
    let dir = fixture("conditional");
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
    srv.start().unwrap();
    wait_ready(&addr);

    let (_, headers, _) = send(
        &addr,
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\n\r\n",
    );
    let br_etag = headers.get("etag").cloned().unwrap();
    let br_modified = headers.get("last-modified").cloned().unwrap();

    // 同一表示的 If-None-Match：304，且保留 Vary 与表示头。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nIf-None-Match: {br_etag}\r\n\r\n"
    );
    let (status, headers, body) = send(&addr, &req);
    assert_eq!(status, 304);
    assert!(body.is_empty());
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));
    assert_eq!(header(&headers, "content-encoding"), Some("br"));
    assert_eq!(header(&headers, "etag"), Some(br_etag.as_str()));

    // 未协商压缩的客户端拿 br ETag 来验证：表示不同，必须返回 identity 200。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nIf-None-Match: {br_etag}\r\n\r\n"
    );
    let (status, headers, body) = send(&addr, &req);
    assert_eq!(status, 200);
    assert_eq!(body, IDENTITY_BODY);
    assert_eq!(header(&headers, "content-encoding"), None);

    // Range 针对实际发送的 br 字节，Content-Range 的总长也是 br 长度。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=0-4\r\n\r\n"
    );
    let (status, headers, body) = send(&addr, &req);
    assert_eq!(status, 206);
    assert_eq!(body, &BR_BODY[..5]);
    assert_eq!(header(&headers, "content-encoding"), Some("br"));
    assert_eq!(
        header(&headers, "content-range"),
        Some(format!("bytes 0-4/{}", BR_BODY.len()).as_str())
    );

    // If-Range 命中 br ETag 时才允许 206。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=1-3\r\nIf-Range: {br_etag}\r\n\r\n"
    );
    let (status, _, body) = send(&addr, &req);
    assert_eq!(status, 206);
    assert_eq!(body, &BR_BODY[1..=3]);

    // If-Range 也可以用 Last-Modified。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=1-3\r\nIf-Range: {br_modified}\r\n\r\n"
    );
    let (status, _, body) = send(&addr, &req);
    assert_eq!(status, 206);
    assert_eq!(body, &BR_BODY[1..=3]);

    // If-Range 不匹配（identity 的 ETag）：忽略 Range，返回完整 br。
    let (_, headers, _) = send(&addr, "GET /app.js HTTP/1.1\r\nHost: x\r\n\r\n");
    let identity_etag = headers.get("etag").cloned().unwrap();
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=1-3\r\nIf-Range: {identity_etag}\r\n\r\n"
    );
    let (status, headers, body) = send(&addr, &req);
    assert_eq!(status, 200);
    assert_eq!(body, BR_BODY);
    assert_eq!(header(&headers, "content-encoding"), Some("br"));

    // 不可满足的 Range：416 用 br 长度，且没有响应体可编码。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=999-\r\n\r\n"
    );
    let (status, headers, body) = send(&addr, &req);
    assert_eq!(status, 416);
    assert!(body.is_empty());
    assert_eq!(
        header(&headers, "content-range"),
        Some(format!("bytes */{}", BR_BODY.len()).as_str())
    );
    assert_eq!(header(&headers, "content-encoding"), None);
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}
