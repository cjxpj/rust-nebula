//! HTTP/2 集成测试：明文 h2c（prior knowledge）与 TLS ALPN `h2`。

use std::sync::Arc;

use bytes::Bytes;
use http::{Request, StatusCode};
use nebula::net::http::http_types::{HttpResponse, RouteRegistry};
use nebula::net::http as httpd;
use nebula::{dic_run, NebulaDic};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use tokio_rustls::rustls::pki_types::pem::PemObject;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_http2_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn wait_ready(addr: &str) {
    for _ in 0..100 {
        if std::net::TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("服务器未就绪：{addr}");
}

struct Reply {
    status: StatusCode,
    headers: http::HeaderMap,
    body: Vec<u8>,
}

/// 在一条 h2c 连接上依次发起多个请求（先全部发出，再依次收）。
async fn h2c_requests(addr: &str, requests: Vec<(&str, &str, Vec<u8>)>) -> Vec<Reply> {
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut client, connection) = h2::client::handshake(tcp).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = connection.await;
    });
    let mut pending = Vec::new();
    for (method, path, body) in requests {
        let request = Request::builder()
            .method(method)
            .uri(format!("http://{addr}{path}"))
            .body(())
            .unwrap();
        let (response, mut send) = client.send_request(request, body.is_empty()).unwrap();
        if !body.is_empty() {
            send.send_data(Bytes::from(body), true).unwrap();
        }
        pending.push((response, send));
    }
    let mut out = Vec::new();
    for (response, _send) in pending {
        let response = response.await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let mut recv = response.into_body();
        let mut body = Vec::new();
        while let Some(chunk) = recv.data().await {
            body.extend_from_slice(&chunk.unwrap());
        }
        out.push(Reply {
            status,
            headers,
            body,
        });
    }
    drop(client);
    let _ = driver.await;
    out
}

fn h2c(addr: &str, method: &str, path: &str, body: Vec<u8>) -> Reply {
    runtime()
        .block_on(h2c_requests(addr, vec![(method, path, body)]))
        .remove(0)
}

fn routes() -> Arc<RouteRegistry> {
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "GET",
        "/hello",
        Arc::new(|_req: &nebula::net::http::http_types::HttpRequest| HttpResponse::text("h2-hello")),
    );
    routes.register(
        "POST",
        "/echo",
        Arc::new(|req: &nebula::net::http::http_types::HttpRequest| {
            HttpResponse::text(String::from_utf8_lossy(&req.body).to_string())
        }),
    );
    routes
}

#[test]
fn h2c_prior_knowledge_get() {
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, routes());
    srv.start().unwrap();
    wait_ready(&addr);

    let reply = h2c(&addr, "GET", "/hello", Vec::new());
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, b"h2-hello");
    assert_eq!(
        reply
            .headers
            .get("content-type")
            .map(|v| v.to_str().unwrap()),
        Some("text/plain; charset=utf-8")
    );
    srv.close();
}

#[test]
fn h2c_post_body_is_forwarded() {
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, routes());
    srv.start().unwrap();
    wait_ready(&addr);

    let reply = h2c(
        &addr,
        "POST",
        "/echo",
        b"HTTP/2 \xe4\xb8\x8a\xe4\xbc\xa0".to_vec(),
    );
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(String::from_utf8_lossy(&reply.body), "HTTP/2 上传");
    srv.close();
}

#[test]
fn h2c_unknown_path_is_404() {
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, routes());
    srv.start().unwrap();
    wait_ready(&addr);

    let reply = h2c(&addr, "GET", "/missing", Vec::new());
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    srv.close();
}

#[test]
fn h2c_multiplexes_concurrent_streams() {
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, routes());
    srv.start().unwrap();
    wait_ready(&addr);

    let replies = runtime().block_on(h2c_requests(
        &addr,
        vec![
            ("GET", "/hello", Vec::new()),
            ("POST", "/echo", b"second".to_vec()),
            ("GET", "/hello", Vec::new()),
        ],
    ));
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0].body, b"h2-hello");
    assert_eq!(replies[1].body, b"second");
    assert_eq!(replies[2].body, b"h2-hello");
    srv.close();
}

#[test]
fn h2_health_endpoint_over_tls_alpn() {
    nebula::init();
    let dir = temp_dir("tls");
    let CertifiedKey { cert, key_pair } =
        generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();

    let port = free_port();
    let src = format!(
        "tls:$创建服务器 127.0.0.1:{port}$\ncert:$tls.加载证书 {} {}$\nproto:$tls.设置协议 TLS1.2 TLS1.3$\nstart:$tls.启动$\n%cert%|%proto%|%start%\n",
        cert_path.to_string_lossy().replace('\\', "/"),
        key_path.to_string_lossy().replace('\\', "/")
    );
    let dic = NebulaDic::from_text("tls_h2.n", &src);
    let out = dic_run(&dic, "main");
    assert!(out.contains("|true|true"), "TLS 服务器未启动：{out}");
    let addr = format!("127.0.0.1:{port}");
    wait_ready(&addr);

    let reply = runtime().block_on(async move {
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        let der =
            tokio_rustls::rustls::pki_types::CertificateDer::from_pem_file(&cert_path).unwrap();
        roots.add(der).unwrap();
        let mut config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let tcp = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let tls = connector.connect(name, tcp).await.unwrap();
        assert_eq!(
            tls.get_ref().1.alpn_protocol(),
            Some(&b"h2"[..]),
            "TLS ALPN 未协商 h2"
        );
        let (mut client, connection) = h2::client::handshake(tls).await.unwrap();
        let driver = tokio::spawn(async move {
            let _ = connection.await;
        });
        let request = Request::builder()
            .method("GET")
            .uri(format!("https://{addr}/healthz"))
            .body(())
            .unwrap();
        let (response, _send) = client.send_request(request, true).unwrap();
        let response = response.await.unwrap();
        let status = response.status();
        let mut recv = response.into_body();
        let mut body = Vec::new();
        while let Some(chunk) = recv.data().await {
            body.extend_from_slice(&chunk.unwrap());
        }
        drop(client);
        drop(driver);
        (status, body)
    });
    assert_eq!(reply.0, StatusCode::OK);
    assert_eq!(reply.1, b"ok\n");
    let _ = std::fs::remove_dir_all(&dir);
}
