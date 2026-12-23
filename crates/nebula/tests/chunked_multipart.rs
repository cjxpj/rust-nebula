//! chunked 请求体 + multipart 流式解析的端到端测试。

mod common;

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebula::net::http::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use nebula::net::http as httpd;
use nebula::net::webdic;

/// 临时目录断言必须串行：同一测试进程里其他用例也在创建上传目录。
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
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

fn connect(addr: &str) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(30))).unwrap();
    s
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

fn send_raw(addr: &str, raw: &[u8]) -> (u16, Vec<u8>) {
    let mut s = connect(addr);
    s.write_all(raw).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    parse_response(&buf)
}

/// 服务器判定超限/畸形后会提前响应并关闭连接，客户端继续写可能失败，属预期。
fn send_tolerant(addr: &str, raw: &[u8]) -> (u16, Vec<u8>) {
    let mut s = connect(addr);
    let _ = s.write_all(raw);
    let _ = s.shutdown(Shutdown::Write);
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    parse_response(&buf)
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn part(boundary: &str, disposition: &str, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(format!("Content-Disposition: {disposition}\r\n\r\n").as_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out
}

fn chunked_multipart_head(path: &str, boundary: &str) -> Vec<u8> {
    format!(
        "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

/// 定长切块；每块都带一个扩展，顺带验证扩展被忽略。
fn encode_chunked_fixed(data: &[u8], chunk: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for piece in data.chunks(chunk.max(1)) {
        out.extend_from_slice(format!("{:x};part=1\r\n", piece.len()).as_bytes());
        out.extend_from_slice(piece);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\nX-Trailer: done\r\n\r\n");
    out
}

/// 按给定的大小序列切块，用来把 boundary、部分头部和字段拆进不同块。
fn encode_chunked_sizes(data: &[u8], sizes: &[usize]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut index = 0usize;
    while pos < data.len() {
        let want = sizes[index % sizes.len()].max(1);
        let end = (pos + want).min(data.len());
        out.extend_from_slice(format!("{:x}\r\n", end - pos).as_bytes());
        out.extend_from_slice(&data[pos..end]);
        out.extend_from_slice(b"\r\n");
        pos = end;
        index += 1;
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn upload_dirs() -> BTreeSet<PathBuf> {
    let mut set = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(nebula::base::fs::tempdir::root()) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("上传-") {
                set.insert(entry.path());
            }
        }
    }
    set
}

#[test]
fn chunked_multipart_streams_big_file_to_disk_with_correct_hash() {
    let _guard = serial();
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
                    // req.body 为空说明 chunked 正文没有先聚合成 Vec。
                    let mut body = format!("正文：{}|{}", req.body.len(), out.body);
                    let summary = nebula::net::http::multipart::with_current(|u| {
                        u.file("文件", 0).map(|f| {
                            let bytes = std::fs::read(&f.path).unwrap_or_default();
                            format!("摘要：{}:{:016x}\n", bytes.len(), fnv(&bytes))
                        })
                    })
                    .flatten();
                    if let Some(text) = summary {
                        body.push_str(&text);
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
    // 普通请求体上限不约束 multipart；总上限由 MULTIPART_MAX_BYTES 与流式总上限决定。
    srv.set_max_body(8 * 1024 * 1024).unwrap();
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "----nebula-chunked-42";
    let content: Vec<u8> = (0..1_572_864usize)
        .map(|i| ((i * 31 + 7) % 251) as u8)
        .collect();
    let mut form = Vec::new();
    form.extend(part(
        boundary,
        "form-data; name=\"标题\"",
        "流式上传".as_bytes(),
    ));
    form.extend(part(
        boundary,
        "form-data; name=\"文件\"; filename=\"大文件.bin\"",
        &content,
    ));
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let mut raw = chunked_multipart_head("/upload", boundary);
    raw.extend_from_slice(&encode_chunked_fixed(&form, 64 * 1024));
    let (status, resp) = send_raw(&addr, &raw);
    let text = String::from_utf8_lossy(&resp).to_string();
    assert_eq!(status, 200, "响应：{text}");
    assert!(
        text.contains("正文：0|"),
        "chunked 正文不应进入内存：{text}"
    );
    assert!(text.contains("字段：流式上传|"), "{text}");
    assert!(text.contains("文件名：大文件.bin|"), "{text}");
    assert!(
        text.contains(&format!("大小：{}|", content.len())),
        "{text}"
    );
    assert!(
        text.contains(&format!("摘要：{}:{:016x}", content.len(), fnv(&content))),
        "落盘内容摘要不匹配：{text}"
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
fn chunked_multipart_splits_boundary_and_fields_across_chunks() {
    let _guard = serial();
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|req: &HttpRequest| {
            let mut out = format!("正文：{}|", req.body.len());
            let detail = nebula::net::http::multipart::with_current(|u| {
                let title = u.field("标题").unwrap_or("<缺失>").to_string();
                let note = u.field("说明").unwrap_or("<缺失>").to_string();
                let (size, hash) = match u.file("文件", 0) {
                    Some(f) => {
                        let bytes = std::fs::read(&f.path).unwrap_or_default();
                        (bytes.len(), fnv(&bytes))
                    }
                    None => (usize::MAX, 0),
                };
                format!("标题：{title}|说明：{note}|大小：{size}|摘要：{hash:016x}|")
            });
            match detail {
                Some(text) => out.push_str(&text),
                None => out.push_str("没有上传上下文|"),
            }
            HttpResponse::text(out)
        }),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let boundary = "----nebula-split-b";
    let note = "跨块边界的说明字段—".repeat(12);
    let file = b"0123456789abcdef\r\n--not-a-real-boundary--\r\nXYZ".to_vec();
    let mut form = Vec::new();
    form.extend(part(
        boundary,
        "form-data; name=\"标题\"",
        "你好，世界".as_bytes(),
    ));
    form.extend(part(boundary, "form-data; name=\"说明\"", note.as_bytes()));
    form.extend(part(
        boundary,
        "form-data; name=\"文件\"; filename=\"b.bin\"",
        &file,
    ));
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let mut raw = chunked_multipart_head("/upload", boundary);
    // 1..=23 的块长会在任意位置切开 boundary、头部与 UTF-8 字段。
    raw.extend_from_slice(&encode_chunked_sizes(
        &form,
        &[1, 2, 3, 5, 7, 11, 13, 17, 19, 23],
    ));
    let (status, resp) = send_raw(&addr, &raw);
    let text = String::from_utf8_lossy(&resp).to_string();
    assert_eq!(status, 200, "响应：{text}");
    assert!(text.contains("正文：0|"), "{text}");
    assert!(text.contains("标题：你好，世界|"), "{text}");
    assert!(text.contains(&format!("说明：{note}|")), "{text}");
    assert!(text.contains(&format!("大小：{}|", file.len())), "{text}");
    assert!(
        text.contains(&format!("摘要：{:016x}|", fnv(&file))),
        "文件内容不匹配：{text}"
    );
    srv.close();
}

#[test]
fn chunked_multipart_over_file_count_limit_returns_413_and_cleans_temp() {
    let _guard = serial();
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

    let before = upload_dirs();
    let boundary = "----nebula-limit-b";
    let mut form = Vec::new();
    // 一个文件刚超过文件数上限；chunked 没有 Content-Length，只能边读边判。
    for index in 0..=nebula::host::settings::MULTIPART_MAX_FILES {
        form.extend(part(
            boundary,
            &format!("form-data; name=\"文件\"; filename=\"f{index}.bin\""),
            b"x",
        ));
    }
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let mut raw = chunked_multipart_head("/upload", boundary);
    raw.extend_from_slice(&encode_chunked_fixed(&form, 1024));
    let (status, resp) = send_tolerant(&addr, &raw);
    assert_eq!(status, 413, "响应：{}", String::from_utf8_lossy(&resp));

    std::thread::sleep(Duration::from_millis(100));
    let after = upload_dirs();
    let leaked: Vec<_> = after.difference(&before).collect();
    common::assert_no_leftovers(
        leaked.is_empty(),
        &format!("413 后临时目录未清理：{leaked:?}"),
    );
    srv.close();
}

#[test]
fn chunked_multipart_bad_chunk_framing_returns_400() {
    let _guard = serial();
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
    let mut form = Vec::new();
    form.extend(part(boundary, "form-data; name=\"文件\"", b"hello"));
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let good = encode_chunked_sizes(&form, &[3, 5]);

    // 1) 块大小不是十六进制。
    let mut raw = chunked_multipart_head("/upload", boundary);
    raw.extend_from_slice(b"zz\r\nhello\r\n0\r\n\r\n");
    assert_eq!(send_tolerant(&addr, &raw).0, 400);

    // 2) 块数据后缺失 CRLF。
    let mut raw = chunked_multipart_head("/upload", boundary);
    raw.extend_from_slice(b"5\r\nhelloX\r\n0\r\n\r\n");
    assert_eq!(send_tolerant(&addr, &raw).0, 400);

    // 3) trailer 行数超限：multipart 本身合法，drain 阶段必须拒绝。
    let mut raw = chunked_multipart_head("/upload", boundary);
    raw.extend_from_slice(&good[..good.len() - 2]);
    raw.extend_from_slice(b"0\r\n");
    for i in 0..33 {
        raw.extend_from_slice(format!("X-{i}: v\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    assert_eq!(send_tolerant(&addr, &raw).0, 400);

    // 4) multipart 请求上的走私组合仍然是 400：TE+CL、重复 TE。
    let smuggled = b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: 6\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert_eq!(send_tolerant(&addr, smuggled).0, 400);
    let duplicated = b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=B\r\nTransfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\n";
    assert_eq!(send_tolerant(&addr, duplicated).0, 400);

    srv.close();
}

#[test]
fn chunked_upload_leaves_following_request_on_same_connection_untouched() {
    let _guard = serial();
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/upload",
        Arc::new(|req: &HttpRequest| {
            let mut out = format!("正文：{}|", req.body.len());
            if let Some(text) = nebula::net::http::multipart::with_current(|u| {
                u.file("文件", 0).map(|f| {
                    let bytes = std::fs::read(&f.path).unwrap_or_default();
                    format!("大小：{}|摘要：{:016x}|", bytes.len(), fnv(&bytes))
                })
            })
            .flatten()
            {
                out.push_str(&text);
            }
            HttpResponse::text(out)
        }),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let content = b"tail-of-the-upload".to_vec();
    let boundary = "----nebula-pipeline-b";
    let mut form = Vec::new();
    form.extend(part(
        boundary,
        "form-data; name=\"文件\"; filename=\"t.bin\"",
        &content,
    ));
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let mut raw = chunked_multipart_head("/upload", boundary);
    raw.extend_from_slice(&encode_chunked_fixed(&form, 4));
    // 紧接着是流水线里的第二个请求；当前服务器每连接只应答一次，所以这里验证的是
    // 上传正文精确停在 chunked 边界、GET 的字节不会被当成文件内容。
    raw.extend_from_slice(b"GET /after HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");

    let mut s = connect(&addr);
    s.write_all(&raw).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let (status, body) = parse_response(&buf);
    assert_eq!(status, 200, "响应：{text}");
    assert_eq!(
        text.matches("HTTP/1.1 ").count(),
        1,
        "每连接只应有一个响应：{text}"
    );
    let body_text = String::from_utf8_lossy(&body).to_string();
    assert!(body_text.contains("正文：0|"), "{body_text}");
    assert!(
        body_text.contains(&format!("大小：{}|", content.len())),
        "上传大小被后续请求污染：{body_text}"
    );
    assert!(
        body_text.contains(&format!("摘要：{:016x}|", fnv(&content))),
        "上传内容被后续请求污染：{body_text}"
    );
    srv.close();
}

#[test]
fn plain_chunked_body_without_multipart_is_still_buffered() {
    let _guard = serial();
    common::init_app_dir();
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "POST",
        "/echo",
        Arc::new(|req: &HttpRequest| HttpResponse::text(req.body.len().to_string())),
    );
    let srv = httpd::create(&addr, routes);
    srv.start().unwrap();
    wait_ready(&addr);

    let payload = vec![b'z'; 5000];
    let mut raw =
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            .to_vec();
    raw.extend_from_slice(&encode_chunked_fixed(&payload, 512));
    let (status, body) = send_raw(&addr, &raw);
    assert_eq!(status, 200);
    assert_eq!(String::from_utf8_lossy(&body), "5000");
    srv.close();
}
