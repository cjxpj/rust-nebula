mod assets;
mod bootstrap;
mod panel_class;
mod tunnel;

mod ai;
mod common;
mod config;
#[cfg_attr(feature = "external-dic-debug", allow(dead_code))]
mod dic;
mod file;
mod filelock;
mod ftp;
mod misc;
mod net;
mod sftp;
mod sys;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::httpd::WsWriter;
use nebula_engine::inputs::DicInputs;
use nebula_engine::runtime_bus;
use nebula_engine::{
    funcs,
    ws::{WsConn, WsMessage},
    ApiRequest, ApiResponse, HttpRequest, HttpResponse, MenuGroup, MenuItem, OpuiRegistry, Plugin,
    PluginContext, PluginMeta, Result, Value,
};

/// 「插件变量」参数里的布尔值判定（与 $设置Ngrok$ 原语义一致）。
fn truthy(s: &str) -> bool {
    matches!(s.trim(), "true" | "TRUE" | "True" | "1")
}

/// 取出 IP:端口 中的 IP（IPv6 形如 [::1]:8080）：控制面板各处只展示 IP。
fn client_ip(addr: &str) -> String {
    let addr = addr.trim();
    if let Some(rest) = addr.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return rest[..end].to_string();
        }
    }
    match addr.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => {
            host.to_string()
        }
        _ => addr.to_string(),
    }
}

const AUTH_FREE_TYPES: &[&str] = &[
    "ping",
    "get_opui",
    "check_opui_key",
    "send_reset_email_code",
    "reset_opui_password_by_email",
];

/// 该连接是否已通过登录校验（check_opui_key 成功 / 面板未设密码）。
fn client_is_authed(client_id: &str) -> bool {
    authed_clients()
        .lock()
        .map(|s| s.contains(client_id))
        .unwrap_or(false)
}

const MENU_GROUPS: &[MenuGroup] = &[
    MenuGroup::new("realtime-data", "实时数据", "Monitor", 20),
    MenuGroup::new("basic", "基础配置", "Setting", 30),
    MenuGroup::new("adapter", "对接配置", "Connection", 40),
    MenuGroup::new("test", "开发工具", "ChatDotRound", 50),
];

const MENU_ITEMS: &[MenuItem] = &[
    MenuItem::new("sys-status", "系统状态", "Odometer", "", 10, ""),
    MenuItem::new("rt-terminal", "实时终端", "", "realtime-data", 1, ""),
    MenuItem::new("rt-ws", "WebSocket", "", "realtime-data", 2, ""),
    MenuItem::new("rt-tasks", "定时任务", "", "realtime-data", 3, ""),
    MenuItem::new("rt-vars", "线程变量", "", "realtime-data", 4, ""),
    MenuItem::new("rt-security", "安全中心", "", "realtime-data", 5, ""),
    MenuItem::new("basic-server", "服务器", "", "basic", 1, ""),
    MenuItem::new("basic-server-list", "服务器列表", "", "basic", 2, ""),
    MenuItem::new("basic-ngrok", "Ngrok", "", "basic", 3, ""),
    MenuItem::new("basic-ftp", "FTP", "", "basic", 4, ""),
    MenuItem::new("basic-sftp", "SFTP", "", "basic", 5, ""),
    MenuItem::new("basic-ai", "AI", "", "basic", 7, ""),
    MenuItem::new("opui-panel", "面板配置", "", "basic", 8, ""),
    MenuItem::new("dic-debug", "词库调试", "", "test", 2, ""),
    MenuItem::new("block-coding", "积木编程", "", "test", 3, ""),
    MenuItem::new("ai-chat", "AI 协作", "", "test", 4, ""),
    MenuItem::new("file-manager", "文件管理", "FolderOpened", "", 60, ""),
    MenuItem::new("extension-deploy", "扩展部署", "Setting", "", 70, ""),
    MenuItem::new("doc-view", "查看文档", "Document", "", 80, ""),
    MenuItem::new("settings", "设置", "Setting", "", 100, ""),
];

pub struct OpuiPlugin {
    access_path: String,
}

impl OpuiPlugin {
    pub fn new() -> Self {
        OpuiPlugin {
            access_path: "/nebula".to_string(),
        }
    }
}

