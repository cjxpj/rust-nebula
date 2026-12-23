use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

mod common;

use nebula::net::http::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use nebula::net::http as httpd;
use nebula::runtime::core::value::{set_global_var, Value};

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

fn get_body(addr: &str, path: &str, extra_headers: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let raw = format!("GET {path} HTTP/1.1\r\nHost: x\r\n{extra_headers}Connection: close\r\n\r\n");
    s.write_all(raw.as_bytes()).unwrap();
    let buf = common::read_http_response(&mut s, &raw);
    let start = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[start..]).to_string()
}

/// 全局变量「代理协议」作为服务器的默认代理协议：未单独设置的服务器默认采用它取真实客户端 IP。
#[test]
fn global_proxy_protocol_is_server_default() {
    nebula::init();
    set_global_var("代理协议", Value::Str("nginx".to_string()));

    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "GET",
        "/ip",
        Arc::new(|req: &HttpRequest| HttpResponse::text(req.remote_addr.clone())),
    );
    let srv = httpd::create(&addr, routes);
    assert_eq!(
        srv.proxy_protocol(),
        "nginx",
        "未单独设置代理协议的服务器应默认采用全局变量「代理协议」"
    );

    srv.start().unwrap();
    wait_ready(&addr);

    let body = get_body(
        &addr,
        "/ip",
        "X-Forwarded-For: 198.51.100.7\r\nX-Real-IP: 198.51.100.8\r\n",
    );
    assert_eq!(
        body, "198.51.100.7",
        "全局代理协议应让服务器默认按 nginx 取真实客户端 IP"
    );

    // 单个服务器显式设置覆盖全局默认。
    srv.set_proxy_protocol("cloudflare");
    assert_eq!(srv.proxy_protocol(), "cloudflare");
    let body = get_body(
        &addr,
        "/ip",
        "X-Forwarded-For: 198.51.100.7\r\nCF-Connecting-IP: 198.51.100.9\r\n",
    );
    assert_eq!(body, "198.51.100.9", "实例设置应覆盖全局默认");

    // 清空实例设置后回退全局默认。
    srv.set_proxy_protocol("");
    assert_eq!(srv.proxy_protocol(), "nginx");
    let body = get_body(
        &addr,
        "/ip",
        "X-Forwarded-For: 198.51.100.7\r\nCF-Connecting-IP: 198.51.100.9\r\n",
    );
    assert_eq!(body, "198.51.100.7", "清空后应回退全局默认");

    srv.close();
    set_global_var("代理协议", Value::Str(String::new()));
    assert_eq!(srv.proxy_protocol(), "", "全局也未设置时应返回空串");
}
