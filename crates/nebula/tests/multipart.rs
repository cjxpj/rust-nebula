mod common;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nebula::net::http::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use nebula::net::http as httpd;
use nebula::net::webdic;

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
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    s.write_all(raw).unwrap();
    if close_write {
        let _ = s.shutdown(Shutdown::Write);
    }
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    parse_response(&buf)
}

fn parse_response(buf: &[u8]) -> (u16, Vec<u8>) {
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

fn part(boundary: &str, disposition: &str, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(format!("Content-Disposition: {disposition}\r\n\r\n").as_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out
}

fn multipart_request(path: &str, boundary: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

#[test]
fn multipart_streams_fields_and_file_to_temp_then_cleans_up() {
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    const SRC: &str = "\n[f]main\n文件:$获取上传文件 文件 0$\n字段：$post 标题$|文件名：%文件.文件名%|大小：%文件.大小%|路径：%文件.路径%|";
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|req: &HttpRequest| {
            match webdic::serve_content("mem.n", ".n", SRC, ".", "main", req) {
                Ok(out) => {
                    let mut body = out.body.clone();
                    // 请求尚未结束，临时文件还在：从上传路径读回内容并给出摘要。
                    if let Some(summary) = nebula::net::http::multipart::with_current(|u| {
                        u.file("文件", 0).map(|f| {
                            let bytes = std::fs::read(&f.path).unwrap_or_default();
                            let mut hash: u64 = 0xcbf29ce484222325;
                            for b in &bytes {
                                hash ^= *b as u64;
                                hash = hash.wrapping_mul(0x100000001b3);
                            }
                            format!("摘要：{}:{:016x}\n", bytes.len(), hash)
                        })
                    })
                    .flatten()
                    {
                        body.push_str(&summary);
                    }
                    HttpResponse::text(body)
                }
                Err(e) => {
                    let mut resp = HttpResponse::text(format!("错误：{e}"));
                    resp.status = 500;
                    resp
                }
            }
        }),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "----nebula-boundary-7f3a";
    let content = b"alpha\r\nbeta\r\ngamma";
    let mut body = Vec::new();
    body.extend(part(
        boundary,
        "form-data; name=\"标题\"",
        "你好，世界".as_bytes(),
    ));
    body.extend(part(
        boundary,
        "form-data; name=\"文件\"; filename=\"报告 2026.txt\"",
        content,
    ));
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let (status, resp) = send_raw(&addr, &multipart_request("/upload", boundary, &body), false);
    assert_eq!(status, 200, "响应：{}", String::from_utf8_lossy(&resp));
    let text = String::from_utf8_lossy(&resp).to_string();
    assert!(text.contains("字段：你好，世界|"), "{text}");
    assert!(text.contains("文件名：报告 2026.txt|"), "{text}");
    assert!(text.contains("大小：18|"), "{text}");
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in content {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    assert!(
        text.contains(&format!("摘要：18:{hash:016x}")),
        "文件内容摘要不匹配：{text}"
    );
    let path = text
        .split_once("路径：")
        .and_then(|(_, rest)| rest.split_once('|').map(|(p, _)| p))
        .unwrap_or("")
        .trim();
    assert!(!path.is_empty(), "缺少上传路径：{text}");
    common::assert_removed(Path::new(path), "请求结束后的上传临时文件");
    if let Some(dir) = Path::new(path).parent() {
        common::assert_removed(dir, "请求结束后的上传临时目录");
    }
    srv.close();
}

#[test]
fn multipart_file_count_limit_returns_413() {
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|_req: &HttpRequest| HttpResponse::text("ok")),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "B";
    let mut body = Vec::new();
    for i in 0..33 {
        body.extend(part(
            boundary,
            &format!("form-data; name=\"f{i}\"; filename=\"f{i}.bin\""),
            b"",
        ));
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let (status, _) = send_raw(&addr, &multipart_request("/upload", boundary, &body), false);
    assert_eq!(status, 413);
    srv.close();
}

#[test]
fn multipart_total_limit_returns_413_from_content_length() {
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|_req: &HttpRequest| HttpResponse::text("ok")),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "B";
    let too_large = nebula::host::settings::MULTIPART_MAX_BYTES + 1;
    let raw = format!(
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {too_large}\r\nConnection: close\r\n\r\n"
    );
    let (status, _) = send_raw(&addr, raw.as_bytes(), true);
    assert_eq!(status, 413);
    srv.close();
}

#[test]
fn multipart_single_file_limit_returns_413() {
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|_req: &HttpRequest| HttpResponse::text("ok")),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "B";
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"文件\"; filename=\"big.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let tail = format!("\r\n--{boundary}--\r\n");
    let data_len = nebula::host::settings::MULTIPART_MAX_FILE_BYTES + 1;
    let total = head.len() + data_len + tail.len();
    let mut s = TcpStream::connect(&addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let header = format!(
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n{head}"
    );
    s.write_all(header.as_bytes()).unwrap();
    let chunk = vec![b'x'; 64 * 1024];
    let mut left = data_len;
    let mut write_failed = false;
    while left > 0 {
        let n = left.min(chunk.len());
        if s.write_all(&chunk[..n]).is_err() {
            write_failed = true;
            break;
        }
        left -= n;
    }
    if !write_failed {
        let _ = s.write_all(tail.as_bytes());
    }
    let _ = s.shutdown(Shutdown::Write);
    let mut resp = Vec::new();
    let _ = s.read_to_end(&mut resp);
    let (status, _) = parse_response(&resp);
    assert_eq!(status, 413, "响应：{}", String::from_utf8_lossy(&resp));
    srv.close();
}

#[test]
fn non_multipart_request_keeps_200_and_upload_helpers_are_empty() {
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    const SRC: &str = "\n[f]main\n文件:$获取上传文件 文件 0$\n字段：$post x$|文件名：%文件.文件名%|路径：%文件.路径%";
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|req: &HttpRequest| {
            match webdic::serve_content("mem.n", ".n", SRC, ".", "main", req) {
                Ok(out) => HttpResponse::text(out.body),
                Err(e) => {
                    let mut resp = HttpResponse::text(format!("错误：{e}"));
                    resp.status = 500;
                    resp
                }
            }
        }),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let raw = b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 3\r\nConnection: close\r\n\r\nx=1";
    let (status, resp) = send_raw(&addr, raw, false);
    assert_eq!(status, 200);
    let text = String::from_utf8_lossy(&resp).to_string();
    assert!(text.contains("字段：1|文件名：|路径："), "{text}");
    srv.close();
}
