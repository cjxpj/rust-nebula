use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::Duration;

use nebula::{dic_run, NebulaDic};
use nebula::net::http as httpd;

static SERIAL: Mutex<()> = Mutex::new(());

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

fn start_route_server(port: u16, path: &str, route_file: &str) -> String {
    nebula::init();
    let route = route_file.replace('\\', "/");
    let src = format!(
        "[f]main\n服:$创建服务器 127.0.0.1:{port}$\n$服.注册路由 GET {path} {route}$\n$服.启动$\n"
    );
    let d = NebulaDic::from_text("hot_reload_host.n", &src);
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

/// 路由词库在每次请求时按内容重新加载：改文件后无需重启即可生效。
#[test]
fn route_dictionary_reloads_without_restart() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("nebula_hot_reload_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("route.n");
    std::fs::write(&file, "[f]main\n版本一\n").unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/hot", &file.to_string_lossy());
    wait_ready(&addr);
    assert!(send(&addr, "/hot").contains("版本一"));

    std::fs::write(&file, "[f]main\n版本二\n").unwrap();
    assert!(send(&addr, "/hot").contains("版本二"));

    stop_servers();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 正在执行的请求继续使用旧快照，新请求看到新版本：切换点是请求边界，不打断在飞请求。
#[test]
fn in_flight_request_keeps_old_snapshot() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("nebula_hot_reload_slow_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("route.n");
    std::fs::write(&file, "[f]main\n$延迟 300$\n旧版本\n").unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/slow", &file.to_string_lossy());
    wait_ready(&addr);

    let first_addr = addr.clone();
    let first = std::thread::spawn(move || send(&first_addr, "/slow"));
    std::thread::sleep(Duration::from_millis(80));
    std::fs::write(&file, "[f]main\n新版本\n").unwrap();
    let second = send(&addr, "/slow");
    assert!(second.contains("新版本"), "新请求应看到新版本：{second}");
    let first = first.join().unwrap();
    assert!(first.contains("旧版本"), "在飞请求应保持旧快照：{first}");

    stop_servers();
    let _ = std::fs::remove_dir_all(&dir);
}
