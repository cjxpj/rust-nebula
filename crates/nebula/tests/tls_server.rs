use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use nebula::{dic_run, init, NebulaDic};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "nebula_tls_test_{}_{}_{}",
        std::process::id(),
        tag,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn write_dic(dir: &PathBuf, cert: &PathBuf, key: &PathBuf, extra: &str) -> String {
    let port = free_port();
    let src = format!(
        "tls:$创建TLS服务器 127.0.0.1:{}$\ncert:$tls.加载证书 {} {}$\nproto:$tls.设置协议 TLS1.2 TLS1.3$\n{}start:$tls.启动$\n%cert%|%proto%|%start%\n",
        port,
        cert.to_string_lossy().replace('\\', "/"),
        key.to_string_lossy().replace('\\', "/"),
        extra
    );
    let path = dir.join("server.n");
    std::fs::write(&path, src).unwrap();
    format!("127.0.0.1:{}", port)
}

fn wait_ready(addr: &str) {
    for _ in 0..100 {
        if TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("TLS 服务器未在超时内监听 {addr}");
}

fn client_config(cert_path: &PathBuf) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_file(cert_path).unwrap())
        .unwrap();
    Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

fn read_until_close(tls: &mut StreamOwned<ClientConnection, TcpStream>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(_) if !out.is_empty() => break,
            Err(e) => panic!("TLS 读取失败：{e}"),
        }
    }
    out
}

#[test]
fn tls_server_serves_http_over_rustls() {
    init();
    let dir = temp_dir("basic");
    let CertifiedKey { cert, key_pair } =
        generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();

    let handler = dir.join("handler.n");
    std::fs::write(
        &handler,
        "[函数]main\n$设置cookie tls_cookie 1$\nTLS-ROUTE-OK\n",
    )
    .unwrap();
    let route = format!(
        "route:$tls.注册路由 GET /hello {}$\n",
        handler.to_string_lossy().replace('\\', "/")
    );
    let addr = write_dic(&dir, &cert_path, &key_path, &route);
    let dic = NebulaDic::from_file(dir.join("server.n").to_str().unwrap()).unwrap();
    let out = dic_run(&dic, "main");
    assert!(out.contains("|true|true"), "启动输出不符合预期：{out}");
    wait_ready(&addr);

    let cfg = client_config(&cert_path);
    let tcp = TcpStream::connect(&addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let conn = ClientConnection::new(cfg, ServerName::try_from("localhost").unwrap()).unwrap();
    let mut tls = StreamOwned::new(conn, tcp);
    tls.write_all(b"GET /hello HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    tls.flush().unwrap();
    let resp = String::from_utf8_lossy(&read_until_close(&mut tls)).to_string();
    assert!(
        resp.starts_with("HTTP/1.1 200"),
        "响应不是 HTTP 200：{resp}"
    );
    assert!(resp.contains("TLS-ROUTE-OK"), "路由未执行：{resp}");
    assert!(
        resp.contains("Set-Cookie: tls_cookie=1; Path=/; HttpOnly; SameSite=Lax; Secure"),
        "TLS 响应 Cookie 应带 Secure：{resp}"
    );

    let tcp = TcpStream::connect(&addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let cfg = client_config(&cert_path);
    let conn = ClientConnection::new(cfg, ServerName::try_from("localhost").unwrap()).unwrap();
    let mut tls = StreamOwned::new(conn, tcp);
    tls.write_all(
        b"GET /hello HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
    )
    .unwrap();
    tls.flush().unwrap();
    let resp = String::from_utf8_lossy(&read_until_close(&mut tls)).to_string();
    assert!(
        resp.starts_with("HTTP/1.1 501 Not Implemented"),
        "TLS WebSocket 应返回 501：{resp}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tls_server_requires_client_certificate_when_configured() {
    init();
    let dir = temp_dir("mtls");
    let CertifiedKey { cert, key_pair } =
        generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();

    let ca = cert_path.to_string_lossy().replace('\\', "/");
    let addr = write_dic(
        &dir,
        &cert_path,
        &key_path,
        &format!("client:$tls.设置客户端证书 {} 必需$\n", ca),
    );
    let dic = NebulaDic::from_file(dir.join("server.n").to_str().unwrap()).unwrap();
    let out = dic_run(&dic, "main");
    assert!(out.contains("|true|true"), "启动输出不符合预期：{out}");
    wait_ready(&addr);

    let cfg = client_config(&cert_path);
    let tcp = TcpStream::connect(&addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let conn = ClientConnection::new(cfg, ServerName::try_from("localhost").unwrap()).unwrap();
    let mut tls = StreamOwned::new(conn, tcp);
    let _ = tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let mut buf = [0u8; 64];
    let got = tls.read(&mut buf);
    assert!(
        got.is_err() || got.unwrap_or(0) == 0,
        "未携带客户端证书时不应收到响应"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
