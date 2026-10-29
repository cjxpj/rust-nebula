//! H5/W10：静态资源流式发送与多段 Range 的端到端测试。
//!
//! 覆盖：大文件 200 精确长度、单段 206 偏移/长度、多段 multipart 解析、
//! 超过 8 段回退 200、总长超过 2 倍回退 200、HEAD 无正文、预压缩表示 +
//! Range/304/416。测试串行执行，因为 layout 的应用目录是进程级全局状态。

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
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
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

fn body_of<'a>(headers: &'a HashMap<String, String>, body: &'a [u8]) -> &'a [u8] {
    assert_eq!(
        headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok()),
        Some(body.len()),
        "Content-Length 必须等于实际发送的字节数"
    );
    body
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i.wrapping_mul(31).wrapping_add(7)) as u8)
        .collect()
}

fn start_server(
    tag: &str,
    files: &[(&str, &[u8])],
) -> (String, Arc<httpd::HttpServer>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "nebula_static_stream_{}_{}",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let public = dir.join("public");
    std::fs::create_dir_all(&public).unwrap();
    for (name, data) in files {
        let path = public.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, data).unwrap();
    }
    layout::set_app_dir_force(&dir.to_string_lossy());
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
    srv.start().unwrap();
    wait_ready(&addr);
    (addr, srv, dir)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 解析 multipart/byteranges 正文，返回 (段头文本, 段字节)。
fn parse_multipart(body: &[u8], boundary: &str) -> Vec<(String, Vec<u8>)> {
    let delim = format!("--{boundary}");
    let sep = format!("\r\n--{boundary}");
    let mut parts = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find(&body[pos..], delim.as_bytes()) {
        let start = pos + rel;
        let after = start + delim.len();
        if body
            .get(after..)
            .map(|b| b.starts_with(b"--"))
            .unwrap_or(false)
        {
            break;
        }
        if !body
            .get(after..)
            .map(|b| b.starts_with(b"\r\n"))
            .unwrap_or(false)
        {
            break;
        }
        let header_start = after + 2;
        let Some(hrel) = find(&body[header_start..], b"\r\n\r\n") else {
            break;
        };
        let header_end = header_start + hrel;
        let content_start = header_end + 4;
        let Some(brel) = find(&body[content_start..], sep.as_bytes()) else {
            break;
        };
        let content_end = content_start + brel;
        let headers = String::from_utf8_lossy(&body[header_start..header_end]).to_string();
        parts.push((headers, body[content_start..content_end].to_vec()));
        pos = content_end + 2;
    }
    parts
}

