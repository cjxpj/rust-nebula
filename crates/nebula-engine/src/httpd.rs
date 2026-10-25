//! HTTP 服务器基座：监听、连接处理、路由分派、WebSocket 升级、网页词库与静态回退。
//!
//! **服务器实例不自行启动**，而是由「启动词库」通过
//! `$创建服务器$` + `$服务器.设置路由词库$` + `$服务器.启动$` 创建并启动。
//! 本模块提供底层能力与实例注册表；服务器族内置函数（`创建服务器` 等）由
//! `crate::builtins::server` 注册，路由表为进程级全局（`routes()`）。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::plugin::{HttpRequest, HttpResponse, RouteRegistry};
use crate::ws;

/// 请求体上限：超过直接返回 413，避免恶意 `Content-Length` 打满内存。
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// 单个连接的读写超时：防止 Slowloris（长时间不发完请求头 / 请求体）。
const CONN_TIMEOUT: Duration = Duration::from_secs(30);

/// 一个 HTTP 服务器实例。
pub struct HttpServer {
    addr: String,
    routes: Arc<RouteRegistry>,
    router_dic: Mutex<Option<String>>,
    /// 路由词库的序列化编译产物（`$编译词库$` / `创建服务器` 第二参数），优先级高于 `router_dic`。
    router_compiled: Mutex<Option<Vec<u8>>>,
    web_root: Mutex<Option<String>>,
    vars: Mutex<HashMap<String, String>>,
    running: AtomicBool,
    core: AtomicBool,
}

impl HttpServer {
    /// 监听地址（如 `127.0.0.1:8080`）。
    pub fn addr(&self) -> String {
        self.addr.clone()
    }

    /// 设置路由词库（路径相对工作目录，如 `private/system/router.n`）。
    pub fn set_router_dic(&self, path: Option<String>) {
        *self.router_dic.lock().unwrap() = path;
        // 路径模式下清空编译数据，避免两种来源并存。
        *self.router_compiled.lock().unwrap() = None;
    }

    /// 当前路由词库路径。
    pub fn router_dic(&self) -> Option<String> {
        self.router_dic.lock().unwrap().clone()
    }

    /// 设置路由词库的编译数据，并清空路径来源。
    pub fn set_router_compiled(&self, data: Option<Vec<u8>>) {
        *self.router_compiled.lock().unwrap() = data;
        *self.router_dic.lock().unwrap() = None;
    }

    /// 当前路由词库的编译数据。
    pub fn router_compiled(&self) -> Option<Vec<u8>> {
        self.router_compiled.lock().unwrap().clone()
    }

    /// 设置网站根目录。
    pub fn set_web_root(&self, path: String) {
        *self.web_root.lock().unwrap() = Some(path);
    }

    /// 网站根目录。
    pub fn web_root(&self) -> Option<String> {
        self.web_root.lock().unwrap().clone()
    }

    /// 设置服务器变量。
    pub fn set_var(&self, k: &str, v: &str) {
        self.vars
            .lock()
            .unwrap()
            .insert(k.to_string(), v.to_string());
    }

    /// 读取服务器变量。
    pub fn var(&self, k: &str) -> Option<String> {
        self.vars.lock().unwrap().get(k).cloned()
    }

    /// 是否正在监听。
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// 标记为核心服务器。
    pub fn mark_core(&self) {
        self.core.store(true, Ordering::SeqCst);
        set_core(&self.addr);
    }

    /// 是否核心服务器。
    pub fn is_core(&self) -> bool {
        self.core.load(Ordering::SeqCst)
    }

    /// 启动监听（幂等）。返回错误文本。
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        if self.is_running() {
            return Ok(());
        }
        let listener =
            TcpListener::bind(&self.addr).map_err(|e| format!("监听失败 {}：{}", self.addr, e))?;
        self.running.store(true, Ordering::SeqCst);
        let me = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                if !me.is_running() {
                    break;
                }
                if let Ok(s) = stream {
                    let me2 = me.clone();
                    thread::spawn(move || {
                        let _ = handle_conn(s, me2);
                    });
                }
            }
        });
        Ok(())
    }

    /// 关闭监听。
    pub fn close(&self) {
        self.running.store(false, Ordering::SeqCst);
        // 通过一次自连接唤醒 accept 循环，使其退出。
        let _ = TcpStream::connect(&self.addr);
    }
}

