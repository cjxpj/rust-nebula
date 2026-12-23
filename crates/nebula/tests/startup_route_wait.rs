//! 启动期路由等待：服务器在 `[f]初始化` 里就已监听，而路由要等各库
//! `[广播函数]服务器启动` 里编译完词库才注册。词库编译慢时先打开的 WebUI
//! 必须等到路由注册完成再分发，而不是直接拿到 404。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nebula::runtime::dict::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_startup_route_{}_{}_{}",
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

fn wait_listen(addr: &str) {
    for _ in 0..200 {
        if TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("服务器未就绪：{addr}");
}

fn get(addr: &str, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let raw = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    s.write_all(raw.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

/// 搭一个「慢库」：启动广播里先延迟再注册路由，模拟词库编译 / 初始化期间的空档。
fn setup(tag: &str) -> (PathBuf, String) {
    nebula::init();
    nebula::runtime::dict::runner::clear_lib_init_done();

    let base = temp_dir(tag);
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    let lib: &Path = &pkg.join("慢库");
    std::fs::create_dir_all(lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 慢库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[广播函数]服务器启动 服务器\n$延迟 600$\n$服务器.注册路由 GET /慢 %库目录%/页面.n 页面$\n",
    )
    .unwrap();
    std::fs::write(lib.join("页面.n"), "[函数]页面\n准备好了\n").unwrap();

    let port = free_port();
    let start = app.join("start.n");
    std::fs::write(
        &start,
        format!(
            "*:$引入 慢库$\n\n[f]初始化\n服务器:$创建服务器 127.0.0.1:{port}$\n$服务器.启动$\n\n[f]main\n广播 $服务器启动 %服务器%$\n"
        ),
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");
    (base, format!("127.0.0.1:{port}"))
}

fn teardown(base: PathBuf) {
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// 启动广播还没注册完路由时到达的请求要等注册完成后正常返回，而不是 404。
#[test]
fn request_waits_for_startup_route_before_dispatch() {
    let _g = serial();
    let (base, addr) = setup("wait");
    wait_listen(&addr);

    let t0 = Instant::now();
    let (status, body) = get(&addr, "/慢");
    assert_eq!(status, 200, "启动期请求应等到路由注册完成：{body}");
    assert_eq!(body.trim(), "准备好了");
    assert!(
        t0.elapsed() >= Duration::from_millis(400),
        "请求应等过注册前的延迟，实际 {:?}",
        t0.elapsed()
    );

    // 启动广播全部结束后，未注册的路径按真实结果 404，不再等待。
    let t1 = Instant::now();
    let (status, _) = get(&addr, "/不存在");
    assert_eq!(status, 404);
    assert!(
        t1.elapsed() < Duration::from_secs(2),
        "启动结束后不应再等待，实际 {:?}",
        t1.elapsed()
    );

    teardown(base);
}

/// 启动等待上限按「进入启动窗口的时刻」全局收口，不会随每次请求重新计时：
/// 常驻 / 阻塞的启动广播处理器让 pending 长期为真时，未注册路径不应每次等满窗口。
#[test]
fn startup_wait_deadline_is_global_and_fixed() {
    let _g = serial();
    nebula::runtime::core::value::set_global_var(
        "STARTUP_ROUTE_WAIT_MS",
        nebula::runtime::core::value::Value::Str("50".to_string()),
    );
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::state::broadcast::begin_startup_phase();
    let deadline = nebula::runtime::state::broadcast::startup_wait_deadline().expect("启动窗口内应存在截止时间");

    std::thread::sleep(Duration::from_millis(60));
    assert!(Instant::now() > deadline, "截止时间应已过期");
    assert_eq!(
        nebula::runtime::state::broadcast::startup_wait_deadline(),
        Some(deadline),
        "再次读取不能把截止时间往后推"
    );

    nebula::runtime::state::broadcast::clear();
    assert!(
        nebula::runtime::state::broadcast::startup_wait_deadline().is_none(),
        "离开启动窗口后不应再等待"
    );
    nebula::runtime::core::value::set_global_var(
        "STARTUP_ROUTE_WAIT_MS",
        nebula::runtime::core::value::Value::Str(String::new()),
    );
}
