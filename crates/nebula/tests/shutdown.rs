use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nebula::http_types::{HttpRequest, HttpResponse, RouteRegistry};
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
fn graceful_shutdown_drains_inflight_request() {
    nebula::init();
    httpd::set_ready(true);

    // 无运行中服务器时，内置函数立即完成，并把 /readyz 摘流。
    let d = NebulaDic::from_text("stop.n", "[f]main\n$优雅停机 0$\n");
    assert_eq!(dic_run(&d, "main"), "true");
    assert!(!httpd::is_ready());
    httpd::set_ready(true);

    let addr = format!("127.0.0.1:{}", free_port());
    let (started_tx, started_rx) = mpsc::channel();
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "GET",
        "/slow",
        Arc::new(move |_req: &HttpRequest| {
            let _ = started_tx.send(());
            std::thread::sleep(Duration::from_millis(250));
            HttpResponse::text("done")
        }),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let client_addr = addr.clone();
    let client = std::thread::spawn(move || {
        send(
            &client_addr,
            "GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
    });
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("慢请求未进入处理器");

    let started = Instant::now();
    let drained = httpd::shutdown_and_drain(Duration::from_secs(3));
    let elapsed = started.elapsed();
    assert!(drained, "在飞请求应在超时前完成");
    assert!(
        elapsed >= Duration::from_millis(150),
        "drain 不应提前返回：{elapsed:?}"
    );
    assert!(!httpd::is_ready(), "drain 期间 /readyz 必须先失败");

    let (status, _, body) = client.join().unwrap();
    assert_eq!(status, 200);
    assert_eq!(body, b"done");
    srv.close();
    httpd::set_ready(true);
}