/// 请求信息（供内置函数读取当前请求上下文）。
#[derive(Clone, Default)]
pub struct ServerRequestInfo {
    pub url_path: String,
    pub method: String,
    pub query: HashMap<String, String>,
    pub remote_addr: String,
}

thread_local! {
    static CURRENT_REQ: std::cell::RefCell<Option<ServerRequestInfo>> = const { std::cell::RefCell::new(None) };
    static RESP_HEADERS: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
    static RESP_STATUS: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
    /// 原始响应体（字节级）：由 `$输出文件$` 等写入，写响应时优先于词库文本输出。
    static RESP_BODY: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// 设置当前线程的请求上下文（处理请求前调用）。
pub fn set_request_info(info: ServerRequestInfo) {
    CURRENT_REQ.with(|c| *c.borrow_mut() = Some(info));
    RESP_HEADERS.with(|h| h.borrow_mut().clear());
    RESP_STATUS.with(|s| s.set(0));
    RESP_BODY.with(|b| *b.borrow_mut() = None);
}

/// 读取当前请求上下文。
pub fn request_info() -> Option<ServerRequestInfo> {
    CURRENT_REQ.with(|c| c.borrow().clone())
}

/// 记录一条响应头。
pub fn set_response_header(k: &str, v: &str) {
    RESP_HEADERS.with(|h| h.borrow_mut().insert(k.trim().to_string(), v.to_string()));
}

/// 取走已记录的响应头。
pub fn take_response_headers() -> HashMap<String, String> {
    RESP_HEADERS.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

/// 记录响应状态。
pub fn set_response_status(code: u16) {
    RESP_STATUS.with(|s| s.set(code));
}

/// 取走响应状态（0 表示未设置）。
pub fn take_response_status() -> u16 {
    RESP_STATUS.with(|s| s.replace(0))
}

/// 记录原始响应体（字节级）。供 `$输出文件$` 等直出二进制内容。
pub fn set_response_body(body: Vec<u8>) {
    RESP_BODY.with(|b| *b.borrow_mut() = Some(body));
}

/// 取走已记录的原始响应体（`None` 表示未设置）。
pub fn take_response_body() -> Option<Vec<u8>> {
    RESP_BODY.with(|b| b.borrow_mut().take())
}

// ---------------- 跨域（CORS） ----------------
//
// 控制面板 / 词库服务器按「跨域」开关在响应上补 CORS 头，
// 并对 `OPTIONS` 预检直接返回。Rust 侧收敛为一个全局开关，由控制面板启动时按
// `[管理面板] 跨域` 配置调用 [`set_cors`] 设置。

static CORS_ENABLED: AtomicBool = AtomicBool::new(false);

/// 设置全局 CORS 开关（由控制面板按配置 / 服务器 `设置跨域` 调用）。
pub fn set_cors(enabled: bool) {
    CORS_ENABLED.store(enabled, Ordering::SeqCst);
}

/// 当前是否启用 CORS。
pub fn cors_enabled() -> bool {
    CORS_ENABLED.load(Ordering::SeqCst)
}

// ---------------- 请求体 / 表单字段 ----------------
//
// 由请求体派生的 POST 数据：把请求体（urlencoded / JSON）
// 解析成表单字段，供**非路由链路**的 `$POST$` 读取（路由链路已由 `webdic` 的请求级 POST 覆盖）。

thread_local! {
    static REQ_BODY: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static REQ_FORM: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
}

/// 记录当前请求的原始请求体并解析出表单字段（处理请求前调用）。
pub fn set_request_body(body: Vec<u8>) {
    let form = parse_body_form(&body);
    REQ_BODY.with(|b| *b.borrow_mut() = body);
    REQ_FORM.with(|f| *f.borrow_mut() = form);
}

/// 当前请求的原始请求体（无则空）。
pub fn request_body() -> Vec<u8> {
    REQ_BODY.with(|b| b.borrow().clone())
}

/// 当前请求解析出的表单字段（无则空表）。
pub fn request_form() -> HashMap<String, String> {
    REQ_FORM.with(|f| f.borrow().clone())
}

/// 取单个表单字段（供 `$POST key$` 使用）。
pub fn request_form_get(key: &str) -> Option<String> {
    REQ_FORM.with(|f| f.borrow().get(key).cloned())
}

/// 解析请求体为表单字段：`application/json` 取顶层标量字段，其余按 urlencoded 解析。
fn parse_body_form(body: &[u8]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if body.is_empty() {
        return m;
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(trimmed)
        {
            for (k, v) in o {
                let s = match v {
                    serde_json::Value::String(s) => s,
                    serde_json::Value::Null => continue,
                    other => other.to_string(),
                };
                m.insert(k, s);
            }
            return m;
        }
    }
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        m.insert(url_decode_body(k), url_decode_body(v));
    }
    m
}

/// urlencoded 解码（`+` 视作空格，`%xx` 解码）。
fn url_decode_body(s: &str) -> String {
    percent_encoding::percent_decode_str(&s.replace('+', " "))
        .decode_utf8_lossy()
        .to_string()
}

// ---------------- WebSocket 共享写句柄 ----------------

/// WS 连接的共享写句柄：底层是同一 TCP 套接字的克隆 + 互斥锁，
/// 允许从**连接读取线程之外**（如广播订阅者）安全地发送文本 / 心跳 / 关闭帧。
#[derive(Clone)]
pub struct WsWriter {
    stream: Arc<Mutex<TcpStream>>,
}

impl WsWriter {
    fn new(stream: TcpStream) -> WsWriter {
        WsWriter {
            stream: Arc::new(Mutex::new(stream)),
        }
    }

    /// 发送文本帧。
    pub fn send_text(&self, s: &str) -> std::io::Result<()> {
        self.frame(0x1, s.as_bytes())
    }

    /// 发送二进制帧。
    pub fn send_binary(&self, data: &[u8]) -> std::io::Result<()> {
        self.frame(0x2, data)
    }

    /// 发送 Pong 帧（payload 通常回显 Ping）。
    pub fn send_pong(&self, payload: &[u8]) -> std::io::Result<()> {
        self.frame(0xA, payload)
    }

    /// 发送 Ping 帧。
    pub fn send_ping(&self) -> std::io::Result<()> {
        self.frame(0x9, &[])
    }

    /// 发送关闭帧。
    pub fn send_close(&self) -> std::io::Result<()> {
        self.frame(0x8, &[])
    }

    /// 关闭底层连接（使读取线程收到 EOF/错误后退出）。
    pub fn shutdown(&self) {
        if let Ok(s) = self.stream.lock() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    fn frame(&self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut s = self.stream.lock().unwrap();
        write_ws_frame(&mut s, opcode, payload)
    }
}

/// 写入一个 WS 帧（服务端→客户端不掩码），与 `ws::WsConn` 的编码保持一致。
fn write_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        frame.push(len as u8);
    } else if len < 65536 {
        frame.push(126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    stream.write_all(&frame)?;
    stream.flush()
}

thread_local! {
    static WS_WRITER: std::cell::RefCell<Option<WsWriter>> = const { std::cell::RefCell::new(None) };
}

/// 当前线程正在处理的 WS 连接的写句柄（由 HTTP 服务端在调用 WS 处理函数前安装，
/// 处理函数据此把句柄登记进广播表 / 注入词库）。
pub fn current_ws_writer() -> Option<WsWriter> {
    WS_WRITER.with(|w| w.borrow().clone())
}

// ---------------- 快捷登录码 ----------------
//
// 明文由控制面板侧（`opui-server`）在启动时生成并写入（`set_quick_token`），
// 引擎只负责持有内存明文，供打印 `WebUI：…?key=快捷登录码` 时拼接。

static QUICK_TOKEN: OnceLock<Mutex<String>> = OnceLock::new();

fn token_slot() -> &'static Mutex<String> {
    QUICK_TOKEN.get_or_init(|| Mutex::new(String::new()))
}

/// 写入快捷登录码明文（供面板鉴权模块复用同一来源）。
pub fn set_quick_token(token: &str) {
    *token_slot().lock().unwrap() = token.to_string();
}

/// 当前快捷登录码明文（未生成时为空串）。
pub fn quick_token() -> String {
    token_slot().lock().unwrap().clone()
}

// ---------------- 全局路由表 / 面板路径 / 资源释放钩子 ----------------

static ROUTES: OnceLock<Arc<RouteRegistry>> = OnceLock::new();

/// 进程级全局 HTTP 路由表：引擎内置的 `创建服务器` 与各插件注册的路由必须落在同一张表上。
pub fn routes() -> Arc<RouteRegistry> {
    ROUTES
        .get_or_init(|| Arc::new(RouteRegistry::default()))
        .clone()
}

/// 拼接 WebUI 地址：`http://<主机>:<端口><管理面板路径>[?key=快捷登录码]`。
/// 主机为 `0.0.0.0`/`::`/空时替换为 `localhost`；
/// 已生成快捷登录码时拼接 `?key=`，打开链接即登录。
pub fn webui_url(addr: &str, access_path: &str) -> String {
    if addr.is_empty() {
        return String::new();
    }
    let (host, port) = match addr.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.to_string()),
        None => (String::new(), addr.trim_start_matches(':').to_string()),
    };
    let host = if host.is_empty() || host == "0.0.0.0" || host == "::" {
        "localhost".to_string()
    } else {
        host
    };
    let path = if access_path.trim().is_empty() {
        "/"
    } else {
        access_path
    };
    let mut url = format!("http://{}:{}{}", host, port, path);
    let tk = quick_token();
    if !tk.is_empty() {
        url.push_str(&format!("?key={}", tk));
    }
    url
}