impl Default for OpuiPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for OpuiPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new(
            "opui",
            "0.1.0",
            "控制面板：业务 API + 前端页面 + WebSocket + 通用路由/系统管理",
        )
    }

    fn menu_groups(&self) -> &[MenuGroup] {
        MENU_GROUPS
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        bootstrap::ensure_start_dic_once();

        let plugins = ctx.plugin_registry();
        panel_class::register(plugins.clone());

        dic::register(ctx);
        file::register(ctx);
        ftp::register(ctx);
        sftp::register(ctx);
        sys::register(ctx);
        net::register(ctx);
        ai::register(ctx);
        misc::register(ctx);

        ctx.register_opui_api(
            &["ping"],
            Arc::new(|_req: &ApiRequest| ApiResponse::ok(serde_json::json!({ "pong": true }))),
        );
        ctx.register_opui_api(
            &["list_dic_funcs"],
            Arc::new(|_req: &ApiRequest| {
                let list: Vec<serde_json::Value> = funcs::list_funcs()
                    .into_iter()
                    .map(|(name, l)| serde_json::json!({ "name": name, "l": l }))
                    .collect();
                ApiResponse::ok(
                    serde_json::json!({ "status": "ok", "count": list.len(), "funcs": list }),
                )
            }),
        );
        ctx.register_opui_api(
            &["sys_status"],
            Arc::new(|_req: &ApiRequest| {
                ApiResponse::ok(serde_json::json!({
                    "status": "ok",
                    "version": nebula_engine::VERSION,
                    "os": std::env::consts::OS,
                    "arch": std::env::consts::ARCH,
                }))
            }),
        );
        ctx.register_opui_api(
            &["list_plugins"],
            Arc::new(move |_req: &ApiRequest| {
                let mut body = plugins.to_json();
                panel_class::apply(&mut body);
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("status".to_string(), serde_json::json!("ok"));
                }
                ApiResponse::ok(body)
            }),
        );

        ctx.register_opui_api(
            &["health"],
            Arc::new(|_req: &ApiRequest| {
                ApiResponse::ok(serde_json::json!({
                    "status": "ok",
                    "version": nebula_engine::VERSION,
                }))
            }),
        );
        ctx.register_opui_api(
            &["autostart", "noautostart", "update_check"],
            Arc::new(|req: &ApiRequest| {
                ApiResponse::ok(serde_json::json!({
                    "status": "ok",
                    "type": req.type_name,
                }))
            }),
        );

        ctx.register_route(
            "GET",
            "/api/ping",
            Arc::new(|_req: &HttpRequest| HttpResponse::json(serde_json::json!({ "pong": true }))),
        );
        ctx.register_route(
            "GET",
            "/nebula",
            Arc::new(move |_req: &HttpRequest| serve_index()),
        );
        ctx.register_route(
            "GET",
            "/nebula/",
            Arc::new(move |_req: &HttpRequest| serve_index()),
        );
        ctx.register_route(
            "GET",
            "/nebula/*",
            Arc::new(move |req: &HttpRequest| serve_file(&req.path)),
        );

        let reg = ctx.opui_registry();
        ctx.register_ws(
            "/nebula",
            Arc::new(move |conn: WsConn, req: &HttpRequest| {
                ws_loop(conn, reg.clone(), client_ip(&req.remote_addr))
            }),
        );

        nebula_engine::httpd::set_asset_releaser(assets::release);

        let path = self.access_path.clone();
        funcs::register_value(
            "opui.核心服务器",
            Arc::new(move |_d, a| {
                let addr = a.first().map(|s| s.as_str()).unwrap_or("");
                if !addr.trim().is_empty() {
                    nebula_engine::httpd::set_core(addr);
                }
                Ok(Value::Str(match nebula_engine::httpd::core_server() {
                    Some(s) => nebula_engine::httpd::webui_url(&s.addr(), &path),
                    None => String::new(),
                }))
            }),
        );
        funcs::register_value(
            "opui.设置Ngrok",
            Arc::new(|_d, a| {
                let open = a.first().map(|s| truthy(s)).unwrap_or(true);
                let token = a.get(1).cloned().unwrap_or_default();
                let domain = a.get(2).cloned().unwrap_or_default();
                let server = a.get(3).cloned().unwrap_or_default();
                tunnel::apply_ngrok(open, &token, &domain, &server)
                    .map(Value::Str)
                    .map_err(|e| {
                        nebula_engine::error::EngineError::new(format!("设置Ngrok：{}", e))
                    })
            }),
        );
        nebula_engine::register_object_method("设置BeerFrp", |d: &mut DicInputs, addr: &str| {
            tunnel::set_beer_frp(d, addr)
        });
        tunnel::register_frp_hook();

        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        register_broadcast_subscriber();
        bootstrap::ensure_assets_once();
        let root = nebula_engine::layout::app_dir_path();
        assets::ensure_font(&root);
        ctx.log("opui", &format!("已释放内嵌字体到 {}", root.display()));
        apply_cors_config(ctx);
        Ok(())
    }

    fn stop(&self, _ctx: &PluginContext) -> Result<()> {
        tunnel::stop_all_frp();
        bootstrap::shutdown();
        Ok(())
    }
}

