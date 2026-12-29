//! R3 能力策略入口测试：HTTP 路由、请求模板回退、定时任务都继承注册时的作用域。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use nebula::security::capability::{self, Cap, CapLayer, CapMode, CapPolicy, Layer};
use nebula::net::http::http_types::{HttpHandler, HttpRequest, HttpResponse, RouteRegistry};
use nebula::runtime::core::inputs::Args;
use nebula::security::sandbox::{self, Sandbox};
use nebula::net::http as httpd;
use nebula::base::paths as layout;

/// 能力策略与沙箱是进程级状态，测试内部串行，避免互相污染。
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn reset() {
    capability::clear_policy();
    sandbox::set_sandbox(Sandbox::new());
}

fn args(items: &[&str]) -> Args {
    Args::from_strings(items.iter().map(|item| item.to_string()).collect())
}

/// 测试专用数据目录：tasks.json 落在临时目录，不碰仓库与真实安装目录。
fn root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("nebula-cap-http-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        layout::set_app_dir(&dir.to_string_lossy());
        nebula::init();
        dir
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

fn get(addr: &str, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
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

/// 路由处理器：走与内置函数相同的能力守卫后再读文件。
fn read_route(path: PathBuf) -> HttpHandler {
    Arc::new(move |_req: &HttpRequest| {
        let p = path.to_string_lossy().to_string();
        match sandbox::guard_call("读文件", &args(&["读文件", &p])) {
            Ok(()) => HttpResponse::text(std::fs::read_to_string(&p).unwrap_or_default()),
            Err(e) => HttpResponse {
                status: 403,
                content_type: "text/plain; charset=utf-8".to_string(),
                body: e.to_string().into_bytes(),
            },
        }
    })
}

fn write_secret(tag: &str) -> (PathBuf, PathBuf) {
    let base = root().join(tag);
    let _ = std::fs::create_dir_all(base.join("allowed"));
    let secret = base.join("secret.txt");
    std::fs::write(&secret, "TOPSECRET").unwrap();
    let allowed = base.join("allowed").join("ok.txt");
    std::fs::write(&allowed, "ALLOWED-DATA").unwrap();
    (secret, allowed)
}

fn read_policy(base: &Path) -> CapPolicy {
    CapPolicy::new(CapMode::Enforce).with_layer(
        CapLayer::new(Layer::Manifest).allow(Cap::FsRead, &base.join("allowed").to_string_lossy()),
    )
}

struct TestServer {
    addr: String,
    srv: Arc<httpd::HttpServer>,
}

impl TestServer {
    fn new() -> TestServer {
        let addr = format!("127.0.0.1:{}", free_port());
        let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
        srv.start().expect("服务器应能监听");
        wait_ready(&addr);
        TestServer { addr, srv }
    }

    fn routes(&self) -> Arc<RouteRegistry> {
        self.srv.routes()
    }

    fn get(&self, path: &str) -> (u16, String) {
        get(&self.addr, path)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.srv.close();
    }
}

#[test]
fn route_read_outside_grant_is_denied_and_inside_grant_is_allowed() {
    let _guard = lock();
    reset();
    let (secret, allowed) = write_secret("route");
    capability::set_policy(read_policy(&root().join("route")));
    let server = TestServer::new();
    let routes = server.routes();
    routes.register("GET", "/deny", read_route(secret.clone()));
    routes.register("GET", "/allow", read_route(allowed.clone()));

    let (status, body) = server.get("/deny");
    assert_eq!(status, 403, "越权读取必须被拒：{body}");
    assert!(body.contains("权限不足：文件读"), "应返回能力拒绝：{body}");
    assert!(!body.contains("TOPSECRET"), "越权内容不得泄露：{body}");

    let (status, body) = server.get("/allow");
    assert_eq!(status, 200, "授权路径应放行：{body}");
    assert_eq!(body, "ALLOWED-DATA");
    reset();
}

#[test]
fn route_keeps_scope_captured_at_registration() {
    let _guard = lock();
    reset();
    let (secret, _allowed) = write_secret("registered");
    // 全局策略是宽的，注册时的窄作用域必须随路由走到请求线程。
    capability::set_policy(read_policy(&root().join("registered")));
    let server = TestServer::new();
    let routes = server.routes();
    {
        let _narrow = capability::enter_child(CapPolicy::enforce_empty());
        routes.register("GET", "/narrow", read_route(secret.clone()));
    }

    let (status, body) = server.get("/narrow");
    assert_eq!(status, 403, "注册时快照必须跨线程生效：{body}");
    assert!(body.contains("权限不足：文件读"), "{body}");
    assert!(!body.contains("TOPSECRET"), "{body}");
    reset();
}

#[test]
fn scheduled_task_keeps_scope_captured_at_registration() {
    let _guard = lock();
    reset();
    let base = root().join("scheduled");
    let _ = std::fs::create_dir_all(&base);
    let secret = base.join("secret.txt");
    std::fs::write(&secret, "TOPSECRET").unwrap();
    let shown = secret.to_string_lossy().replace('\\', "/");
    let dic = base.join("read.n");
    std::fs::write(&dic, format!("\n[f]main\n结果:$读文件 {shown}$\n%结果%\n")).unwrap();
    let dic_path = dic.to_string_lossy().to_string();
    capability::set_policy(
        CapPolicy::new(CapMode::Enforce)
            .with_layer(CapLayer::new(Layer::Manifest).allow(Cap::FsRead, &base.to_string_lossy())),
    );

    // 宽作用域注册的任务应能读到文件。
    let wide = nebula::runtime::state::runtime_bus::add_task("cap-http-wide", "interval: 3600", &dic_path, "")
        .expect("任务应登记成功");
    let out = nebula::runtime::state::runtime_bus::run_task(&wide).expect("任务应执行");
    assert!(out.contains("TOPSECRET"), "授权任务应读到文件：{out}");
    nebula::runtime::state::runtime_bus::remove_task(&wide).unwrap();

    // 窄作用域注册的任务在触发线程上必须依旧收窄。
    let narrow = {
        let _narrow = capability::enter_child(CapPolicy::enforce_empty());
        nebula::runtime::state::runtime_bus::add_task("cap-http-narrow", "interval: 3600", &dic_path, "")
            .expect("任务应登记成功")
    };
    let out = nebula::runtime::state::runtime_bus::run_task(&narrow).expect("任务应执行");
    assert!(!out.contains("TOPSECRET"), "窄作用域任务不得读到文件：{out}");
    assert!(out.contains("权限不足：文件读"), "应返回能力拒绝：{out}");
    nebula::runtime::state::runtime_bus::remove_task(&narrow).unwrap();
    reset();
}

#[test]
fn net_grants_match_scheme_and_port() {
    let _guard = lock();
    reset();
    capability::set_policy(
        CapPolicy::new(CapMode::Enforce).with_layer(
            CapLayer::new(Layer::Manifest)
                .allow(Cap::NetOut, "https://api.example.com:8443")
                .allow(Cap::NetOut, "*.mirror.example.org:443")
                .allow(Cap::NetListen, "127.0.0.1:8080"),
        ),
    );

    assert!(sandbox::guard_call("访问", &args(&["访问", "https://api.example.com:8443/x"])).is_ok());
    // 协议不匹配。
    let err = sandbox::guard_call("访问", &args(&["访问", "http://api.example.com:8443/x"]))
        .expect_err("协议不匹配必须拒绝");
    assert!(err.to_string().contains("权限不足：网络出"), "{err}");
    // 端口不匹配：省略端口按协议补 443，与声明的 8443 不同。
    assert!(
        sandbox::guard_call("访问", &args(&["访问", "https://api.example.com/x"])).is_err(),
        "默认端口与声明端口不一致必须拒绝"
    );
    assert!(sandbox::guard_call("访问", &args(&["访问", "https://api.example.com:9443/x"])).is_err());
    // 主机通配 + 端口通配仍按各自维度匹配。
    assert!(
        sandbox::guard_call("访问", &args(&["访问", "https://cdn.mirror.example.org/a"])).is_ok()
    );
    assert!(sandbox::guard_call("访问", &args(&["访问", "https://mirror.example.org/a"])).is_ok());
    assert!(sandbox::guard_call("访问", &args(&["访问", "https://mirror.example.org:8443/a"])).is_err());

    // 网络入：只允许绑定 127.0.0.1:8080。
    assert!(sandbox::guard_call("创建服务器", &args(&["创建服务器", "127.0.0.1:8080"])).is_ok());
    let err = sandbox::guard_call("创建服务器", &args(&["创建服务器", "127.0.0.1:9090"]))
        .expect_err("端口不匹配必须拒绝");
    assert!(err.to_string().contains("权限不足：网络入"), "{err}");
    assert!(sandbox::guard_call("创建服务器", &args(&["创建服务器", "0.0.0.0:8080"])).is_err());
    reset();
}

#[test]
fn legacy_mode_ignores_grants_but_keeps_old_behavior() {
    let _guard = lock();
    reset();
    capability::set_policy(CapPolicy::legacy());
    let (secret, _allowed) = write_secret("legacy");
    let server = TestServer::new();
    server
        .routes()
        .register("GET", "/read", read_route(secret.clone()));
    let (status, body) = server.get("/read");
    assert_eq!(status, 200, "Legacy 模式不应拦截：{body}");
    assert!(body.contains("TOPSECRET"), "{body}");
    assert!(sandbox::guard_call("访问", &args(&["访问", "http://example.com/x"])).is_ok());
    assert!(sandbox::guard_call("创建服务器", &args(&["创建服务器", "0.0.0.0:1"])).is_ok());
    reset();
}
