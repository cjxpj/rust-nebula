use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula::http_types::RouteRegistry;
use nebula::{dic_run, httpd, NebulaDic};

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

fn set_ready(src: &str) {
    nebula::init();
    let d = NebulaDic::from_text("ready.n", src);
    dic_run(&d, "main");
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
fn health_ready_and_metrics_endpoints() {
    httpd::set_ready(true);
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
    srv.start().unwrap();
    wait_ready(&addr);

    let (status, _, body) = send(&addr, "GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(body, b"ok\n");

    let (status, _, body) = send(&addr, "GET /readyz HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(body, b"ready\n");

    set_ready("[f]main\n$设置就绪 false$\n");
    let (status, _, body) = send(&addr, "GET /readyz HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 503);
    assert_eq!(body, b"not ready\n");
    set_ready("[f]main\n$设置就绪 true$\n");

    let (status, headers, _) = send(
        &addr,
        "POST /healthz HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
    );
    assert_eq!(status, 405);
    assert_eq!(headers.get("allow").map(String::as_str), Some("GET, HEAD"));

    let (status, headers, body) = send(&addr, "GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(
        headers.get("content-type").map(String::as_str),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("nebula_http_requests_total"));
    assert!(text.contains("nebula_http_responses_total{class=\"2xx\"}"));
    assert!(text.contains("nebula_http_active_connections"));
    assert!(text.contains("nebula_uptime_seconds"));
    assert!(text.contains("nebula_ready 1"));
    assert!(text.contains("nebula_build_info{version="));

    httpd::set_ready(false);
    let (status, _, body) = send(&addr, "GET /readyz HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 503);
    assert_eq!(body, b"not ready\n");
    httpd::set_ready(true);

    srv.close();
}
