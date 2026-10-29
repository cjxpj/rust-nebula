//! 远端审计转发：本地 TcpListener 收一次 POST，验证请求头、正文、本地链与关闭行为。

use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nebula::audit;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "nebula_audit_remote_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Captured {
    request_line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn header<'a>(req: &'a Captured, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_request(stream: &mut TcpStream) -> io::Result<Captured> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "连接提前关闭"));
        }
        data.extend_from_slice(&buf[..n]);
        if let Some(pos) = find(&data, b"\r\n\r\n") {
            break pos;
        }
        if data.len() > 64 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "请求头过大"));
        }
    };
    let header_text = String::from_utf8_lossy(&data[..header_end]).to_string();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default().to_string();
    let mut headers = Vec::new();
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = data[header_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    body.truncate(length);
    Ok(Captured {
        request_line,
        headers,
        body,
    })
}

fn spawn_server(
    listener: TcpListener,
) -> (
    Arc<AtomicBool>,
    mpsc::Receiver<Captured>,
    thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if let Ok(captured) = read_request(&mut stream) {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                        if tx.send(captured).is_err() {
                            break;
                        }
                    }
                }
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    (stop, rx, handle)
}

#[test]
fn remote_forwarding_is_opt_in_and_keeps_local_chain_valid() {
    let _g = lock();
    let dir = temp_dir("forward");
    let path = dir.join("audit.log");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, requests, server) = spawn_server(listener);

    audit::set_file(&path, 1 << 20, 3).unwrap();
    audit::set_remote(Some(audit::RemoteConfig {
        url: format!("http://{addr}/audit/ingest"),
        token: Some("s3cret-token".to_string()),
        timeout_ms: 5000,
        queue: 16,
    }))
    .unwrap();
    assert!(audit::remote_enabled());
    audit::record(
        "remote.test",
        "success",
        "tester",
        &[("path", "/tmp/remote"), ("password", "hunter2")],
    )
    .unwrap();
    audit::flush_remote(Duration::from_secs(10)).unwrap();

    let req = requests
        .recv_timeout(Duration::from_secs(10))
        .expect("未收到远端审计 POST");
    assert_eq!(req.request_line, "POST /audit/ingest HTTP/1.1");
    assert_eq!(
        header(&req, "content-type"),
        Some("application/x-ndjson"),
        "{:?}",
        req.headers
    );
    assert_eq!(
        header(&req, "authorization"),
        Some("Bearer s3cret-token"),
        "{:?}",
        req.headers
    );
    let body = String::from_utf8(req.body).unwrap();
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 1, "正文={body:?}");
    let value: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(value["event"], "remote.test");
    assert_eq!(value["seq"], 1);
    assert_eq!(value["prev"].as_str().unwrap().len(), 64);
    assert_eq!(value["hash"].as_str().unwrap().len(), 64);
    assert_eq!(value["fields"]["password"], "***");
    assert!(!body.contains("hunter2"), "远端正文不应含敏感值：{body}");

    // flush 已把 worker 停止；本地链仍然完整可校验。
    assert!(!audit::remote_enabled(), "flush 后 worker 应已停止");
    let report = audit::verify(&path).unwrap();
    assert_eq!(report.records, 1);
    assert_eq!(report.first_seq, 1);
    assert!(!report.truncated);

    // 关闭后写入的新记录不再发送。
    audit::set_remote(Some(audit::RemoteConfig {
        url: format!("http://{addr}/audit/ingest"),
        token: None,
        timeout_ms: 1000,
        queue: 4,
    }))
    .unwrap();
    audit::set_remote(None).unwrap();
    audit::record(
        "remote.test",
        "success",
        "tester",
        &[("path", "/tmp/after-disable")],
    )
    .unwrap();
    audit::flush_remote(Duration::from_secs(2)).unwrap();
    thread::sleep(Duration::from_millis(300));
    assert!(
        matches!(requests.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "set_remote(None) 后不应再发送"
    );

    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    audit::close_file();
    let report = audit::verify(&path).unwrap();
    assert_eq!(report.records, 2);
    fs::remove_dir_all(&dir).ok();
}
