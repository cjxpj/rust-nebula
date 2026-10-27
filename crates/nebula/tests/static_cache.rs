use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use nebula::http_types::RouteRegistry;
use nebula::httpd;
use nebula::layout;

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
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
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

#[test]
fn static_files_support_etag_range_and_conditional_requests() {
    let _g = serial();
    let dir = std::env::temp_dir().join(format!("nebula_static_{}", std::process::id()));
    let public = dir.join("public");
    std::fs::create_dir_all(&public).unwrap();
    std::fs::write(public.join("data.txt"), b"hello-world").unwrap();
    layout::set_app_dir_force(&dir.to_string_lossy());

    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
    srv.start().unwrap();
    wait_ready(&addr);

    let (status, headers, body) = send(&addr, "GET /data.txt HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(body, b"hello-world");
    assert_eq!(
        headers.get("accept-ranges").map(String::as_str),
        Some("bytes")
    );
    let etag = headers.get("etag").cloned().expect("应返回 ETag");
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    assert!(headers.contains_key("last-modified"));
    assert!(headers.contains_key("cache-control"));

    let req = format!("GET /data.txt HTTP/1.1\r\nHost: x\r\nIf-None-Match: {etag}\r\n\r\n");
    let (status, _, body) = send(&addr, &req);
    assert_eq!(status, 304);
    assert!(body.is_empty());

    let (status, headers, body) = send(
        &addr,
        "GET /data.txt HTTP/1.1\r\nHost: x\r\nRange: bytes=1-3\r\n\r\n",
    );
    assert_eq!(status, 206);
    assert_eq!(body, b"ell");
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some("bytes 1-3/11")
    );

    let (status, headers, body) = send(
        &addr,
        "GET /data.txt HTTP/1.1\r\nHost: x\r\nRange: bytes=99-\r\n\r\n",
    );
    assert_eq!(status, 416);
    assert!(body.is_empty());
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some("bytes */11")
    );

    let (status, _, body) = send(&addr, "GET /missing.txt HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 404);
    assert_eq!(body, b"not found");

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}
