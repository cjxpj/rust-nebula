//! Secluded WebSocket 客户端。
//!
//! 单连接模型：一个后台线程负责连接、鉴权（HTTP Header `Authorization: Bearer`）、
//! 读取服务端下发的 `Sync` 确认、持续读包并按 `cmd` 分派；另一个读取循环线程消费响应包
//! （`Response`）与推送包（`PushOicqMsg`）。发送通过共享连接的互斥锁完成。
//!
//! 增强的部分（真机联调所需）：
//!   - **重连退避**：连接失败/断开后按 2s→4s→…→60s 指数退避重连，连上后重置；
//!   - **心跳**：连接期间每 30s 发送 WebSocket Ping 保活，发送失败即触发重连；
//!   - **热重载**：`reload` 可在运行期切换对接地址/令牌/开关（面板 `save_secluded` 后生效）；
//!   - **状态统计**：记录最近事件时间与最近错误，供面板 `secluded_status` 展示。

use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

/// 心跳间隔。
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
/// 退避上限。
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// 原始数据包头部。
#[derive(Debug, Clone, Deserialize)]
pub struct RawHeader {
    pub seq: i64,
    pub cmd: String,
    #[allow(dead_code)]
    pub rsp: bool,
    pub data: Value,
}

impl RawHeader {
    /// `string(rsp.Data)`：data 字段的原始 JSON 文本。
    pub fn data_string(&self) -> String {
        serde_json::to_string(&self.data).unwrap_or_default()
    }
}

struct State {
    open: bool,
    debug: bool,
    connected: bool,
    /// 当前有效「代」；0 表示已停止。启动时自增，`stop`/重连时用于让旧线程退出。
    gen: u64,
    account: String,
    seq: i64,
    ws_url: String,
    token: String,
    ws: Option<Arc<Mutex<Ws>>>,
    pending: std::collections::HashMap<i64, mpsc::Sender<RawHeader>>,
    startup_groups: String,
    last_event_at: String,
    last_error: String,
}

impl State {
    fn new() -> State {
        State {
            open: false,
            debug: false,
            connected: false,
            gen: 0,
            account: String::new(),
            seq: 0,
            ws_url: String::new(),
            token: String::new(),
            ws: None,
            pending: std::collections::HashMap::new(),
            startup_groups: String::new(),
            last_event_at: String::new(),
            last_error: String::new(),
        }
    }
}

static ST: Lazy<Mutex<State>> = Lazy::new(|| Mutex::new(State::new()));

/// 启动回调（[系统]启动）每个进程只触发一次。
static STARTUP_FIRED: AtomicBool = AtomicBool::new(false);

fn lock_state() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

// ===================== 日志 =====================

/// 调试打印（仅在「调试打印」开启时输出）。
pub fn dbg(msg: &str) {
    if is_debug() {
        nebula_engine::log_plugin("bot-secluded", msg);
    }
}

/// 常规日志。
pub fn info(msg: &str) {
    nebula_engine::log_plugin("bot-secluded", msg);
}

// ===================== 状态读写 =====================

pub fn set_open(v: bool) {
    lock_state().open = v;
}

pub fn is_open() -> bool {
    lock_state().open
}

pub fn set_debug(v: bool) {
    lock_state().debug = v;
}

pub fn is_debug() -> bool {
    lock_state().debug
}

pub fn is_connected() -> bool {
    let st = lock_state();
    st.connected && st.ws.is_some()
}

pub fn account() -> String {
    lock_state().account.clone()
}

fn set_account(s: &str) {
    lock_state().account = s.to_string();
}

fn set_startup_groups(s: String) {
    lock_state().startup_groups = s;
}

pub fn startup_group_list() -> String {
    lock_state().startup_groups.clone()
}

/// 最近一次收到推送的时间（unix 秒字符串）。
pub fn last_event_at() -> String {
    lock_state().last_event_at.clone()
}

/// 最近一次错误。
pub fn last_error() -> String {
    lock_state().last_error.clone()
}

/// 记录一次收到的事件。
pub fn record_event() {
    lock_state().last_event_at = now_secs_string();
    crate::report_status();
}

/// 记录一次错误。
pub fn record_error(msg: &str) {
    lock_state().last_error = msg.to_string();
    crate::report_status();
}

