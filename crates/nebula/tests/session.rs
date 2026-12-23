use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::net::http::http_types::HttpRequest;
use nebula::net::http as httpd;
use nebula::net::http::session;
use nebula::net::webdic;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_session_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn req(method: &str, path: &str, headers: HashMap<String, String>) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        params: Default::default(),
        query: Default::default(),
        headers,
        body: Vec::new(),
        remote_addr: "127.0.0.1".to_string(),
    }
}

fn cookie_value(out: &webdic::CloudOutput, name: &str) -> Option<String> {
    out.headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .find_map(|(_, v)| {
            let first = v.split(';').next()?.trim();
            let (k, val) = first.split_once('=')?;
            (k == name).then(|| val.to_string())
        })
}

fn run_web(src: &str, headers: HashMap<String, String>) -> webdic::CloudOutput {
    webdic::serve_content("t.n", ".n", src, ".", "main", &req("GET", "/", headers))
        .expect("执行网页词库失败")
}

#[test]
fn signed_session_roundtrip_and_tamper() {
    let _g = serial();
    nebula::init();
    let out = run_web(
        "\n[f]main\n$设置会话 nebula_session alice 120$\n设置完成\n",
        HashMap::new(),
    );
    let token = cookie_value(&out, "nebula_session").expect("缺少会话 Cookie");
    assert!(!token.is_empty());

    let mut headers = HashMap::new();
    headers.insert("cookie".to_string(), format!("nebula_session={token}"));
    let out = run_web("\n[f]main\n$读取会话$\n", headers);
    assert_eq!(out.body, "alice");

    let mut headers = HashMap::new();
    headers.insert("cookie".to_string(), format!("nebula_session={token}x"));
    let out = run_web("\n[f]main\n$读取会话$\n", headers);
    assert_eq!(out.body, "");
}

#[test]
fn login_failures_lock_by_ip_and_account() {
    let _g = serial();
    nebula::init();
    let mut headers = HashMap::new();
    headers.insert("x-test".to_string(), "1".to_string());
    let mut request = req("GET", "/", headers);
    request.remote_addr = "10.9.8.7".to_string();
    let out = webdic::serve_content(
        "t.n",
        ".n",
        "\n[f]main\n$登录检查 审计用户 3$\n允许\n",
        ".",
        "main",
        &request,
    )
    .unwrap();
    assert_eq!(out.body.trim(), "允许");

    for _ in 0..3 {
        let out = webdic::serve_content(
            "t.n",
            ".n",
            "\n[f]main\n$登录失败 审计用户 3$\n",
            ".",
            "main",
            &request,
        )
        .unwrap();
        assert!(!out.body.trim().is_empty());
    }
    let out = webdic::serve_content(
        "t.n",
        ".n",
        "\n[f]main\n$登录检查 审计用户 3$\n",
        ".",
        "main",
        &request,
    )
    .unwrap();
    assert!(out.body.contains("秒后重试"), "{}", out.body);

    let out = webdic::serve_content(
        "t.n",
        ".n",
        "\n[f]main\n$登录成功 审计用户$\n$登录检查 审计用户 3$\n",
        ".",
        "main",
        &request,
    )
    .unwrap();
    assert_eq!(out.body.trim(), "");
}

#[test]
fn deleting_session_expires_cookie() {
    let _g = serial();
    nebula::init();
    let out = run_web("\n[f]main\n$删除会话$\nok\n", HashMap::new());
    let line = out
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v.clone())
        .expect("缺少删除 Cookie");
    assert!(line.contains("nebula_session=;"));
    assert!(line.contains("Max-Age=-1"), "{line}");
    assert!(line.contains("HttpOnly"), "{line}");
}