#[test]
fn large_file_streams_exact_content_length_and_body() {
    let _g = serial();
    let data = pattern(3 * 1024 * 1024);
    let (addr, srv, dir) = start_server("large", &[("big.bin", data.as_slice())]);

    let (status, headers, body) = send(&addr, "GET /big.bin HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert_eq!(
        headers.get("accept-ranges").map(String::as_str),
        Some("bytes")
    );
    assert!(headers.get("content-range").is_none());
    assert_eq!(body_of(&headers, &body), data.as_slice());

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_range_streams_requested_window() {
    let _g = serial();
    let data = pattern(256 * 1024);
    let len = data.len();
    let (addr, srv, dir) = start_server("single", &[("blob.bin", data.as_slice())]);

    let req = "GET /blob.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=1000-1999\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 206);
    assert_eq!(body_of(&headers, &body), &data[1000..2000]);
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some(format!("bytes 1000-1999/{len}").as_str())
    );

    // 后缀 Range：最后 17 字节。
    let req = "GET /blob.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=-17\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 206);
    assert_eq!(body_of(&headers, &body), &data[len - 17..]);
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some(format!("bytes {}-{}/{len}", len - 17, len - 1).as_str())
    );

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_range_returns_parseable_multipart() {
    let _g = serial();
    let data = pattern(1000);
    let (addr, srv, dir) = start_server("multi", &[("data.bin", data.as_slice())]);

    let req =
        "GET /data.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=0-9,20-29,990-999\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 206);
    assert!(headers.get("content-range").is_none(), "多段响应不写整体 Content-Range");
    let content_type = headers.get("content-type").cloned().unwrap_or_default();
    let boundary = content_type
        .strip_prefix("multipart/byteranges; boundary=")
        .expect("多段响应必须是 multipart/byteranges");
    assert_eq!(boundary, "NEBULA-STATIC-BYTERANGES-7f3c9a1d");
    body_of(&headers, &body);

    let parts = parse_multipart(&body, boundary);
    assert_eq!(parts.len(), 3);
    for (i, (part_headers, content)) in parts.iter().enumerate() {
        let (start, end) = match i {
            0 => (0usize, 9usize),
            1 => (20, 29),
            _ => (990, 999),
        };
        assert!(
            part_headers.contains(&format!("Content-Range: bytes {start}-{end}/1000")),
            "段头缺少正确的 Content-Range：{part_headers}"
        );
        assert!(part_headers.contains("Content-Type: application/octet-stream"));
        assert_eq!(content.as_slice(), &data[start..=end]);
    }

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn more_than_eight_ranges_falls_back_to_full_200() {
    let _g = serial();
    let data = pattern(1000);
    let (addr, srv, dir) = start_server("toomany", &[("data.bin", data.as_slice())]);

    let req = "GET /data.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=0-0,1-1,2-2,3-3,4-4,5-5,6-6,7-7,8-8\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 200);
    assert_eq!(body_of(&headers, &body), data.as_slice());
    assert!(headers.get("content-range").is_none());

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicated_ranges_are_capped_at_twice_file_length() {
    let _g = serial();
    let data = pattern(1024);
    let (addr, srv, dir) = start_server("amp", &[("data.bin", data.as_slice())]);

    // 恰好 2 倍：允许，按请求顺序返回两段相同区间。
    let req = "GET /data.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=0-1023,0-1023\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 206);
    let boundary = headers
        .get("content-type")
        .and_then(|v| v.strip_prefix("multipart/byteranges; boundary="))
        .expect("两段应返回 multipart");
    body_of(&headers, &body);
    let parts = parse_multipart(&body, boundary);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].1, data);
    assert_eq!(parts[1].1, data);

    // 3 倍超过上限：忽略 Range，返回完整 200。
    let req =
        "GET /data.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=0-1023,0-1023,0-1023\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 200);
    assert_eq!(body_of(&headers, &body), data.as_slice());
    assert!(headers.get("content-range").is_none());

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn head_sends_headers_without_opening_body() {
    let _g = serial();
    let data = pattern(64 * 1024);
    let len = data.len();
    let (addr, srv, dir) = start_server("head", &[("big.bin", data.as_slice())]);

    let (status, headers, body) = send(&addr, "HEAD /big.bin HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(status, 200);
    assert!(body.is_empty());
    assert_eq!(
        headers.get("content-length").map(String::as_str),
        Some(len.to_string().as_str())
    );

    let req = "HEAD /big.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=100-199\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 206);
    assert!(body.is_empty());
    assert_eq!(
        headers.get("content-length").map(String::as_str),
        Some("100")
    );
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some(format!("bytes 100-199/{len}").as_str())
    );

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn precompressed_representation_supports_streaming_range_and_304() {
    let _g = serial();
    let plain = pattern(4096);
    let compressed = pattern(1234);
    let (addr, srv, dir) = start_server(
        "br",
        &[("app.js", plain.as_slice()), ("app.js.br", compressed.as_slice())],
    );

    let req = "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 200);
    assert_eq!(
        headers.get("content-encoding").map(String::as_str),
        Some("br")
    );
    assert_eq!(body_of(&headers, &body), compressed.as_slice());
    let etag = headers.get("etag").cloned().expect("应返回 ETag");
    assert!(etag.ends_with("-br\""));

    // 单段 Range 按压缩后的实际字节切片。
    let req = "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=100-199\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 206);
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some("bytes 100-199/1234")
    );
    assert_eq!(
        headers.get("content-encoding").map(String::as_str),
        Some("br")
    );
    assert_eq!(body_of(&headers, &body), &compressed[100..200]);

    // 304 只依赖元数据，仍带 Content-Encoding 与 Vary。
    let req = format!(
        "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nIf-None-Match: {etag}\r\n\r\n"
    );
    let (status, headers, body) = send(&addr, &req);
    assert_eq!(status, 304);
    assert!(body.is_empty());
    assert_eq!(
        headers.get("content-encoding").map(String::as_str),
        Some("br")
    );

    // 416 不带 Content-Encoding。
    let req = "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=5000-\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 416);
    assert!(body.is_empty());
    assert!(headers.get("content-encoding").is_none());
    assert_eq!(
        headers.get("content-range").map(String::as_str),
        Some("bytes */1234")
    );

    // 预压缩表示遇到多段 Range：忽略 Range 返回完整 200（避免整体编码语义冲突）。
    let req = "GET /app.js HTTP/1.1\r\nHost: x\r\nAccept-Encoding: br\r\nRange: bytes=0-9,20-29\r\n\r\n";
    let (status, headers, body) = send(&addr, req);
    assert_eq!(status, 200);
    assert_eq!(
        headers.get("content-encoding").map(String::as_str),
        Some("br")
    );
    assert_eq!(body_of(&headers, &body), compressed.as_slice());

    srv.close();
    let _ = std::fs::remove_dir_all(&dir);
}