fn now_secs_string() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

/// 下一个包序号。
pub fn next_seq() -> i64 {
    let mut st = lock_state();
    st.seq += 1;
    st.seq
}

/// 当前代是否仍然有效（旧线程据此退出）。
fn is_gen(g: u64) -> bool {
    lock_state().gen == g && g != 0
}

// ===================== 发送 =====================

/// 发送一条 JSON 消息（线程安全）。
pub fn send_raw(v: &Value) -> Result<(), String> {
    let ws = lock_state().ws.clone();
    let Some(ws) = ws else {
        return Err("secluded websocket not connected".to_string());
    };
    let text = serde_json::to_string(v).map_err(|e| e.to_string())?;
    let mut g = ws.lock().unwrap_or_else(|e| e.into_inner());
    g.send(Message::Text(text)).map_err(|e| e.to_string())
}

/// 发送一条 JSON 消息，失败仅记录日志。
pub fn send_raw_no_wait(v: &Value) {
    if let Err(e) = send_raw(v) {
        info(&format!("secluded send failed: {}", e));
    }
}

/// 发送请求并等待响应（超时 10 秒）。
pub fn send_and_wait(v: &Value, seq: i64) -> Result<RawHeader, String> {
    let (tx, rx) = mpsc::channel::<RawHeader>();
    lock_state().pending.insert(seq, tx);

    if let Err(e) = send_raw(v) {
        lock_state().pending.remove(&seq);
        return Err(format!("send failed: {}", e));
    }

    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(h) => Ok(h),
        Err(_) => {
            lock_state().pending.remove(&seq);
            Err("wait response timeout (10s)".to_string())
        }
    }
}

/// 处理响应包，投递到对应等待通道。
pub fn handle_response(h: &RawHeader) {
    let tx = lock_state().pending.remove(&h.seq);
    if let Some(tx) = tx {
        let _ = tx.send(h.clone());
    }
}

// ===================== 连接 / 停止 =====================

/// 关闭当前连接（内部使用，不改变代）。
fn close_conn() {
    let ws = {
        let mut st = lock_state();
        st.connected = false;
        st.ws.take()
    };
    if let Some(w) = ws {
        let _ = w.lock().unwrap_or_else(|e| e.into_inner()).close(None);
    }
}

/// 停止连接并使后台线程失效（以「代」失效避免竞态）。
pub fn stop() {
    lock_state().gen = 0;
    close_conn();
}

fn mark_disconnected() {
    {
        let mut st = lock_state();
        st.connected = false;
        st.ws = None;
    }
    crate::report_status();
}

/// 启动 Secluded 客户端（后台线程持续维护连接）。
pub fn start(ws_url: String, token: String) {
    let g = {
        let mut st = lock_state();
        st.ws_url = ws_url;
        st.token = token;
        if st.gen != 0 {
            return; // 已在运行
        }
        st.gen = st.gen.wrapping_add(1);
        if st.gen == 0 {
            st.gen = 1;
        }
        st.gen
    };
    std::thread::spawn(move || run_client(g));
}

/// 运行期重载对接参数（面板 `save_secluded` 后调用）：
/// 更新地址/令牌/开关；开启且未运行时启动；关闭时停止；参数变更且已连接时强制重连。
pub fn reload(ws_url: String, token: String, open: bool) {
    let changed = {
        let mut st = lock_state();
        let changed = st.ws_url != ws_url || st.token != token || st.open != open;
        st.ws_url = ws_url;
        st.token = token;
        st.open = open;
        changed
    };
    if !changed {
        return;
    }
    if !open {
        stop();
        return;
    }
    let running = lock_state().gen != 0;
    if !running {
        start(lock_state().ws_url.clone(), lock_state().token.clone());
    } else if is_connected() {
        // 关闭当前连接，run_client 会读取新地址重连。
        close_conn();
    }
}

