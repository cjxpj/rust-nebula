use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula::net::http::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use nebula::{dic_run, NebulaDic};
use nebula::net::http as httpd;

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

fn send_raw(addr: &str, raw: &[u8], close_write: bool) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw).unwrap();
    if close_write {
        let _ = s.shutdown(Shutdown::Write);
    }
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, i + 4))
        .unwrap_or((buf.len(), buf.len()));
    let head = String::from_utf8_lossy(&buf[..split.0]).to_string();
    let status = head
        .split("\r\n")
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, buf[split.1..].to_vec())
}

#[test]
fn server_body_limit_enforces_framing() {
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/echo",
        Arc::new(|req: &HttpRequest| HttpResponse::text(req.body.len().to_string())),
    );
    let srv = httpd::create(&addr, routes);
    srv.set_max_body(4).unwrap();
    srv.start().unwrap();
    wait_ready(&addr);

    let exact =
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd";
    let (status, body) = send_raw(&addr, exact, false);
    assert_eq!(status, 200);
    assert_eq!(body, b"4");

    let too_large =
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nConnection: close\r\n\r\n";
    assert_eq!(send_raw(&addr, too_large, false).0, 413);

    let truncated = b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nab";
    assert_eq!(send_raw(&addr, truncated, true).0, 400);

    let bad_length = b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: nope\r\n\r\n";
    assert_eq!(send_raw(&addr, bad_length, false).0, 400);

    let chunked = b"POST /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n0\r\n\r\n";
    let (status, body) = send_raw(&addr, chunked, false);
    assert_eq!(status, 200);
    assert_eq!(body, b"4");

    let chunked_too_large = b"POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabcde\r\n0\r\n\r\n";
    assert_eq!(send_raw(&addr, chunked_too_large, false).0, 413);

    let chunked_and_length = b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert_eq!(send_raw(&addr, chunked_and_length, false).0, 400);

    let chunked_bad = b"POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcdX\r\n0\r\n\r\n";
    assert_eq!(send_raw(&addr, chunked_bad, false).0, 400);

    let conflicting =
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nabc";
    assert_eq!(send_raw(&addr, conflicting, false).0, 400);

    srv.close();
}

#[test]
fn multipart_upload_is_not_limited_by_the_ordinary_body_limit() {
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|_req: &HttpRequest| HttpResponse::text("ok")),
    );
    let srv = httpd::create(&addr, routes);
    srv.set_max_body(4).unwrap();
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "NEBULA-BOUNDARY";
    let body = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhello\r\n--{b}--\r\n",
        b = boundary
    );

    // 定长：正文远大于 4 字节的普通上限，仍应按流式 multipart 上限放行。
    let head = format!(
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        boundary,
        body.len()
    );
    let mut raw = head.into_bytes();
    raw.extend_from_slice(body.as_bytes());
    let (status, resp) = send_raw(&addr, &raw, false);
    assert_eq!(
        status, 200,
        "普通请求体上限不应拒绝 multipart：{}",
        String::from_utf8_lossy(&resp)
    );

    // 分块：同样不套用普通上限，而是受流式总上限约束。
    let chunked = format!(
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        boundary,
        body.len(),
        body
    );
    let (status, resp) = send_raw(&addr, chunked.into_bytes().as_slice(), false);
    assert_eq!(
        status, 200,
        "chunked multipart 不应被普通上限拒绝：{}",
        String::from_utf8_lossy(&resp)
    );

    // 超过流式总上限：仅凭 Content-Length 就应 413，不读正文。
    let cap = nebula::net::http::multipart::Limits::from_settings(1 << 20).max_total;
    let oversized = format!(
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        boundary,
        cap + 1
    );
    assert_eq!(send_raw(&addr, oversized.into_bytes().as_slice(), false).0, 413);

    srv.close();
}

#[test]
fn server_class_exposes_body_limit() {
    nebula::init();
    let d = NebulaDic::from_text(
        "body_limit.n",
        "[f]main\n甲:$创建服务器 127.0.0.1:0$\n设:$甲.设置请求体上限 4$\n值:$甲.请求体上限$\n%设%|%值%\n",
    );
    assert_eq!(dic_run(&d, "main"), "true|4");
}
