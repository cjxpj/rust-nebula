use std::collections::HashMap;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

mod common;

use nebula::net::http::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use nebula::net::http;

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

fn send(addr: &str, raw: &str) -> (u16, HashMap<String, String>, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let buf = common::read_http_response(&mut s, raw);
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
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
    (status, headers, body.to_string())
}

#[test]
fn routes_support_params_wildcards_405_and_options() {
    let _g = serial();
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = http::create(&addr, Arc::new(RouteRegistry::default()));
    let routes = srv.routes();
    routes.register(
        "GET",
        "/users/:id",
        Arc::new(|req: &HttpRequest| {
            let id = req.params.get("id").cloned().unwrap_or_default();
            HttpResponse::text(format!("id={id}"))
        }),
    );
    routes.register(
        "GET",
        "/files/*",
        Arc::new(|req: &HttpRequest| {
            let rest = req.params.get("*").cloned().unwrap_or_default();
            HttpResponse::text(format!("rest={rest}"))
        }),
    );
    routes.register(
        "GET",
        "/only",
        Arc::new(|_req: &HttpRequest| HttpResponse::text("only")),
    );
    srv.start().unwrap();
    wait_ready(&addr);

    let (status, _, body) = send(&addr, "GET /users/42 HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(body, "id=42");

    let (status, _, body) = send(&addr, "GET /files/a/b.txt HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(body, "rest=a/b.txt");

    let (status, headers, _) = send(
        &addr,
        "POST /only HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
    );
    assert_eq!(status, 405);
    assert_eq!(
        headers.get("allow").map(String::as_str),
        Some("GET, HEAD, OPTIONS")
    );

    let (status, headers, body) = send(&addr, "OPTIONS /only HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 204);
    assert!(body.is_empty());
    assert_eq!(
        headers.get("allow").map(String::as_str),
        Some("GET, HEAD, OPTIONS")
    );

    let (status, headers, body) = send(&addr, "HEAD /users/42 HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert!(body.is_empty(), "HEAD 不应返回正文：{body}");
    assert_eq!(headers.get("content-length").map(String::as_str), Some("5"));

    srv.close();
}