fn run_client(g: u64) {
    let mut first_attempt = true;
    let mut backoff = Duration::from_secs(2);
    loop {
        if !is_gen(g) || !is_open() {
            break;
        }
        let (ws_url, token) = {
            let st = lock_state();
            (st.ws_url.clone(), st.token.clone())
        };
        if ws_url.is_empty() {
            record_error("对接地址为空，跳过连接");
            break;
        }
        match connect_and_login(&ws_url, &token) {
            Ok(ws) => {
                backoff = Duration::from_secs(2);
                dbg("已成功连接到 Secluded，等待消息...");
                // 读取循环放到独立线程，这样 sendAndWait 才能收到响应。
                let reader = {
                    let ws = ws.clone();
                    std::thread::spawn(move || reader_loop(ws, g))
                };
                // 心跳线程：连接期间定时 Ping，发送失败即关闭连接触发重连。
                let hb = {
                    let ws = ws.clone();
                    std::thread::spawn(move || heartbeat_loop(ws, g))
                };
                // 连接成功后自动获取群列表（需在读取循环运行后调用才能收到响应）。
                fetch_group_list_on_startup();
                // 启动回调每个进程只触发一次。
                if !STARTUP_FIRED.swap(true, Ordering::SeqCst) {
                    crate::message::trigger_startup_callback();
                }
                let _ = reader.join();
                mark_disconnected();
                if is_gen(g) {
                    info("连接已断开，准备重连...");
                    crate::message::trigger_disconnect_callback();
                }
                // 心跳线程会因连接失效而自行退出。
                let _ = hb.join();
            }
            Err(e) => {
                if first_attempt {
                    dbg(&format!("Secluded 插件启动，将连接到: {}", ws_url));
                    first_attempt = false;
                }
                record_error(&format!("连接失败: {}", e));
                dbg(&format!(
                    "连接失败: {}，{}秒后重试...",
                    e,
                    backoff.as_secs()
                ));
            }
        }
        if !is_gen(g) || !is_open() {
            break;
        }
        // 退避等待（分段睡眠，便于快速响应停止/重载）。
        let deadline = Instant::now() + backoff;
        while Instant::now() < deadline {
            if !is_gen(g) || !is_open() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
    // 仅当自己仍是当前代时，标记为已停止。
    let mut st = lock_state();
    if st.gen == g {
        st.gen = 0;
    }
}

/// 心跳循环：每 [`HEARTBEAT_INTERVAL`] 发送一次 Ping；失败即关闭连接触发重连。
fn heartbeat_loop(ws: Arc<Mutex<Ws>>, g: u64) {
    loop {
        std::thread::sleep(HEARTBEAT_INTERVAL);
        if !is_gen(g) || !is_connected() {
            return;
        }
        let r = {
            let mut w = ws.lock().unwrap_or_else(|e| e.into_inner());
            w.send(Message::Ping(Vec::new()))
        };
        if let Err(e) = r {
            record_error(&format!("心跳失败: {}", e));
            info(&format!("心跳失败: {}，触发重连", e));
            // 关闭共享连接，读取循环随后报错退出 → run_client 重连。
            let _ = ws.lock().unwrap_or_else(|e| e.into_inner()).close(None);
            return;
        }
        dbg("心跳 Ping 已发送");
    }
}

/// 连接并完成鉴权。
fn connect_and_login(ws_url: &str, token: &str) -> Result<Arc<Mutex<Ws>>, String> {
    // 关闭已有连接。
    close_conn();

    let u = url::Url::parse(ws_url).map_err(|e| e.to_string())?;
    let host = u.host_str().ok_or("invalid ws url: no host")?.to_string();
    let port = u
        .port_or_known_default()
        .ok_or("invalid ws url: no port")?;
    let tcp = TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
    // 读取超时用于让读取循环周期性让出锁，避免长期阻塞发送方。
    let _ = tcp.set_read_timeout(Some(Duration::from_millis(500)));

    let stream = if u.scheme() == "wss" {
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let connector = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
            let tls = connector.connect(&host, tcp).map_err(|e| e.to_string())?;
            MaybeTlsStream::NativeTls(tls)
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use rustls::pki_types::ServerName;
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let config = rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let server_name = ServerName::try_from(host.clone()).map_err(|e| e.to_string())?;
            let conn = rustls::ClientConnection::new(Arc::new(config), server_name)
                .map_err(|e| e.to_string())?;
            MaybeTlsStream::Rustls(rustls::StreamOwned::new(conn, tcp))
        }
    } else {
        MaybeTlsStream::Plain(tcp)
    };

    let mut req = ws_url.into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", token)).map_err(|e| e.to_string())?,
    );

    let (mut ws, _resp) =
        tungstenite::client(req, stream).map_err(|e| format!("dial secluded {}: {}", ws_url, e))?;

    if !is_open() {
        let _ = ws.close(None);
        return Err("stopped".to_string());
    }

    // 鉴权成功后，服务端下发 Sync 包（10 秒内）。
    let deadline = Instant::now() + Duration::from_secs(10);
    let sync_text = loop {
        if Instant::now() > deadline {
            let _ = ws.close(None);
            return Err("read Sync timeout".to_string());
        }
        match ws.read() {
            Ok(Message::Text(t)) => break t,
            Ok(Message::Binary(b)) => break String::from_utf8_lossy(&b).to_string(),
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return Err("closed before Sync".to_string()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(e) => {
                let _ = ws.close(None);
                return Err(format!("read Sync: {}", e));
            }
        }
    };

    let v: Value = serde_json::from_str(&sync_text).map_err(|e| format!("parse Sync: {}", e))?;
    let cmd = v.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
    if cmd != "Sync" {
        let _ = ws.close(None);
        return Err(format!("expected Sync, got {}", cmd));
    }

    let list = v
        .pointer("/data/list")
        .and_then(|l| l.as_array())
        .cloned()
        .unwrap_or_default();
    if let Some(first) = list.first() {
        if let Some(n) = first.as_i64() {
            set_account(&n.to_string());
        } else if let Some(s) = first.as_str() {
            set_account(s);
        }
    }

    dbg(&format!(
        "已连接: version={}, platform={}, accounts={:?}",
        v.pointer("/data/version").and_then(|x| x.as_str()).unwrap_or(""),
        v.pointer("/data/platform").and_then(|x| x.as_str()).unwrap_or(""),
        list
    ));

    let wsc = Arc::new(Mutex::new(ws));
    {
        let mut st = lock_state();
        st.ws = Some(wsc.clone());
        st.connected = true;
    }
    // 连接成功：向运行期注册表上报在线状态。
    crate::report_status();
    Ok(wsc)
}

/// 持续读取消息并派发。
fn reader_loop(ws: Arc<Mutex<Ws>>, g: u64) {
    loop {
        if !is_gen(g) {
            return;
        }
        let res = {
            let mut w = ws.lock().unwrap_or_else(|e| e.into_inner());
            w.read()
        };
        match res {
            Ok(Message::Text(t)) => handle_text(&t),
            Ok(Message::Binary(b)) => handle_text(&String::from_utf8_lossy(&b)),
            Ok(Message::Ping(p)) => {
                let mut w = ws.lock().unwrap_or_else(|e| e.into_inner());
                let _ = w.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => {
                info("secluded read error: closed, will reconnect");
                return;
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(e) => {
                info(&format!(
                    "secluded read error: {}, will reconnect",
                    e
                ));
                return;
            }
        }
    }
}

/// 处理一条文本包。
fn handle_text(text: &str) {
    let header: RawHeader = match serde_json::from_str(text) {
        Ok(h) => h,
        Err(_) => return,
    };
    match header.cmd.as_str() {
        "PushOicqMsg" => {
            record_event();
            // 推送消息在独立线程处理，避免阻塞读取循环（sendAndWait 依赖其持续收包）。
            let raw = text.to_string();
            std::thread::spawn(move || crate::message::handle_push_text(&raw));
        }
        "Response" => handle_response(&header),
        _ => {}
    }
}

/// 连接成功后自动获取群列表并缓存。
fn fetch_group_list_on_startup() {
    let account = account();
    if account.is_empty() {
        return;
    }
    let seq = next_seq();
    let packet = json!({
        "seq": seq,
        "cmd": "SendOicqMsg",
        "rsp": true,
        "data": [{
            "Account": account,
            "GroupListGet": "GroupListGet",
            "GroupId": "0",
        }],
    });
    match send_and_wait(&packet, seq) {
        Ok(rsp) => {
            let s = rsp.data_string();
            dbg(&format!("启动获取群列表成功: {}", s));
            set_startup_groups(s);
        }
        Err(e) => {
            record_error(&format!("启动获取群列表失败: {}", e));
            info(&format!("启动获取群列表失败: {}", e));
        }
    }
}