static ASSET_RELEASER: OnceLock<Mutex<Option<fn(&str, &str)>>> = OnceLock::new();

fn asset_releaser_slot() -> &'static Mutex<Option<fn(&str, &str)>> {
    ASSET_RELEASER.get_or_init(|| Mutex::new(None))
}

/// 安装内嵌资源释放钩子（插件在启动时注册；供词库函数按需释放模板文件）。
pub fn set_asset_releaser(f: fn(&str, &str)) {
    *asset_releaser_slot().lock().unwrap() = Some(f);
}

/// 按需把内嵌模板释放到 `dest`（未安装钩子时无操作）。
pub fn release_asset(embedded: &str, dest: &str) {
    if let Some(f) = *asset_releaser_slot().lock().unwrap() {
        f(embedded, dest);
    }
}

// ---------------- FRP 隧道应用钩子 ----------------

/// FRP 隧道应用钩子：`(监听地址, 开关, 服务器地址, 令牌, 调试)`。
///
/// 由插件（opui）注册，负责真正的隧道启停；
/// 引擎只提供触发点，不关心具体隧道协议。
pub type FrpApplyHook = Arc<dyn Fn(&str, bool, &str, &str, bool) + Send + Sync>;

static FRP_APPLY_HOOK: OnceLock<Mutex<Option<FrpApplyHook>>> = OnceLock::new();

