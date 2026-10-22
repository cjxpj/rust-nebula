//! 云工具客户端代理：控制面板 → 后端 → NebulaCloudTool 的 JSON 协议转发。
//!
//! 后端用 WebSocket 连接云工具服务器端（默认连本机内置服务端），完成登录/断线重连/
//! 心跳保活，并把云函数注入为字典函数供词库直接调用。

use std::collections::HashMap;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value as J};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use nebula_engine::globaldb::{self, SqlParam};
use nebula_engine::{funcs, runtime_bus, ApiRequest, ApiResponse};

use crate::{b, cfg_get_bool, cfg_get_str, err, ok, ok_status, s};

// ===================== 常量 =====================

const AUTH_TABLE: &str = "cloud_tool";
const PING_PERIOD: Duration = Duration::from_secs(25);
const READ_TIMEOUT_MS: u64 = 100;
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

type Ws = Arc<Mutex<WebSocket<MaybeTlsStream<TcpStream>>>>;

/// 后端代理状态。
struct Client {
    conn: Option<Ws>,
    /// 当前连接的底层套接字克隆，用于 stop 时中断阻塞读。
    sock: Option<TcpStream>,
    username: String,
    token: String,
    /// 是否期望保持连接（登录成功 true；登出/主动断开 false）。
    want: bool,
    reconnecting: bool,
    offline_notify: bool,
    max_devices: i64,
    email: String,
    conn_gen: u64,
}

impl Default for Client {
    fn default() -> Self {
        Client {
            conn: None,
            sock: None,
            username: String::new(),
            token: String::new(),
            want: false,
            reconnecting: false,
            offline_notify: true,
            max_devices: 1,
            email: String::new(),
            conn_gen: 0,
        }
    }
}

static CLIENT: OnceLock<Mutex<Client>> = OnceLock::new();
static PENDING: OnceLock<Mutex<HashMap<String, mpsc::Sender<J>>>> = OnceLock::new();
static SEQ: AtomicU64 = AtomicU64::new(1);
/// 已注入的云函数名 -> 注入时连接代次。
static INJECTED: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
/// 云函数完整信息缓存（list_funcs 结果）。
static FUNCS: OnceLock<Mutex<HashMap<String, J>>> = OnceLock::new();
/// 每个连接的停止标志。
static STOP: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
/// 是否正在重连（防并发）。
static RECONNECTING: AtomicBool = AtomicBool::new(false);

fn client() -> &'static Mutex<Client> {
    CLIENT.get_or_init(|| Mutex::new(Client::default()))
}
fn pending() -> &'static Mutex<HashMap<String, mpsc::Sender<J>>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}
fn injected() -> &'static Mutex<HashMap<String, u64>> {
    INJECTED.get_or_init(|| Mutex::new(HashMap::new()))
}
fn funcs_cache() -> &'static Mutex<HashMap<String, J>> {
    FUNCS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn stop_slot() -> &'static Mutex<Option<Arc<AtomicBool>>> {
    STOP.get_or_init(|| Mutex::new(None))
}

// ===================== 地址 =====================

/// 本机内置云工具服务端 WS 地址（默认连自己）。
fn self_addr() -> String {
    let host = "127.0.0.1";
    let port = nebula_engine::httpd::core_server()
        .map(|s| {
            let addr = s.addr();
            addr.rsplit_once(':')
                .map(|(_, p)| p.to_string())
                .unwrap_or_else(|| "8080".to_string())
        })
        .unwrap_or_else(|| "8080".to_string());
    let path = crate::server::config().addr;
    format!("ws://{}:{}{}", host, port, path)
}

fn addr() -> String {
    let a = cfg_get_str("云工具", "连接地址");
    if a.trim().is_empty() {
        self_addr()
    } else {
        a
    }
}

