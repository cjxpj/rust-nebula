use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula::host::logger::{self, Level};
use nebula::net::http as httpd;
use nebula::net::http::http_types::{HttpRequest, WsHandler};
use nebula::runtime::core::value::{set_global_var, Value};

fn set_var(name: &str, value: &str) {
    set_global_var(name, Value::Str(value.to_string()));
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

/// 构造一个带 permessage-deflate 提议的 WebSocket 握手请求并返回响应头。
fn ws_handshake_head(port: u16, path: &str, offer_deflate: bool) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
    );
    if offer_deflate {
        req.push_str("Sec-WebSocket-Extensions: permessage-deflate\r\n");
    }
    req.push_str("\r\n");
    sock.write_all(req.as_bytes()).unwrap();
    sock.flush().unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return String::from_utf8_lossy(&buf[..pos]).to_string();
        }
        let n = sock.read(&mut tmp).unwrap();
        if n == 0 {
            return String::from_utf8_lossy(&buf).to_string();
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

/// 全局变量写入后，服务器上限 / 请求体 / WS 压缩 / 日志级别 / 线程池配置都要立即生效。
#[test]
fn global_variables_take_effect_immediately() {
    nebula::init();

    // 服务器协议上限：未覆盖项跟随全局变量，显式覆盖项保持优先。
    set_var("HTTP_KEEPALIVE_MAX_REQUESTS", "7");
    set_var("HTTP_HEADER_TIMEOUT_MS", "1234");
    let srv = httpd::create(&format!("127.0.0.1:{}", free_port()), httpd::routes());
    assert_eq!(srv.limit("长连接请求数").as_deref(), Some("7"));
    assert_eq!(srv.limit("头部超时").as_deref(), Some("1234"));
    set_var("HTTP_KEEPALIVE_MAX_REQUESTS", "11");
    assert_eq!(
        srv.limit("长连接请求数").as_deref(),
        Some("11"),
        "全局变量修改后已创建服务器的上限应立即生效"
    );
    srv.set_limit("长连接请求数", "9").unwrap();
    set_var("HTTP_KEEPALIVE_MAX_REQUESTS", "13");
    assert_eq!(
        srv.limit("长连接请求数").as_deref(),
        Some("9"),
        "显式设置上限应优先于全局变量"
    );

    // 请求体上限：未覆盖时跟随全局变量，set_max_body 后固定为实例覆盖值。
    set_var("HTTP_MAX_BODY_BYTES", "4096");
    assert_eq!(srv.max_body(), 4096);
    set_var("HTTP_MAX_BODY_BYTES", "8192");
    assert_eq!(srv.max_body(), 8192);
    srv.set_max_body(100).unwrap();
    set_var("HTTP_MAX_BODY_BYTES", "16384");
    assert_eq!(srv.max_body(), 100);

    // WS 压缩开关：先按默认关闭注册路由，再打开全局开关，新握手应立刻协商压缩。
    let port = free_port();
    let routes = Arc::new(httpd::http_types::RouteRegistry::default());
    let handler: WsHandler = Arc::new(|_conn: nebula::net::ws::WsConn, _req: &HttpRequest| {});
    routes.register_ws("/ws-live", handler);
    let ws_srv = httpd::create(&format!("127.0.0.1:{port}"), routes);
    ws_srv.start().unwrap();
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    set_var("WS_DEFLATE", "开启");
    let on = ws_handshake_head(port, "/ws-live", true).to_ascii_lowercase();
    assert!(
        on.contains("sec-websocket-extensions"),
        "打开 WS_DEFLATE 后已注册路由的新握手应协商压缩：{on}"
    );
    set_var("WS_DEFLATE", "");
    let off = ws_handshake_head(port, "/ws-live", true).to_ascii_lowercase();
    assert!(
        !off.contains("sec-websocket-extensions"),
        "关闭 WS_DEFLATE 后新握手不得协商压缩：{off}"
    );
    ws_srv.close();

    // 日志级别实时更新。
    set_var("LOG_LEVEL", "debug");
    assert_eq!(logger::current_level(), Level::Debug);
    set_var("LOG_LEVEL", "error");
    assert_eq!(logger::current_level(), Level::Error);

    // 全局线程池容量实时调整。
    set_var("POOL_QUEUE_CAPACITY", "3");
    assert_eq!(nebula::runtime::state::pool::stats().queue_capacity, 3);
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    set_var("POOL_MAX_WORKERS", "1");
    assert_eq!(nebula::runtime::state::pool::stats().workers, 1.min(cpus).max(1));

    // 清理全局变量，恢复默认配置。
    for name in [
        "HTTP_KEEPALIVE_MAX_REQUESTS",
        "HTTP_HEADER_TIMEOUT_MS",
        "HTTP_MAX_BODY_BYTES",
        "WS_DEFLATE",
        "LOG_LEVEL",
        "POOL_QUEUE_CAPACITY",
        "POOL_MAX_WORKERS",
    ] {
        set_var(name, "");
    }
}