fn frp_apply_slot() -> &'static Mutex<Option<FrpApplyHook>> {
    FRP_APPLY_HOOK.get_or_init(|| Mutex::new(None))
}

/// 注册 FRP 应用钩子（插件在 `init` 阶段调用；未注册时为无操作）。
pub fn set_frp_apply_hook(hook: FrpApplyHook) {
    *frp_apply_slot().lock().unwrap() = Some(hook);
}

/// 按配置启停某服务器的 FRP 隧道（面板保存/关闭等可调用；未注册钩子时无操作）。
pub fn apply_frp(addr: &str, open: bool, server_addr: &str, token: &str, debug: bool) {
    let hook = frp_apply_slot().lock().unwrap().clone();
    if let Some(h) = hook {
        h(addr, open, server_addr, token, debug);
    }
}

// ---------------- 实例注册表 ----------------

static SERVERS: OnceLock<Mutex<HashMap<String, Arc<HttpServer>>>> = OnceLock::new();
static CORE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn servers() -> &'static Mutex<HashMap<String, Arc<HttpServer>>> {
    SERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn core_slot() -> &'static Mutex<Option<String>> {
    CORE.get_or_init(|| Mutex::new(None))
}

/// 地址归一化：`:8080` 表示监听全部网卡、`8080` 表示纯端口。
/// Rust 的 `TcpListener::bind` 不接受这两种写法，这里统一补成 `0.0.0.0:端口`。
pub fn normalize_addr(addr: &str) -> String {
    let a = addr.trim();
    if a.is_empty() {
        return "0.0.0.0:8080".to_string();
    }
    if let Some(port) = a.strip_prefix(':') {
        return format!("0.0.0.0:{}", port);
    }
    if a.chars().all(|c| c.is_ascii_digit()) {
        return format!("0.0.0.0:{}", a);
    }
    a.to_string()
}