/// 规范为完整 WS 地址并把账号拼到路径末尾。
fn build_url(addr: &str, username: &str) -> String {
    let mut a = addr.trim().to_string();
    if !a.contains("://") {
        a = format!("ws://{}", a);
    }
    if let Some(rest) = a.strip_prefix("https://") {
        a = format!("wss://{}", rest);
    } else if let Some(rest) = a.strip_prefix("http://") {
        a = format!("ws://{}", rest);
    }
    // 拆分 scheme://host/path
    let (scheme, rest) = a.split_once("://").unwrap_or(("ws", a.as_str()));
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let base = path.trim_end_matches('/');
    let user = url_encode(username);
    let path = if base.is_empty() {
        format!("/{}", user)
    } else {
        format!("{}/{}", base, user)
    };
    format!("{}://{}{}", scheme, host, path)
}

fn url_encode(s: &str) -> String {
    // 账号允许字符集无需转义，其余按 %XX。
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

// ===================== 凭据持久化 =====================

fn auth_table() -> Result<(), String> {
    globaldb::exec(
        &format!("CREATE TABLE IF NOT EXISTS \"{AUTH_TABLE}\" (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)"),
        &[],
    )
    .map(|_| ())
}

fn save_auth(username: &str, token: &str) {
    if auth_table().is_err() {
        return;
    }
    for (k, v) in [("username", username), ("token", token)] {
        let _ = globaldb::exec(
            &format!("INSERT INTO \"{AUTH_TABLE}\" (key, data, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET data=excluded.data, updated_at=excluded.updated_at"),
            &[SqlParam::text(k), SqlParam::text(v), SqlParam::int(now())],
        );
    }
}

fn clear_auth() {
    let _ = auth_table();
    let _ = globaldb::exec(
        &format!("DELETE FROM \"{AUTH_TABLE}\" WHERE key IN ('username', 'token')"),
        &[],
    );
}

fn saved_auth() -> (String, String) {
    let get = |k: &str| -> String {
        globaldb::query_row(
            &format!("SELECT data FROM \"{AUTH_TABLE}\" WHERE key=?"),
            &[SqlParam::text(k)],
        )
        .ok()
        .flatten()
        .and_then(|r| r.first().map(|v| v.as_str()))
        .unwrap_or_default()
        .trim()
        .to_string()
    };
    if auth_table().is_err() {
        return (String::new(), String::new());
    }
    (get("username"), get("token"))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ===================== 连接 / 认证 / 重连 =====================

/// 当前是否已连接云工具（供引擎的 `云工具状态` 查询）。
pub fn is_connected() -> bool {
    client().lock().unwrap().conn.is_some()
}

/// 当前登录账号（未登录为空串）。供「插件变量」通道 `cloudtool.账号`。
pub fn account() -> String {
    client().lock().unwrap().username.clone()
}

/// 已注入的词库函数名（云函数），去重排序。供「插件变量」通道 `cloudtool.函数列表`。
pub fn injected_names() -> Vec<String> {
    let mut v: Vec<String> = injected().lock().unwrap().keys().cloned().collect();
    v.sort();
    v
}

fn broadcast_status() {
    let (connected, reconnecting) = {
        let c = client().lock().unwrap();
        (c.conn.is_some(), c.reconnecting)
    };
    runtime_bus::broadcast(
        "cloud_tool_status",
        &json!({ "connected": connected, "reconnecting": reconnecting }),
    );
}

fn broadcast_offline() {
    runtime_bus::broadcast("cloud_tool_offline", &json!({ "msg": "云工具连接已断开" }));
}

/// 断开当前连接（不广播）。
fn disconnect() {
    let (conn, sock) = {
        let mut c = client().lock().unwrap();
        let conn = c.conn.take();
        let sock = c.sock.take();
        c.username.clear();
        c.token.clear();
        c.email.clear();
        (conn, sock)
    };
    if let Some(s) = stop_slot().lock().unwrap().take() {
        s.store(true, Ordering::SeqCst);
    }
    if let Some(s) = sock {
        let _ = s.shutdown(Shutdown::Both);
    }
    if let Some(conn) = conn {
        let _ = conn.lock().unwrap_or_else(|e| e.into_inner()).close(None);
    }
}

fn capture_socket(ws: &WebSocket<MaybeTlsStream<TcpStream>>) -> Option<TcpStream> {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s.try_clone().ok(),
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        MaybeTlsStream::NativeTls(s) => s.get_ref().try_clone().ok(),
        #[cfg(any(target_os = "linux", target_os = "android"))]
        MaybeTlsStream::Rustls(s) => s.get_ref().try_clone().ok(),
        _ => None,
    }
}

/// 建立连接并认证（`password` 密码登录 / `token` 恢复登录）。
/// 返回 (token, offline_notify, email, debug)。
fn connect_auth(
    username: &str,
    password: &str,
    token: &str,
) -> Result<(String, bool, String, String), String> {
    disconnect();

    let a = addr();
    if a.is_empty() {
        return Err("云工具连接地址未配置".to_string());
    }
    let url = build_url(&a, username);
    let (mut ws, _resp) =
        tungstenite::connect(url.as_str()).map_err(|e| format!("连接云工具失败: {}", e))?;

    // 认证阶段用较长读超时。
    let sock = capture_socket(&ws);
    if let Some(s) = &sock {
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    }

    let auth_msg = if !token.is_empty() {
        json!({ "type": "resume", "data": token })
    } else {
        json!({ "type": "auth", "data": password })
    };
    ws.send(Message::text(auth_msg.to_string()))
        .map_err(|e| format!("云工具认证发送失败: {}", e))?;
    let resp = ws
        .read()
        .map_err(|e| format!("云工具认证读取失败: {}", e))?;
    let resp: J = match resp {
        Message::Text(t) => serde_json::from_str(&t).unwrap_or(J::Null),
        _ => J::Null,
    };
    if resp.get("type").and_then(|v| v.as_str()) != Some("auth_ok") {
        let msg = resp.get("msg").and_then(|v| v.as_str()).unwrap_or("");
        if !token.is_empty() {
            clear_auth();
        }
        return Err(format!("云工具认证失败: {}", msg));
    }

    let new_token = resp
        .get("data")
        .and_then(|v| v.as_str())
        .unwrap_or(token)
        .to_string();
    let offline_notify = resp
        .get("offline_notify")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let max_devices = resp
        .get("max_devices")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let email = resp
        .get("email")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let debug = resp
        .get("debug")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // 连接后切换为短读超时（周期检查停止标志）。
    if let Some(s) = &sock {
        let _ = s.set_read_timeout(Some(Duration::from_millis(READ_TIMEOUT_MS)));
        let _ = s.set_write_timeout(None);
    }

    let ws: Ws = Arc::new(Mutex::new(ws));
    let gen = {
        let mut c = client().lock().unwrap();
        c.conn = Some(ws.clone());
        c.sock = sock.and_then(|s| s.try_clone().ok());
        c.username = username.to_string();
        c.token = new_token.clone();
        c.want = true;
        c.offline_notify = offline_notify;
        c.max_devices = max_devices;
        c.email = email.clone();
        c.conn_gen += 1;
        c.conn_gen
    };
    save_auth(username, &new_token);

    let stop = Arc::new(AtomicBool::new(false));
    *stop_slot().lock().unwrap() = Some(stop.clone());
    spawn_reader(ws.clone(), gen, stop.clone());
    spawn_ping(ws.clone(), stop);

    broadcast_status();
    inject_all(gen);

    Ok((new_token, offline_notify, email, debug))
}

fn spawn_reader(ws: Ws, gen: u64, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let read = ws.lock().unwrap_or_else(|e| e.into_inner()).read();
            match read {
                Ok(Message::Text(text)) => handle_incoming(&text, gen),
                Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {
                    let _ = ws.lock().unwrap_or_else(|e| e.into_inner()).flush();
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue
                }
                Err(_) => break,
            }
        }
        on_reader_exit(gen);
    });
}

