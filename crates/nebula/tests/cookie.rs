use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::net::http::http_types::HttpRequest;
use nebula::net::http as httpd;
use nebula::net::webdic;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_cookie_{}_{}_{}",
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

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn req(path: &str) -> HttpRequest {
    HttpRequest {
        method: "GET".to_string(),
        path: path.to_string(),
        params: Default::default(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
        remote_addr: "127.0.0.1".to_string(),
    }
}

/// 网页词库执行链路：`$设置cookie` 写进 CloudOutput 的 Set-Cookie 头；同名覆盖，参数可选。
#[test]
fn set_cookie_builds_set_cookie_header() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("cloud");
    nebula::base::paths::set_app_dir_force(&base.to_string_lossy());

    let cookies = |src: &str| -> Vec<String> {
        let out = webdic::serve_content("t.n", ".n", src, ".", "main", &req("/login"))
            .expect("执行网页词库失败");
        out.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.clone())
            .collect()
    };

    assert_eq!(
        cookies("\n[f]main\n$设置cookie 会话 abc123$\n登录成功\n"),
        vec!["会话=abc123; Path=/; HttpOnly; SameSite=Lax".to_string()],
        "默认路径 /、HttpOnly、SameSite=Lax"
    );
    assert_eq!(
        cookies("\n[f]main\n$设置cookie 主题 dark 2592000 / true$\nok\n"),
        vec!["主题=dark; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000".to_string()]
    );
    assert_eq!(
        cookies("\n[f]main\n$设置cookie 甲 1$\n$设置cookie 甲 2 86400$\nok\n"),
        vec!["甲=2; Path=/; HttpOnly; SameSite=Lax; Max-Age=86400".to_string()],
        "同名 Cookie 应覆盖"
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// HTTP 链路：`$设置cookie` 记录的 Cookie 实际写进响应头。
#[test]
fn set_cookie_reaches_http_response() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("http");
    let old = std::env::current_dir().unwrap();
    std::fs::create_dir_all(&base).unwrap();
    std::env::set_current_dir(&base).unwrap();
    nebula::base::paths::set_app_dir_force(&base.to_string_lossy());

    std::fs::write("cookie.n", "\n.*\n$设置cookie 会话 abc123 3600$\nok\n").unwrap();

    let port = free_port();
    let srv = httpd::create(&format!("127.0.0.1:{port}"), httpd::routes());
    srv.set_router_dic(Some("cookie.n".to_string()));
    srv.start().expect("服务器启动失败");

    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("连接失败");
    sock.write_all(
        format!("GET /hello HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .unwrap();
    let mut raw = String::new();
    sock.read_to_string(&mut raw).unwrap();
    assert!(
        raw.contains("Set-Cookie: 会话=abc123; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600"),
        "响应缺少 Set-Cookie：{raw}"
    );

    // 网页词库（.wn）执行块里同样可用；上一请求的 Cookie 不应串到这一响应里。
    std::fs::create_dir_all("public").unwrap();
    std::fs::write(
        "public/page.wn",
        "<p>ok</p>\n<?n\n$设置cookie 页面 1 60 / true$\n?>",
    )
    .unwrap();
    srv.set_router_dic(None);
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("连接失败");
    sock.write_all(
        format!("GET /page.wn HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .unwrap();
    let mut raw = String::new();
    sock.read_to_string(&mut raw).unwrap();
    assert!(
        raw.contains("Set-Cookie: 页面=1; Path=/; HttpOnly; SameSite=Lax; Max-Age=60"),
        "网页词库的执行块应能设置 Cookie：{raw}"
    );
    assert!(
        !raw.contains("会话=abc123"),
        "上一个请求的 Cookie 不应残留：{raw}"
    );

    srv.close();
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}