/// 分派一个控制面板 API 调用，返回统一信封 {status, data|error}。
fn dispatch(
    reg: &Arc<OpuiRegistry>,
    type_name: &str,
    data: serde_json::Value,
    remote_addr: &str,
) -> serde_json::Value {
    let req = ApiRequest {
        type_name: type_name.to_string(),
        data,
        remote_addr: remote_addr.to_string(),
        headers: Default::default(),
    };
    match reg.get(type_name) {
        Some(h) => {
            let resp = h(&req);
            serde_json::json!({ "status": "ok", "data": resp.body })
        }
        None => {
            let outs = runtime_bus::emit(type_name, &req.data);
            match outs.into_iter().next() {
                Some(v) => serde_json::json!({ "status": "ok", "data": v }),
                None => serde_json::json!({
                    "status": "error",
                    "error": format!("invalid type: {}", type_name)
                }),
            }
        }
    }
}

/// 本插件的在线控制面板连接表：连接 id -> 共享写句柄。
fn ws_clients() -> &'static Mutex<HashMap<String, WsWriter>> {
    static C: OnceLock<Mutex<HashMap<String, WsWriter>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 已通过鉴权的连接 id 集合（登录成功 / 面板未设密码）。
fn authed_clients() -> &'static Mutex<HashSet<String>> {
    static A: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(HashSet::new()))
}

thread_local! {
    static BROADCAST_EXCLUDE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 在「排除指定连接」的上下文中执行 f（用于广播登录事件 / 在线更新时不回发给发起者自己）。
fn with_broadcast_exclude<T>(id: &str, f: impl FnOnce() -> T) -> T {
    BROADCAST_EXCLUDE.with(|e| e.borrow_mut().push(id.to_string()));
    let r = f();
    BROADCAST_EXCLUDE.with(|e| {
        e.borrow_mut().pop();
    });
    r
}

fn is_excluded(id: &str) -> bool {
    BROADCAST_EXCLUDE.with(|e| e.borrow().iter().any(|x| x == id))
}

/// 分配一个连接 id（这里用自增序号）。
fn next_client_id() -> String {
    static N: AtomicU64 = AtomicU64::new(1);
    format!("opui-{}", N.fetch_add(1, Ordering::SeqCst))
}

/// 订阅实时日志的连接 id 集合（前端进入「实时终端」时订阅、离开时取消）。
fn log_subscribers() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 日志增量读取游标（日志文件名、已读字节偏移）。
fn log_tail_cursor() -> &'static Mutex<(String, u64)> {
    static C: OnceLock<Mutex<(String, u64)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((String::new(), 0)))
}

/// 调用控制面板内部 API（沿用 OpuiRegistry 分派），返回响应体。
fn call_api(
    reg: &Arc<OpuiRegistry>,
    type_name: &str,
    data: serde_json::Value,
) -> Option<serde_json::Value> {
    let handler = reg.get(type_name)?;
    let req = ApiRequest {
        type_name: type_name.to_string(),
        data,
        remote_addr: String::new(),
        headers: Default::default(),
    };
    Some(handler(&req).body)
}

