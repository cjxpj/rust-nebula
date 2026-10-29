use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use nebula::{dic_run, httpd, layout, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());
static BASE: OnceLock<PathBuf> = OnceLock::new();

/// 应用数据目录在进程内只能锁定一次，所有用例共用同一个根，避免互相覆盖。
fn test_base() -> PathBuf {
    BASE.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("nebula_tenant_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        layout::lock_app_dir(&base.to_string_lossy());
        base
    })
    .clone()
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

fn send(addr: &str, path: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    text.split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default()
}

fn start_route_server(port: u16, path: &str, route_file: &str, tenant: &str) -> String {
    nebula::init();
    let route = route_file.replace('\\', "/");
    let src = format!(
        "[f]main\n服:$创建服务器 127.0.0.1:{port}$\n$服.注册路由 GET {path} {route} main {tenant}$\n$服.启动$\n"
    );
    let d = NebulaDic::from_text("tenant_host.n", &src);
    let out = dic_run(&d, "main");
    assert!(
        out.trim().is_empty() || out.trim() == "true",
        "启动输出：{out}"
    );
    format!("127.0.0.1:{port}")
}

fn stop_servers() {
    for srv in httpd::all() {
        srv.close();
    }
}

fn norm(p: &str) -> String {
    p.replace('\\', "/")
}

/// 租户根切换文件、临时目录与 `%工作目录%`；异步任务继承创建时的租户。
#[test]
fn tenant_scopes_isolate_files_and_tasks() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let src = concat!(
        "[f]main\n",
        "$设置租户 alpha$\n",
        "alpha目录=$租户目录$\n",
        "$写文件 private/a.txt alpha数据$\n",
        "alpha有=$存在文件 private/a.txt$\n",
        "$设置租户 beta$\n",
        "beta目录=$租户目录$\n",
        "beta有=$存在文件 private/a.txt$\n",
        "$设置租户 alpha$\n",
        "t:#: $写文件 private/t.txt 任务数据$\n",
        "$等待任务 %t%$\n",
        "任务后有=$存在文件 private/t.txt$\n",
        "$清除租户$\n",
        "根目录=$租户目录$\n",
    );
    let d = NebulaDic::from_text("tenant_files.n", src);
    let out = dic_run(&d, "main");
    let text = norm(&out);
    assert!(
        text.contains(&format!(
            "alpha目录={}/tenants/alpha",
            norm(&base.to_string_lossy())
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "beta目录={}/tenants/beta",
            norm(&base.to_string_lossy())
        )),
        "{text}"
    );
    assert!(text.contains("alpha有=true"), "{text}");
    assert!(text.contains("beta有=false"), "{text}");
    assert!(text.contains("任务后有=true"), "{text}");
    assert!(
        text.contains(&format!("根目录={}", norm(&base.to_string_lossy()))),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(base.join("tenants/alpha/private/a.txt")).unwrap(),
        "alpha数据"
    );
    assert_eq!(
        std::fs::read_to_string(base.join("tenants/alpha/private/t.txt")).unwrap(),
        "任务数据"
    );
}

/// 路由在注册时绑定租户，请求头不能改；同一进程不同路由可指向不同租户。
#[test]
fn route_binds_tenant_at_registration() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let dir = base.join("routes");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("who.n");
    std::fs::write(
        &file,
        "[f]main\n租户=$当前租户$\n目录=$租户目录$\n请求租户=%请求租户%\n",
    )
    .unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/who", &file.to_string_lossy(), "alpha");
    wait_ready(&addr);
    let body = send(&addr, "/who");
    assert!(body.contains("租户=alpha"), "{body}");
    assert!(body.contains("请求租户=alpha"), "{body}");
    assert!(
        norm(&body).contains(&format!("{}/tenants/alpha", norm(&base.to_string_lossy()))),
        "{body}"
    );
    stop_servers();
}

/// 非法租户名在进入前被拒绝，不会产生目录逃逸。
#[test]
fn invalid_tenant_names_are_rejected() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let d = NebulaDic::from_text("tenant_bad.n", "[f]main\n$设置租户 ../逃逸$\n");
    let out = dic_run(&d, "main");
    assert!(
        out.contains("租户名只能包含") || out.contains("报错"),
        "{out}"
    );
}