fn spawn_ping(ws: Ws, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(PING_PERIOD);
            if stop.load(Ordering::SeqCst) {
                break;
            }
            if ws
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .send(Message::Ping(Vec::new()))
                .is_err()
            {
                break;
            }
        }
    });
}

fn handle_incoming(text: &str, gen: u64) {
    let msg: J = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return,
    };
    let typ = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match typ {
        "logout_ok" => {
            let mut c = client().lock().unwrap();
            c.want = false;
            drop(c);
            clear_auth();
            disconnect();
            broadcast_status();
        }
        "dic_updated" => {
            let g = gen;
            std::thread::spawn(move || inject_all(g));
        }
        "result" | "error" => {
            let id = msg
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let tx = pending().lock().unwrap().remove(&id);
            if let Some(tx) = tx {
                let _ = tx.send(msg);
            }
        }
        _ => {}
    }
}

/// 读线程退出：清理状态并按需重连。
fn on_reader_exit(gen: u64) {
    let (is_current, want, offline_notify) = {
        let mut c = client().lock().unwrap();
        let is_current = c.conn_gen == gen && c.conn.is_some();
        if is_current {
            c.conn = None;
            c.username.clear();
            c.token.clear();
            c.email.clear();
        }
        (is_current, c.want, c.offline_notify)
    };
    if !is_current {
        return;
    }
    // 唤醒所有等待中的请求。
    let senders: Vec<mpsc::Sender<J>> = {
        let mut g = pending().lock().unwrap();
        g.drain().map(|(_, v)| v).collect()
    };
    for tx in senders {
        let _ = tx.send(json!({ "type": "error", "msg": "云工具连接已断开" }));
    }
    broadcast_status();
    if want && offline_notify {
        broadcast_offline();
    }
    clear_injected(gen);
    if want {
        std::thread::spawn(reconnect_loop);
    }
}

