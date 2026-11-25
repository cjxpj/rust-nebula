use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use nebula::{dic_run, init, NebulaDic};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// 服务器列表、TLS 配置与 httpd 全局状态都是进程级全局；同进程用例必须串行，
/// 否则会连到别的用例启动的端口 / 用了别人的证书。
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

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
        "tls:$创建服务器 127.0.0.1:{}$\ncert:$tls.加载证书 {} {}$\nproto:$tls.设置协议 TLS1.2 TLS1.3$\n{}start:$tls.启动$\n%cert%|%proto%|%start%\n",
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
    let _g = serial();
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
        resp.starts_with("HTTP/1.1 404 Not Found"),
        "未注册 WS 路由的 TLS 请求应返回 404：{resp}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tls_sni_selects_domain_certificate() {
    let _g = serial();
    init();
    let dir = temp_dir("sni");
    let make = |name: &str, tag: &str| {
        let CertifiedKey { cert, key_pair } = generate_simple_self_signed(vec![name.into()]).unwrap();
        let cert_path = dir.join(format!("{tag}.pem"));
        let key_path = dir.join(format!("{tag}.key"));
        std::fs::write(&cert_path, cert.pem()).unwrap();
        std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();
        (cert_path, key_path)
    };
    let (cert_a, key_a) = make("a.example", "a");
    let (cert_b, key_b) = make("b.example", "b");
    let (cert_w, key_w) = make("*.wild.example", "w");

    let path = |p: &PathBuf| p.to_string_lossy().replace('\\', "/");
    let port = free_port();
    let src = format!(
        "tls:$创建服务器 127.0.0.1:{port}$\n\
         cert:$tls.加载证书 {} {}$\n\
         sni:$tls.加载域名证书 b.example {} {}$\n\
         wild:$tls.加载域名证书 *.wild.example {} {}$\n\
         start:$tls.启动$\n\
         %cert%|%sni%|%wild%|%start%\n",
        path(&cert_a),
        path(&key_a),
        path(&cert_b),
        path(&key_b),
        path(&cert_w),
        path(&key_w),
    );
    let dic_path = dir.join("server.n");
    std::fs::write(&dic_path, src).unwrap();
    let dic = NebulaDic::from_file(dic_path.to_str().unwrap()).unwrap();
    let out = dic_run(&dic, "main");
    assert!(
        out.contains("true|true|true|true"),
        "启动输出不符合预期：{out}"
    );
    let addr = format!("127.0.0.1:{port}");
    wait_ready(&addr);

    let mut roots = RootCertStore::empty();
    for cert in [&cert_a, &cert_b, &cert_w] {
        roots
            .add(CertificateDer::from_pem_file(cert).unwrap())
            .unwrap();
    }
    let cfg = Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );

    let peer = |server_name: &str| -> Vec<u8> {
        let tcp = TcpStream::connect(&addr).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let conn = ClientConnection::new(
            cfg.clone(),
            ServerName::try_from(server_name.to_string()).unwrap(),
        )
        .unwrap();
        let mut tls = StreamOwned::new(conn, tcp);
        tls.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .unwrap();
        tls.flush().unwrap();
        let mut buf = [0u8; 256];
        let _ = tls.read(&mut buf);
        tls.conn.peer_certificates().expect("握手应提供证书")[0]
            .as_ref()
            .to_vec()
    };

    let der = |p: &PathBuf| {
        CertificateDer::from_pem_file(p)
            .unwrap()
            .as_ref()
            .to_vec()
    };
    assert_eq!(peer("a.example"), der(&cert_a), "未匹配 SNI 时应回退默认证书");
    assert_eq!(peer("b.example"), der(&cert_b), "应按 SNI 选择域名证书");
    assert_eq!(
        peer("x.wild.example"),
        der(&cert_w),
        "通配域名应匹配一级子域"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tls_server_requires_client_certificate_when_configured() {
    let _g = serial();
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

#[test]
fn plain_server_supports_full_ssl_via_methods() {
    let _g = serial();
    init();
    let dir = temp_dir("plain_ssl");
    let CertifiedKey { cert, key_pair } =
        generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();

    let handler = dir.join("handler.n");
    std::fs::write(&handler, "[函数]main\nPLAIN-SSL-OK\n").unwrap();

    let path = |p: &PathBuf| p.to_string_lossy().replace('\\', "/");
    let port = free_port();
    let src = format!(
        "srv:$创建服务器 127.0.0.1:{port}$\n\
         route:$srv.注册路由 GET /hello {}$\n\
         ssl0:$srv.是否SSL$\n\
         cert:$srv.加载证书 {} {}$\n\
         ssl1:$srv.是否SSL$\n\
         loaded:$srv.已加载证书$\n\
         proto:$srv.设置协议 TLS1.2 TLS1.3$\n\
         run0:$srv.是否运行$\n\
         list:$srv.路由列表$\n\
         start:$srv.启动$\n\
         run1:$srv.是否运行$\n\
         %ssl0%|%route%|%cert%|%ssl1%|%loaded%|%proto%|%run0%|%start%|%run1%\n\
         %list%\n",
        path(&handler),
        path(&cert_path),
        path(&key_path),
    );
    let dic_path = dir.join("server.n");
    std::fs::write(&dic_path, src).unwrap();
    let dic = NebulaDic::from_file(dic_path.to_str().unwrap()).unwrap();
    let out = dic_run(&dic, "main");
    assert!(
        out.contains("false||true|true|true|true|false|true|true"),
        "创建服务器 + SSL 方法输出不符合预期：{out}"
    );
    assert!(out.contains("\"/hello\""), "路由列表应包含已注册路由：{out}");

    let addr = format!("127.0.0.1:{port}");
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
        "普通服务器加载证书后应走 TLS：{resp}"
    );
    assert!(resp.contains("PLAIN-SSL-OK"), "路由未执行：{resp}");

    let _ = std::fs::remove_dir_all(&dir);
}