/// 启动实时日志推送线程（仅一次）：每 1 秒增量读取服务端日志并推给订阅连接。
fn ensure_log_tail_thread(reg: Arc<OpuiRegistry>) {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            push_new_logs(&reg);
        });
    });
}

/// 读取新增日志并推给订阅连接（无订阅者时只重置游标，避免回放断线期间的旧日志）。
fn push_new_logs(reg: &Arc<OpuiRegistry>) {
    let subs: Vec<String> = log_subscribers().lock().unwrap().iter().cloned().collect();
    if subs.is_empty() {
        *log_tail_cursor().lock().unwrap() = (String::new(), 0);
        return;
    }
    let (file, offset) = log_tail_cursor().lock().unwrap().clone();
    let Some(resp) = call_api(
        reg,
        "tail_server_logs",
        serde_json::json!({ "file": file, "offset": offset }),
    ) else {
        return;
    };
    let new_file = resp
        .get("file")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let new_offset = resp.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
    *log_tail_cursor().lock().unwrap() = (new_file, new_offset);
    let Some(lines) = resp.get("lines").and_then(|v| v.as_array()) else {
        return;
    };
    if lines.is_empty() {
        return;
    }
    let writers: Vec<(String, WsWriter)> = {
        let g = ws_clients().lock().unwrap();
        subs.iter()
            .filter_map(|id| g.get(id).map(|w| (id.clone(), w.clone())))
            .collect()
    };
    let mut dead: Vec<String> = Vec::new();
    for line in lines {
        let msg = serde_json::json!({ "id": "", "type": "server_log", "data": line }).to_string();
        for (id, w) in &writers {
            if w.send_text(&msg).is_err() && !dead.contains(id) {
                dead.push(id.clone());
            }
        }
    }
    if !dead.is_empty() {
        let mut g = ws_clients().lock().unwrap();
        let mut subs = log_subscribers().lock().unwrap();
        for id in dead {
            g.remove(&id);
            subs.remove(&id);
            runtime_bus::remove_client(&id);
        }
    }
}

/// 注册广播订阅者：把 runtime_bus 的通知按 {id,type,data} 协议推给所有在线连接。
fn register_broadcast_subscriber() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        runtime_bus::register_subscriber(Arc::new(|type_name: &str, data: &serde_json::Value| {
            let msg = serde_json::json!({ "id": "", "type": type_name, "data": data }).to_string();
            if matches!(type_name, "login_event" | "opui_notify") {
                broadcast_to_authed_clients(&msg);
            } else {
                broadcast_to_clients(&msg);
            }
        }));
    });
}

/// 把一条文本消息推给所有在线连接（跳过当前线程的排除集合）；发送失败的连接顺手清理。
fn broadcast_to_clients(msg: &str) {
    broadcast_filtered(msg, false);
}

/// 把一条文本消息推给已鉴权的在线连接（同样跳过排除集合）。
fn broadcast_to_authed_clients(msg: &str) {
    broadcast_filtered(msg, true);
}