fn reconnect_loop() {
    if RECONNECTING.swap(true, Ordering::SeqCst) {
        return;
    }
    broadcast_status();
    let mut delay = 1u64;
    loop {
        if !client().lock().unwrap().want {
            break;
        }
        let (username, token) = saved_auth();
        if username.is_empty() || token.is_empty() {
            break;
        }
        if connect_auth(&username, "", &token).is_ok() {
            break;
        }
        if !reconnect_sleep(delay) {
            break;
        }
        delay = (delay * 2).min(30);
    }
    RECONNECTING.store(false, Ordering::SeqCst);
    broadcast_status();
}

fn reconnect_sleep(secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if !client().lock().unwrap().want {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

// ===================== 请求 / 响应 =====================

/// 发送一条带 id 的请求并等待对应响应。
fn call(mut msg: J, timeout: Duration) -> Result<J, String> {
    let conn = client().lock().unwrap().conn.clone();
    let Some(conn) = conn else {
        return Err("云工具未连接".to_string());
    };
    let id = SEQ.fetch_add(1, Ordering::SeqCst).to_string();
    if let Some(o) = msg.as_object_mut() {
        o.insert("id".to_string(), J::String(id.clone()));
    }
    let (tx, rx) = mpsc::channel();
    pending().lock().unwrap().insert(id.clone(), tx);
    let r = {
        let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
        g.send(Message::text(msg.to_string()))
    };
    if let Err(e) = r {
        pending().lock().unwrap().remove(&id);
        return Err(format!("云工具发送失败: {}", e));
    }
    match rx.recv_timeout(timeout) {
        Ok(res) => {
            if res.get("type").and_then(|v| v.as_str()) == Some("error") {
                Err(res
                    .get("msg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未知错误")
                    .to_string())
            } else {
                Ok(res)
            }
        }
        Err(_) => {
            pending().lock().unwrap().remove(&id);
            // 等待超时视为连接堵塞：关闭当前连接触发重连。
            disconnect();
            broadcast_status();
            Err("云工具等待返回超时".to_string())
        }
    }
}

/// 发送一条无需响应的消息。
fn send(msg: J) -> Result<(), String> {
    let conn = client().lock().unwrap().conn.clone();
    let Some(conn) = conn else {
        return Err("云工具未连接".to_string());
    };
    let r = conn
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(Message::text(msg.to_string()))
        .map_err(|e| e.to_string());
    r
}

/// 取响应中的 `data` 字段为字符串。
fn data_of(res: &J) -> String {
    res.get("data")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

// ===================== 云函数注入 =====================

fn clear_injected(gen: u64) {
    let names: Vec<String> = {
        let mut g = injected().lock().unwrap();
        let names: Vec<String> = g
            .iter()
            .filter(|(_, g2)| **g2 == gen)
            .map(|(k, _)| k.clone())
            .collect();
        for n in &names {
            g.remove(n);
        }
        names
    };
    for n in names {
        funcs::unregister(&n);
    }
    funcs_cache().lock().unwrap().clear();
}

fn inject_all(gen: u64) {
    let (infos, ok) = fetch_funcs();
    if !ok {
        return;
    }
    // 先注销本代次已注入的旧函数。
    let names: Vec<String> = {
        let mut g = injected().lock().unwrap();
        let names: Vec<String> = g
            .iter()
            .filter(|(_, g2)| **g2 == gen)
            .map(|(k, _)| k.clone())
            .collect();
        for n in &names {
            g.remove(n);
        }
        names
    };
    for n in names {
        funcs::unregister(&n);
    }
    for (name, info) in infos {
        if name.is_empty() {
            continue;
        }
        // `rule` 兼容字符串与数字两种下发形式；缺失或其它类型按 `"0"` 处理。
        let rule = match info.get("rule") {
            Some(J::String(s)) => s.clone(),
            Some(J::Number(n)) => n.as_u64().unwrap_or(0).to_string(),
            _ => "0".to_string(),
        };
        inject_one(gen, &name, &rule);
    }
}

fn inject_one(gen: u64, name: &str, rule: &str) {
    let fname = name.to_string();
    // 云函数下发的 `rule` 仍是字符串，注册前解析成「最多参数个数 + 无上限开关」。
    let (l, unlimited) = nebula_engine::inputs::parse_rule(rule);
    let _ = funcs::register(
        name,
        l,
        unlimited,
        move |d: &mut nebula_engine::inputs::DicInputs| {
            let args: Vec<String> = d
                .inputs
                .list
                .iter()
                .skip(1)
                .map(|v| match v {
                    nebula_engine::Value::Str(s) => s.clone(),
                    other => nebula_engine::util::any_to_string(other),
                })
                .collect();
            let res = call(
                json!({ "type": "exec", "func": fname, "args": args }),
                CALL_TIMEOUT,
            )
            .map_err(nebula_engine::EngineError::new)?;
            Ok(nebula_engine::Value::Str(data_of(&res)))
        },
    );
    injected().lock().unwrap().insert(name.to_string(), gen);
}

fn fetch_funcs() -> (HashMap<String, J>, bool) {
    let res = match call(json!({ "type": "list_funcs" }), CALL_TIMEOUT) {
        Ok(r) => r,
        Err(_) => return (HashMap::new(), false),
    };
    let data = res.get("data").and_then(|v| v.as_str()).unwrap_or("");
    let infos: HashMap<String, J> = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return (HashMap::new(), false),
    };
    *funcs_cache().lock().unwrap() = infos.clone();
    (infos, true)
}

// ===================== 启动恢复 =====================

/// 启动时用持久化凭据自动恢复连接。
pub fn start() {
    let (username, token) = saved_auth();
    if username.is_empty() || token.is_empty() {
        return;
    }
    client().lock().unwrap().want = true;
    std::thread::spawn(move || {
        if connect_auth(&username, "", &token).is_err() {
            std::thread::spawn(reconnect_loop);
        }
    });
}

/// 插件停止：断开连接并停止重连。
pub fn shutdown() {
    client().lock().unwrap().want = false;
    disconnect();
}

// ===================== 面板 API =====================

pub fn api_get(_req: &ApiRequest) -> ApiResponse {
    let (connected, reconnecting, debug, offline_notify, max_devices, email) = {
        let c = client().lock().unwrap();
        (
            c.conn.is_some(),
            c.reconnecting,
            cfg_get_bool("云工具", "调试", false),
            c.offline_notify,
            c.max_devices,
            c.email.clone(),
        )
    };
    ApiResponse::ok(json!({
        "addr": addr(),
        "connected": connected,
        "reconnecting": reconnecting,
        "debug": debug,
        "offline_notify": offline_notify,
        "max_devices": max_devices,
        "email": email,
    }))
}

pub fn api_get_funcs(_req: &ApiRequest) -> ApiResponse {
    let cached = {
        let g = funcs_cache().lock().unwrap();
        if g.is_empty() {
            None
        } else {
            Some(g.clone())
        }
    };
    match cached {
        Some(infos) => ok(json!({ "funcs": infos })),
        None => {
            let (infos, okv) = fetch_funcs();
            if okv {
                ok(json!({ "funcs": infos }))
            } else {
                err("获取云函数列表失败")
            }
        }
    }
}

pub fn api_account_info(_req: &ApiRequest) -> ApiResponse {
    match call(json!({ "type": "account_info" }), CALL_TIMEOUT) {
        Ok(res) => {
            let data = res.get("data").and_then(|v| v.as_str()).unwrap_or("{}");
            let info: J = serde_json::from_str(data).unwrap_or(json!({}));
            ok(json!({
                "disk_size": info.get("disk_size").and_then(|v| v.as_i64()).unwrap_or(0),
                "money": info.get("money").and_then(|v| v.as_str()).unwrap_or("0"),
                "coupon": info.get("coupon").and_then(|v| v.as_str()).unwrap_or("0"),
                "total_money": info.get("total_money").and_then(|v| v.as_str()).unwrap_or("0"),
                "online_seconds": info.get("online_seconds").and_then(|v| v.as_i64()).unwrap_or(0),
                "reviewer": info.get("reviewer").and_then(|v| v.as_bool()).unwrap_or(false),
                "devices": info.get("devices").cloned().unwrap_or(json!([])),
            }))
        }
        Err(e) => err(e),
    }
}

pub fn api_save(req: &ApiRequest) -> ApiResponse {
    let new_addr = s(req, "addr").trim().to_string();
    let debug = b(req, "debug");
    let old_addr = cfg_get_str("云工具", "连接地址").trim().to_string();
    if let Err(e) = crate::cfg_set("云工具", "连接地址", &new_addr) {
        return err(format!("保存失败: {}", e));
    }
    let _ = crate::cfg_set("云工具", "调试", if debug { "true" } else { "false" });
    if new_addr != old_addr {
        client().lock().unwrap().want = false;
        disconnect();
        broadcast_status();
    }
    ok_status()
}

pub fn api_connect(req: &ApiRequest) -> ApiResponse {
    let username = s(req, "username");
    let password = s(req, "password");
    if username.is_empty() || password.is_empty() {
        return err("账号、密码均不能为空");
    }
    match connect_auth(&username, &password, "") {
        Ok((token, offline_notify, email, debug)) => {
            let max_devices = client().lock().unwrap().max_devices;
            ok(json!({
                "connected": true,
                "token": token,
                "offline_notify": offline_notify,
                "debug": debug,
                "max_devices": max_devices,
                "email": email,
            }))
        }
        Err(e) => err(e),
    }
}

pub fn api_resume(req: &ApiRequest) -> ApiResponse {
    let username = s(req, "username");
    let token = s(req, "token");
    if username.is_empty() || token.is_empty() {
        return err("账号、token 均不能为空");
    }
    match connect_auth(&username, "", &token) {
        Ok((token, offline_notify, email, debug)) => {
            let max_devices = client().lock().unwrap().max_devices;
            ok(json!({
                "connected": true,
                "token": token,
                "offline_notify": offline_notify,
                "debug": debug,
                "max_devices": max_devices,
                "email": email,
            }))
        }
        Err(e) => err(e),
    }
}

pub fn api_disconnect(_req: &ApiRequest) -> ApiResponse {
    client().lock().unwrap().want = false;
    disconnect();
    broadcast_status();
    ok_status()
}

pub fn api_cancel_reconnect(_req: &ApiRequest) -> ApiResponse {
    client().lock().unwrap().want = false;
    disconnect();
    clear_auth();
    broadcast_status();
    ok_status()
}

pub fn api_exec(req: &ApiRequest) -> ApiResponse {
    let func = s(req, "func");
    let data = s(req, "data");
    match call(
        json!({ "type": "exec", "func": func, "data": data }),
        CALL_TIMEOUT,
    ) {
        Ok(res) => ok(json!({ "result": data_of(&res) })),
        Err(e) => err(e),
    }
}

pub fn api_shop_list(_req: &ApiRequest) -> ApiResponse {
    proxy_result(json!({ "type": "shop_list" }))
}

pub fn api_review_list(_req: &ApiRequest) -> ApiResponse {
    proxy_result(json!({ "type": "review_list" }))
}

pub fn api_review_action(req: &ApiRequest) -> ApiResponse {
    let kind = s(req, "kind");
    let id = s(req, "id");
    let action = s(req, "action");
    proxy_result(json!({ "type": "review_action", "func": kind, "id": id, "args": [action] }))
}

pub fn api_shop_buy(req: &ApiRequest) -> ApiResponse {
    let item = s(req, "item");
    proxy_result(json!({ "type": "shop_buy", "func": item }))
}

pub fn api_shop_download(req: &ApiRequest) -> ApiResponse {
    let item = s(req, "item");
    proxy_result(json!({ "type": "shop_download", "func": item }))
}

pub fn api_shop_publish(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_path(&path) {
        return err("词库路径不合法");
    }
    let args: Vec<String> = req
        .data
        .get("args")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let full = app_dir().join(path.trim_start_matches('/'));
    let raw = match std::fs::read(&full) {
        Ok(r) => r,
        Err(e) => return err(format!("读取词库文件失败: {}", e)),
    };
    let mut all = vec![full
        .file_name()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_string()];
    all.extend(args);
    proxy_result(json!({
        "type": "shop_publish",
        "data": b64(&raw),
        "args": all,
    }))
}

pub fn api_image_upload(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_path(&path) {
        return err("图片路径不合法");
    }
    let args: Vec<String> = req
        .data
        .get("args")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let full = app_dir().join(path.trim_start_matches('/'));
    let raw = match std::fs::read(&full) {
        Ok(r) => r,
        Err(e) => return err(format!("读取图片文件失败: {}", e)),
    };
    match call(
        json!({ "type": "image_upload", "data": b64(&raw), "args": args }),
        Duration::from_secs(30),
    ) {
        Ok(res) => ok(json!({
            "result": data_of(&res),
            "message": res.get("msg").and_then(|v| v.as_str()).unwrap_or(""),
        })),
        Err(e) => err(e),
    }
}

fn proxy_result(msg: J) -> ApiResponse {
    match call(msg, CALL_TIMEOUT) {
        Ok(res) => ok(json!({ "result": data_of(&res) })),
        Err(e) => err(e),
    }
}

pub fn api_change_password(req: &ApiRequest) -> ApiResponse {
    let old = s(req, "old_password");
    let new = s(req, "new_password");
    proxy_result(json!({ "type": "change_password", "old_password": old, "new_password": new }))
}

pub fn api_change_username(req: &ApiRequest) -> ApiResponse {
    let old = s(req, "old_password");
    let new_name = s(req, "new_username").trim().to_string();
    match call(
        json!({ "type": "change_username", "old_password": old, "new_username": new_name }),
        CALL_TIMEOUT,
    ) {
        Ok(res) => {
            let token = client().lock().unwrap().token.clone();
            client().lock().unwrap().username = new_name.clone();
            save_auth(&new_name, &token);
            ok(json!({ "result": data_of(&res) }))
        }
        Err(e) => err(e),
    }
}

pub fn api_set_offline_notify(req: &ApiRequest) -> ApiResponse {
    let enabled = b(req, "enabled");
    match call(
        json!({ "type": "set_offline_notify", "data": if enabled { "1" } else { "0" } }),
        CALL_TIMEOUT,
    ) {
        Ok(res) => {
            client().lock().unwrap().offline_notify = enabled;
            ok(json!({ "result": data_of(&res) }))
        }
        Err(e) => err(e),
    }
}

pub fn api_set_max_devices(req: &ApiRequest) -> ApiResponse {
    let mut n = req
        .data
        .get("max_devices")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if n < 0 {
        n = 0;
    }
    match call(
        json!({ "type": "set_max_devices", "data": n.to_string() }),
        CALL_TIMEOUT,
    ) {
        Ok(res) => {
            client().lock().unwrap().max_devices = n;
            ok(json!({ "result": data_of(&res) }))
        }
        Err(e) => err(e),
    }
}

pub fn api_bind_email(req: &ApiRequest) -> ApiResponse {
    let email = s(req, "email").trim().to_string();
    proxy_result(json!({ "type": "send_email_code", "data": email }))
}

pub fn api_confirm_email(req: &ApiRequest) -> ApiResponse {
    let code = s(req, "code");
    match call(
        json!({ "type": "confirm_email", "data": code }),
        CALL_TIMEOUT,
    ) {
        Ok(res) => {
            let email = res.get("email").and_then(|v| v.as_str()).unwrap_or("");
            if !email.is_empty() {
                client().lock().unwrap().email = email.to_string();
            }
            ok(json!({ "result": data_of(&res), "email": email }))
        }
        Err(e) => err(e),
    }
}

pub fn api_delete_account(req: &ApiRequest) -> ApiResponse {
    let password = s(req, "password");
    match call(
        json!({ "type": "delete_account", "data": password }),
        CALL_TIMEOUT,
    ) {
        Ok(res) => {
            client().lock().unwrap().want = false;
            disconnect();
            clear_auth();
            broadcast_status();
            ok(json!({ "result": data_of(&res) }))
        }
        Err(e) => err(e),
    }
}

pub fn api_logout(_req: &ApiRequest) -> ApiResponse {
    let username = client().lock().unwrap().username.clone();
    if !username.is_empty() {
        let _ = send(json!({ "type": "logout" }));
    }
    client().lock().unwrap().want = false;
    disconnect();
    clear_auth();
    broadcast_status();
    ok_status()
}

/// 供 server.rs 转发的「连接已断开」状态（面板刷新用）。
pub fn connected() -> bool {
    client().lock().unwrap().conn.is_some()
}

// ===================== 辅助 =====================

fn check_path(path: &str) -> bool {
    let p = path.trim();
    !p.is_empty() && !p.contains("..") && !p.contains(':')
}

/// 应用数据目录：统一走引擎的 [`nebula_engine::layout::app_dir`]（宿主下发 / `$set_cwd$` 冻结，
/// 规范化绝对路径），不随工作目录漂移。
fn app_dir() -> std::path::PathBuf {
    nebula_engine::layout::app_dir_path()
}

fn b64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}