/// 创建一个服务器实例并登记（不监听；需再调用 `start`）。
pub fn create(addr: &str, routes: Arc<RouteRegistry>) -> Arc<HttpServer> {
    let addr = normalize_addr(addr);
    let s = Arc::new(HttpServer {
        addr: addr.clone(),
        routes,
        router_dic: Mutex::new(None),
        router_compiled: Mutex::new(None),
        web_root: Mutex::new(None),
        vars: Mutex::new(HashMap::new()),
        running: AtomicBool::new(false),
        core: AtomicBool::new(false),
    });
    servers()
        .lock()
        .unwrap()
        .insert(addr.to_string(), s.clone());
    s
}

/// 站点根目录（`网站根目录`）：运行时应用目录下的 `public/`。
///
/// 网页词库 / 静态资源的根目录由插件在启动时释放到该目录，
/// 引擎不再持有独立的静态资源目录。
pub fn public_root() -> std::path::PathBuf {
    crate::layout::app_dir_path().join("public")
}

/// 按地址取服务器实例。
pub fn get(addr: &str) -> Option<Arc<HttpServer>> {
    servers().lock().unwrap().get(addr).cloned()
}

/// 标记核心服务器地址。
pub fn set_core(addr: &str) {
    *core_slot().lock().unwrap() = Some(addr.to_string());
}

/// 核心服务器实例。
pub fn core_server() -> Option<Arc<HttpServer>> {
    let a = core_slot().lock().unwrap().clone()?;
    get(&a)
}

/// 已登记的全部服务器。
pub fn all() -> Vec<Arc<HttpServer>> {
    servers().lock().unwrap().values().cloned().collect()
}

// ---------------- 连接处理 ----------------