fn broadcast_filtered(msg: &str, auth_only: bool) {
    let authed: HashSet<String> = if auth_only {
        authed_clients().lock().unwrap().clone()
    } else {
        HashSet::new()
    };
    let targets: Vec<(String, WsWriter)> = ws_clients()
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| !is_excluded(k))
        .filter(|(k, _)| !auth_only || authed.contains(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut dead: Vec<String> = Vec::new();
    for (id, w) in targets {
        if w.send_text(msg).is_err() {
            dead.push(id);
        }
    }
    if !dead.is_empty() {
        let mut g = ws_clients().lock().unwrap();
        let mut a = authed_clients().lock().unwrap();
        for id in dead {
            g.remove(&id);
            a.remove(&id);
            runtime_bus::remove_client(&id);
        }
    }
}

/// 广播「在线更新」通知（connect / disconnect 时触发）。
fn broadcast_online_update(exclude: &str) {
    with_broadcast_exclude(exclude, || {
        broadcast_to_clients(
            &serde_json::json!({ "id": "", "type": "online_update", "data": {} }).to_string(),
        );
    });
}

/// 读取配置 [管理面板] 跨域 并设置全局 CORS（经 opui 的 get_opui 读取）。
fn apply_cors_config(ctx: &PluginContext) {
    let reg = ctx.opui_registry();
    let Some(handler) = reg.get("get_opui") else {
        return;
    };
    let req = ApiRequest {
        type_name: "get_opui".to_string(),
        data: serde_json::json!({}),
        remote_addr: String::new(),
        headers: Default::default(),
    };
    let resp = handler(&req);
    let cors = resp
        .body
        .get("cors")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    nebula_engine::httpd::set_cors(cors);
    ctx.log(
        "opui",
        &format!("跨域（CORS）：{}", if cors { "启用" } else { "关闭" }),
    );
}

/// WebSocket 协议循环：{id,type,data}。
fn ws_loop(mut conn: WsConn, reg: Arc<OpuiRegistry>, ip: String) {
    let writer = nebula_engine::httpd::current_ws_writer();
    let id = next_client_id();
    runtime_bus::add_client(&id, &ip);
    if let Some(w) = &writer {
        ws_clients().lock().unwrap().insert(id.clone(), w.clone());
    }
    broadcast_online_update(&id);

    loop {
        match conn.read_message() {
            Ok(None) => break,
            Ok(Some(WsMessage::Close)) => {
                if let Some(w) = &writer {
                    let _ = w.send_close();
                } else {
                    let _ = conn.send_close();
                }
                break;
            }
            Ok(Some(WsMessage::Ping(p))) => {
                if let Some(w) = &writer {
                    let _ = w.send_pong(&p);
                } else {
                    let _ = conn.send_pong(&p);
                }
            }
            Ok(Some(WsMessage::Text(t))) => {
                if !handle_ws_text(&mut conn, &writer, &reg, &t, &ip, &id) {
                    break;
                }
            }
            Ok(Some(_)) => {}
            Err(_) => break,
        }
    }

    if let Some(w) = &writer {
        let _ = w.send_close();
        w.shutdown();
    }
    ws_clients().lock().unwrap().remove(&id);
    authed_clients().lock().unwrap().remove(&id);
    runtime_bus::remove_client(&id);
    log_subscribers().lock().unwrap().remove(&id);
    broadcast_online_update(&id);
}

/// 处理一条 WS 文本消息；返回 false 表示应结束连接。
fn handle_ws_text(
    conn: &mut WsConn,
    writer: &Option<WsWriter>,
    reg: &Arc<OpuiRegistry>,
    text: &str,
    ip: &str,
    client_id: &str,
) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return true;
    };
    let id = v
        .get("id")
        .map(|x| x.to_string())
        .unwrap_or_else(|| "\"\"".to_string());
    let type_name = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
    if type_name.is_empty() {
        return true;
    }
    let data = v.get("data").cloned().unwrap_or(serde_json::Value::Null);

    let send = |conn: &mut WsConn, s: &str| -> bool {
        match writer {
            Some(w) => w.send_text(s).is_ok(),
            None => conn.send_text(s).is_ok(),
        }
    };

    if !AUTH_FREE_TYPES.contains(&type_name)
        && crate::misc::panel_auth_required()
        && !client_is_authed(client_id)
    {
        let resp = serde_json::json!({
            "id": serde_json::from_str::<serde_json::Value>(&id).unwrap_or_default(),
            "type": type_name,
            "data": { "status": "error", "error": "unauthorized" }
        });
        return send(conn, &resp.to_string());
    }

    match type_name {
        "ping" => {
            let msg = serde_json::json!({ "id": serde_json::from_str::<serde_json::Value>(&id).unwrap_or_default(), "type": "pong" }).to_string();
            return send(conn, &msg);
        }
        "check_opui_key"
        | "get_opui"
        | "save_opui"
        | "reset_opui_password"
        | "generate_quick_token" => {
            let result = dispatch(reg, type_name, data, ip);
            let authed = match type_name {
                "check_opui_key" => result
                    .get("data")
                    .and_then(|d| d.get("valid"))
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false),
                "get_opui" => result
                    .get("data")
                    .and_then(|d| d.get("has_password"))
                    .and_then(|b| b.as_bool())
                    .map(|has| !has)
                    .unwrap_or(false),
                _ => false,
            };
            if authed {
                authed_clients()
                    .lock()
                    .unwrap()
                    .insert(client_id.to_string());
            }
            if type_name == "check_opui_key" {
                with_broadcast_exclude(client_id, || {
                    if authed {
                        runtime_bus::broadcast_login_event(
                            "admin_login",
                            "OPUI 管理员登录成功",
                            ip,
                        );
                    } else {
                        runtime_bus::broadcast_login_event(
                            "admin_login_fail",
                            "OPUI 登录失败: 密码错误",
                            ip,
                        );
                    }
                });
            }
            let resp = serde_json::json!({
                "id": serde_json::from_str::<serde_json::Value>(&id).unwrap_or_default(),
                "type": type_name,
                "data": result.get("data").cloned().unwrap_or(result)
            });
            return send(conn, &resp.to_string());
        }
        "sub_server_log" => {
            log_subscribers()
                .lock()
                .unwrap()
                .insert(client_id.to_string());
            ensure_log_tail_thread(reg.clone());
        }
        "unsub_server_log" => {
            log_subscribers().lock().unwrap().remove(client_id);
        }
        "dic_delete_confirm_result" => {}
        "ai_tool_approval_result" => {
            ai::resolve_tool_approval(&data);
        }
        "ai_chat" => {
            if let Some(w) = writer.clone() {
                let reg2 = reg.clone();
                let data2 = data.clone();
                let ip2 = ip.to_string();
                let id2 = id.clone();
                std::thread::spawn(move || {
                    let result = dispatch(&reg2, "ai_chat", data2, &ip2);
                    let resp = serde_json::json!({
                        "id": serde_json::from_str::<serde_json::Value>(&id2).unwrap_or_default(),
                        "type": "ai_chat",
                        "data": result.get("data").cloned().unwrap_or(result)
                    });
                    let _ = w.send_text(&resp.to_string());
                });
                return true;
            }
            let result = dispatch(reg, type_name, data, ip);
            let resp = serde_json::json!({
                "id": serde_json::from_str::<serde_json::Value>(&id).unwrap_or_default(),
                "type": type_name,
                "data": result.get("data").cloned().unwrap_or(result)
            });
            return send(conn, &resp.to_string());
        }
        _ => {
            let result = dispatch(reg, type_name, data, ip);
            let resp = serde_json::json!({
                "id": serde_json::from_str::<serde_json::Value>(&id).unwrap_or_default(),
                "type": type_name,
                "data": result.get("data").cloned().unwrap_or(result)
            });
            if !send(conn, &resp.to_string()) {
                return false;
            }
        }
    }
    true
}