#[test]
fn csrf_guard_requires_matching_token_when_cookie_present() {
    let _g = serial();
    nebula::init();
    let token = session::new_csrf_token();
    let signed = session::csrf_cookie_value(&token).unwrap();

    let mut headers = HashMap::new();
    headers.insert("cookie".to_string(), format!("__csrf={signed}"));
    let post = req("POST", "/save", headers.clone());
    httpd::set_request_info(httpd::ServerRequestInfo {
        url_path: "/save".to_string(),
        method: "POST".to_string(),
        query: HashMap::new(),
        remote_addr: "127.0.0.1".to_string(),
    });
    httpd::set_request_headers(&headers);
    let resp = session::csrf_guard(&post).expect("缺少 token 应拒绝");
    assert_eq!(resp.status, 403);
    assert!(String::from_utf8_lossy(&resp.body).contains("CSRF 校验失败"));

    headers.insert("x-csrf-token".to_string(), token.clone());
    httpd::set_request_headers(&headers);
    assert!(session::csrf_guard(&post).is_none());

    let mut bearer = HashMap::new();
    bearer.insert("cookie".to_string(), format!("__csrf={signed}"));
    bearer.insert("authorization".to_string(), "Bearer abc".to_string());
    httpd::set_request_headers(&bearer);
    let bearer_req = req("POST", "/save", bearer);
    assert!(session::csrf_guard(&bearer_req).is_none());

    let mut session_only = HashMap::new();
    session_only.insert("cookie".to_string(), "nebula_session=abc".to_string());
    httpd::set_request_info(httpd::ServerRequestInfo {
        url_path: "/save".to_string(),
        method: "POST".to_string(),
        query: HashMap::new(),
        remote_addr: "127.0.0.1".to_string(),
    });
    httpd::set_request_headers(&session_only);
    let session_req = req("POST", "/save", session_only);
    let resp = session::csrf_guard(&session_req).expect("已登录但无 CSRF Cookie 应拒绝");
    assert_eq!(resp.status, 403);
    assert!(String::from_utf8_lossy(&resp.body).contains("缺少 __csrf"));
}

#[test]
fn cookie_builder_rejects_insecure_samesite_none() {
    let _g = serial();
    nebula::init();
    httpd::set_request_info(httpd::ServerRequestInfo {
        url_path: "/".to_string(),
        method: "GET".to_string(),
        query: HashMap::new(),
        remote_addr: "127.0.0.1".to_string(),
    });
    let err = httpd::push_cookie("甲", "1", 0, "/", true, "None", false).unwrap_err();
    assert!(err.contains("SameSite=None"), "{err}");
    let err = httpd::push_cookie("甲", "a\u{0}b", 0, "/", true, "Lax", false).unwrap_err();
    assert!(err.contains("控制字符"), "{err}");
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn talk(port: u16, request: &str) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("连接失败");
    sock.write_all(request.as_bytes()).unwrap();
    let mut raw = String::new();
    sock.read_to_string(&mut raw).unwrap();
    raw
}

fn response_body(raw: &str) -> &str {
    raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")
}

#[test]
fn csrf_guard_is_enforced_over_http() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("http");
    let old = std::env::current_dir().unwrap();
    std::env::set_current_dir(&base).unwrap();
    nebula::base::paths::set_app_dir_force(&base.to_string_lossy());
    std::fs::write(
        "router.n",
        "\n.*\n$设置头部 Content-Type text/plain$\n$CSRF令牌$\n",
    )
    .unwrap();

    let port = free_port();
    let srv = httpd::create(&format!("127.0.0.1:{port}"), httpd::routes());
    srv.set_router_dic(Some("router.n".to_string()));
    srv.start().expect("服务器启动失败");

    let get = talk(
        port,
        &format!("GET /token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    );
    assert!(get.starts_with("HTTP/1.1 200"), "{get}");
    let token = response_body(&get).trim().to_string();
    assert!(!token.is_empty(), "{get}");
    let set_cookie = get
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("set-cookie: __csrf="))
        .expect("缺少 __csrf Cookie");
    let cookie = set_cookie
        .split_once(':')
        .unwrap()
        .1
        .trim()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let post = |extra: &str| {
        format!(
            "POST /save HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\nContent-Length: 0\r\n{extra}\r\n"
        )
    };
    let blocked = talk(port, &post(""));
    assert!(blocked.starts_with("HTTP/1.1 403"), "{blocked}");
    assert!(blocked.contains("CSRF 校验失败"), "{blocked}");

    let ok = talk(port, &post(&format!("X-CSRF-Token: {token}\r\n")));
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert_eq!(response_body(&ok).trim(), token);

    let bearer = talk(
        port,
        &format!("POST /save HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAuthorization: Bearer abc\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"),
    );
    assert!(bearer.starts_with("HTTP/1.1 200"), "{bearer}");

    srv.close();
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}