fn handle_conn(mut stream: TcpStream, server: Arc<HttpServer>) -> std::io::Result<()> {
    // 读写超时：未在限时内发完请求头 / 请求体的连接直接断开。
    let _ = stream.set_read_timeout(Some(CONN_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONN_TIMEOUT));
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break buf.len();
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = find_subslice(&buf, b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > (1 << 20) {
            break buf.len();
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end.min(buf.len())]).to_string();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("").to_string();
    let mut rl = req_line.split(' ');
    let method = rl.next().unwrap_or("GET").to_string();
    let target = rl.next().unwrap_or("/").to_string();

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut content_length = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if k == "content-length" {
                // 非法 / 超限的 Content-Length 直接按 0 处理，由下方统一返回 413。
                content_length = v.parse().unwrap_or(0);
            }
            headers.insert(k, v);
        }
    }

    if content_length > MAX_BODY_BYTES
        || buf.len() > header_end && buf.len() - header_end > MAX_BODY_BYTES
    {
        let mut resp = HttpResponse::not_found();
        resp.status = 413;
        resp.content_type = "text/plain; charset=utf-8".to_string();
        resp.body = b"Request Entity Too Large".to_vec();
        write_response(&mut stream, &resp)?;
        return Ok(());
    }

    let (path, query) = split_target(&target);

    // CORS 预检：启用跨域时直接返回 204（CORS 头由 write_response 统一补）。
    if method.eq_ignore_ascii_case("OPTIONS") && cors_enabled() {
        write_response(
            &mut stream,
            &HttpResponse {
                status: 204,
                content_type: "text/plain; charset=utf-8".to_string(),
                body: Vec::new(),
            },
        )?;
        stream.flush()?;
        return Ok(());
    }

    // WebSocket 升级：交给注册的 WS 路由。
    if ws::is_upgrade(&headers) {
        let Some(handler) = server.routes.find_ws(&path) else {
            write_response(&mut stream, &HttpResponse::not_found())?;
            return Ok(());
        };
        let key = headers
            .get("sec-websocket-key")
            .cloned()
            .unwrap_or_default();
        let req = build_request(&method, &path, query.clone(), headers, Vec::new(), &stream);
        set_request_info(ServerRequestInfo {
            url_path: path.clone(),
            method: method.clone(),
            query: query.clone(),
            remote_addr: req.remote_addr.clone(),
        });
        // 安装共享写句柄（克隆同一 TCP 套接字），供广播订阅者从其它线程写入。
        let writer = match stream.try_clone() {
            Ok(s) => WsWriter::new(s),
            Err(_) => {
                write_response(&mut stream, &HttpResponse::not_found())?;
                return Ok(());
            }
        };
        WS_WRITER.with(|w| *w.borrow_mut() = Some(writer));
        let conn = ws::WsConn::accept(stream, &key)?;
        handler(conn, &req);
        WS_WRITER.with(|w| *w.borrow_mut() = None);
        return Ok(());
    }

    while buf.len() < header_end + content_length {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = if buf.len() > header_end {
        buf[header_end..].to_vec()
    } else {
        Vec::new()
    };

    let req = build_request(&method, &path, query.clone(), headers, body, &stream);
    set_request_info(ServerRequestInfo {
        url_path: path.clone(),
        method: method.clone(),
        query,
        remote_addr: req.remote_addr.clone(),
    });
    // 请求体与解析后的表单字段存入线程局部，供非路由链路的 `$POST$` 读取。
    set_request_body(req.body.clone());

    let resp = match server.routes.find(&method, &path) {
        Some(h) => h(&req),
        // 未命中路由：先走网页词库（含路由词库 router.n），再回退静态资源。
        None => crate::webdic::serve_with_router(
            server.router_dic().as_deref(),
            server.router_compiled().as_deref(),
            &path,
            &req,
        )
        .or_else(|| static_fallback(&path))
        .unwrap_or_else(HttpResponse::not_found),
    };

    // 合并词典侧设置的响应状态与响应头。
    let mut resp = resp;
    let st = take_response_status();
    if st != 0 {
        resp.status = st;
    }
    let hs = take_response_headers();
    if let Some(ct) = hs.get("Content-Type").or_else(|| hs.get("content-type")) {
        resp.content_type = ct.clone();
    }
    // 字节级响应体（`$输出文件$` 等）优先于词库文本输出。
    if let Some(body) = take_response_body() {
        resp.body = body;
    }
    write_response(&mut stream, &resp)?;
    stream.flush()?;
    Ok(())
}

fn build_request(
    method: &str,
    path: &str,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    stream: &TcpStream,
) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        query,
        headers,
        body,
        remote_addr: stream
            .peer_addr()
            .map(|a| a.to_string())
            .unwrap_or_default(),
    }
}

/// 静态回退：站点根目录 `public/<path>`，`/` 映射为 `index.wn`。
fn static_fallback(path: &str) -> Option<HttpResponse> {
    let rel = if path == "/" {
        "index.wn"
    } else {
        path.trim_start_matches('/')
    };
    let base = public_root().to_string_lossy().to_string();
    let (data, mime) = crate::util::serve_static(&base, rel)?;
    Some(HttpResponse {
        status: 200,
        content_type: mime.to_string(),
        body: data,
    })
}

fn split_target(target: &str) -> (String, HashMap<String, String>) {
    let mut query = HashMap::new();
    let (path, q) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    if let Some(q) = q {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                query.insert(k.to_string(), v.to_string());
            }
        }
    }
    (path.to_string(), query)
}

fn write_response(stream: &mut TcpStream, resp: &HttpResponse) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n",
        resp.status,
        reason(resp.status),
        resp.content_type,
        resp.body.len()
    );
    // 跨域：启用时所有响应统一补 CORS 头。
    if cors_enabled() {
        head.push_str("Access-Control-Allow-Origin: *\r\n");
        head.push_str("Access-Control-Allow-Headers: *\r\n");
        head.push_str("Access-Control-Allow-Methods: *\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&resp.body)?;
    Ok(())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        413 => "Payload Too Large",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