fn serve_index() -> HttpResponse {
    match assets::frontend("index.html") {
        Some(data) => {
            let html = String::from_utf8_lossy(data).to_string();
            let patched = if html.contains("<base ") {
                html
            } else if let Some(pos) = html.find("<head>") {
                let insert_at = pos + "<head>".len();
                let mut s = String::with_capacity(html.len() + 32);
                s.push_str(&html[..insert_at]);
                s.push_str("<base href=\"/nebula/\">");
                s.push_str(&html[insert_at..]);
                s
            } else {
                html
            };
            HttpResponse {
                status: 200,
                content_type: "text/html; charset=utf-8".to_string(),
                body: patched.into_bytes(),
            }
        }
        None => HttpResponse::html(PAGE),
    }
}

fn serve_file(path: &str) -> HttpResponse {
    let rel = path.strip_prefix("/nebula/").unwrap_or("");
    let rel = rel.split('?').next().unwrap_or("");
    match assets::frontend(rel) {
        Some(data) => HttpResponse {
            status: 200,
            content_type: nebula_engine::util::mime_type(rel).to_string(),
            body: data.to_vec(),
        },
        None => HttpResponse::not_found(),
    }
}

const PAGE: &str = r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8"><title>Nebula 控制面板</title></head>
<body style="font-family:system-ui,'Microsoft YaHei';background:#0f1115;color:#e6e6e6;padding:24px">
<h1>Nebula 控制面板</h1>
<p>未找到内嵌的前端静态资源（dic/public/opui/index.html）。</p>
</body></html>
"#;
