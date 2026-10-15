//! 服务器族内置函数。
//!
//! `创建服务器` / `创建WS` 属于**字典引擎内置函数**，
//! 随引擎始终可用；端口监听与路由挂载仍由「启动词库」
//! `$创建服务器$ + $服务器.设置路由词库$ + $服务器.启动$` 完成。
//! 底层监听、连接处理、WebSocket 升级与网页词库由 `crate::httpd` / `crate::webdic` 提供。
//!
//! 面板相关函数（`核心服务器`、`设置Ngrok` 及对象方法 `设置BeerFrp`）由 opui 插件注册。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tungstenite::stream::MaybeTlsStream;
use tungstenite::WebSocket;

use crate::builtins::reg;
use crate::error::EngineError;
use crate::httpd::{self, HttpServer, WsWriter};
use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::plugin::{HttpRequest, RouteRegistry};
use crate::runner::{dic_run_private, dic_run_with_p, NebulaDic};
use crate::value::{Val, Value};
use crate::ws::{WsConn, WsMessage};
use crate::Result;

/// 服务器对象扩展方法：由插件注册（如 opui 的 `设置BeerFrp`），构造服务器对象时附加。
/// 入参为 `(词库输入, 该服务器监听地址)`。
type ServerMethod = Arc<dyn Fn(&mut DicInputs, &str) -> Result<Value> + Send + Sync>;

static OBJECT_METHODS: std::sync::OnceLock<Mutex<Vec<(String, ServerMethod)>>> =
    std::sync::OnceLock::new();

fn object_methods() -> &'static Mutex<Vec<(String, ServerMethod)>> {
    OBJECT_METHODS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注册一个服务器对象扩展方法（插件在 `init` 阶段调用；对之后创建的服务器生效）。
pub fn register_object_method(
    name: &str,
    f: impl Fn(&mut DicInputs, &str) -> Result<Value> + Send + Sync + 'static,
) {
    object_methods()
        .lock()
        .unwrap()
        .push((name.to_string(), Arc::new(f)));
}

// ===================== 注册 =====================

/// 注册服务器族内置函数（引擎启动时调用）。
pub fn register() {
    let routes = httpd::routes();

    // 创建服务器 <端口地址> [编译好的词库数据]（最多 2 个参数；地址可省略，取 NEBULA_HTTP_LISTEN 或 127.0.0.1:8080）。
    {
        let routes = routes.clone();
        reg("创建服务器", 2, false, move |d| create_server(d, &routes));
    }

    // 创建WS <访问路径> <词库路径> [跨域]
    {
        let routes = routes.clone();
        reg("创建WS", 3, false, move |d| create_ws(d, &routes));
    }

    // WS连接 <地址> [词库路径=private/websocket/app.n]（最多 2 个参数）：客户端连接 + 词库驱动。
    reg("WS连接", 2, false, ws_connect);
    // WS发送 <WS对象> <文本>：向连接发送文本。
    reg("WS发送", 2, false, |d| ws_call_method(d, "发送"));
    // WS断开 <WS对象>：关闭连接。
    reg("WS断开", 1, false, |d| ws_call_method(d, "断开连接"));
}

// ===================== 创建服务器 =====================

/// `创建服务器`：创建并登记服务器实例（不监听，需再调用对象方法 `启动`）。
fn create_server(d: &mut DicInputs, routes: &Arc<RouteRegistry>) -> Result<Value> {
    let mut addr = d.inputs.string(1);
    if addr.trim().is_empty() {
        addr = default_listen_addr();
    }
    // 不含 ":" 时按纯端口补 ":" 前缀。
    if !addr.contains(':') {
        addr = format!(":{}", addr);
    }

    let srv = httpd::create(&addr, routes.clone());

    // 第二参数：编译好的词库数据（`$编译词库$` 返回 map 的「编译数据」字段，或 `//@资源` 的字节）。
    // 非编译数据时报错。
    let arg = d.inputs.get_cloned(2);
    if !matches!(arg, Value::Null) {
        match extract_compiled_bytes(&arg) {
            Some(bytes) => srv.set_router_compiled(Some(bytes)),
            None => {
                return Err(EngineError::new(
                    "创建服务器：第二个参数必须是编译好的词库数据",
                ))
            }
        }
    }

    // 对象局部变量。
    let local = Val::arc();
    local.set("端口地址", Value::Str(addr.clone()));
    local.set("跨域", Value::Bool(true));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    // 启动 <0>
    {
        let s = srv.clone();
        fn_map.insert(
            "启动".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                s.start().map_err(EngineError::new)?;
                Ok(Value::Str("true".to_string()))
            }) as NasFunc,
        );
    }

    // 设置路由词库 <1>
    {
        let s = srv.clone();
        fn_map.insert(
            "设置路由词库".to_string(),
            Arc::new(move |d: &mut DicInputs| set_router_dic(&s, d)) as NasFunc,
        );
    }

    // 关闭 <0>
    {
        let s = srv.clone();
        fn_map.insert(
            "关闭".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                s.close();
                Ok(Value::Str("true".to_string()))
            }) as NasFunc,
        );
    }

    // 设置变量 <2>
    {
        let s = srv.clone();
        let local = local.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(EngineError::new("服务器.设置变量：变量名不能为空"));
                }
                let val = any_to_string(&d.inputs.get_cloned(2));
                s.set_var(&name, &val);
                local.set(&name, Value::Str(val));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 设置核心服务器 <0>
    {
        let s = srv.clone();
        fn_map.insert(
            "设置核心服务器".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                s.mark_core();
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 设置跨域 <1>
    {
        let local = local.clone();
        fn_map.insert(
            "设置跨域".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let cors = d.inputs.bool(1);
                local.set("跨域", Value::Bool(cors));
                // 按 CORS 开关补跨域响应头；Rust 侧 httpd 为全局 CORS 开关。
                httpd::set_cors(cors);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 插件注册的扩展方法（如 opui 的 `设置BeerFrp`；见 `register_object_method`）。
    {
        let methods: Vec<(String, ServerMethod)> = object_methods()
            .lock()
            .unwrap()
            .iter()
            .map(|(n, f)| (n.clone(), f.clone()))
            .collect();
        for (name, f) in methods {
            let addr = addr.clone();
            fn_map.insert(
                name,
                Arc::new(move |d: &mut DicInputs| f(d, &addr)) as NasFunc,
            );
        }
    }

    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// `服务器.设置路由词库`：支持词库路径（`.n`，缺失时由资源钩子补齐内嵌模板）或源码文本。
fn set_router_dic(srv: &Arc<HttpServer>, d: &mut DicInputs) -> Result<Value> {
    let raw = any_to_string(&d.inputs.get_cloned(1));
    if raw.trim().is_empty() {
        return Err(EngineError::new("服务器.设置路由词库：参数不能为空"));
    }
    if raw.ends_with(".n") {
        if !Path::new(&raw).exists() {
            if let Some(name) = Path::new(&raw).file_name().and_then(|x| x.to_str()) {
                httpd::release_asset(&format!("dic/system/{}", name), &raw);
            }
        }
        if !Path::new(&raw).exists() {
            return Err(EngineError::new(format!(
                "服务器.设置路由词库：词库文件不存在：{}",
                raw
            )));
        }
        srv.set_router_dic(Some(raw));
    } else {
        // 源码文本：编译为词库并序列化，供请求时复用。
        let lines = crate::util::split_lines(raw.as_bytes());
        let bv = crate::parser::build_dic("服务器", &lines);
        match crate::imports::marshal_build_value(&bv) {
            Ok(bytes) => srv.set_router_compiled(Some(bytes)),
            // 无法序列化（含 bot 注入）时回退：落盘为临时词库文件后按路径加载。
            Err(_) => {
                let tmp = temp_dic_path();
                std::fs::write(&tmp, raw.as_bytes())?;
                srv.set_router_dic(Some(tmp));
            }
        }
    }
    Ok(Value::Str(String::new()))
}

// ===================== 创建WS =====================

/// 一个 WS 监听的服务端状态（供路由闭包与方法共享）。
struct WsState {
    path: String,
    file: String,
    cors: bool,
}

/// `创建WS`：注册一个 WebSocket 监听路径并返回 WS 对象；事件触发走词库执行。
fn create_ws(d: &mut DicInputs, routes: &Arc<RouteRegistry>) -> Result<Value> {
    let mut addr = d.inputs.string(1);
    if addr.is_empty() {
        return Err(EngineError::new("创建WS：访问路径不能为空"));
    }
    if !addr.starts_with('/') {
        addr = format!("/{}", addr);
    }
    let dic_path = d.inputs.string(2);
    if dic_path.is_empty() {
        return Err(EngineError::new("创建WS：词库路径不能为空"));
    }
    let cors = if d.inputs.len_ok(&["3"]) {
        d.inputs.bool(3)
    } else {
        true
    };

    // 默认服务端词库不存在时由资源钩子释放内嵌模板。
    if dic_path == "private/websocket/server.n" {
        httpd::release_asset("dic/websocket/server.n", &dic_path);
    }

    let state = Arc::new(Mutex::new(WsState {
        path: addr.clone(),
        file: dic_path.clone(),
        cors,
    }));
    register_ws_route(routes, &addr, state.clone());

    // WS 对象局部变量。
    let local = Val::arc();
    local.set("访问路径", Value::Str(addr.clone()));
    local.set("跨域", Value::Bool(cors));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    // 设置跨域 <1>
    {
        let st = state.clone();
        let local = local.clone();
        fn_map.insert(
            "设置跨域".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let cors = d.inputs.bool(1);
                st.lock().unwrap().cors = cors;
                local.set("跨域", Value::Bool(cors));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 设置词库路径 <1>
    {
        let st = state.clone();
        fn_map.insert(
            "设置词库路径".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let p = d.inputs.string(1);
                if p.is_empty() {
                    return Err(EngineError::new("WS设置词库路径：路径不能为空"));
                }
                st.lock().unwrap().file = p;
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 设置访问路径 <1>
    {
        let st = state.clone();
        let local = local.clone();
        let routes = routes.clone();
        fn_map.insert(
            "设置访问路径".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let mut p = d.inputs.string(1);
                if p.is_empty() {
                    return Err(EngineError::new("WS设置访问路径：路径不能为空"));
                }
                if !p.starts_with('/') {
                    p = format!("/{}", p);
                }
                let old = { st.lock().unwrap().path.clone() };
                st.lock().unwrap().path = p.clone();
                // 先移除旧路径路由，再注册新路径（避免旧路径残留）。
                if !old.is_empty() && old != p {
                    routes.unregister_ws(&old);
                }
                register_ws_route(&routes, &p, st.clone());
                local.set("访问路径", Value::Str(p));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 设置变量 <2>
    {
        let local = local.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(EngineError::new("WS设置变量：变量名不能为空"));
                }
                let val = d.inputs.get_cloned(2);
                local.set(&name, val);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// 在路由表登记一个 WS 监听路径，连接建立后按当前词库路径执行词库。
fn register_ws_route(routes: &Arc<RouteRegistry>, path: &str, state: Arc<Mutex<WsState>>) {
    routes.register_ws(
        path,
        Arc::new(move |conn: WsConn, req: &HttpRequest| {
            let file = state.lock().unwrap().file.clone();
            // 共享写句柄由 HTTP 服务端在处理函数调用前安装（同一 TCP 套接字克隆）。
            let writer = httpd::current_ws_writer();
            ws_serve(conn, &file, req, writer);
        }),
    );
}

/// WS 连接处理：
///
/// - 「连接成功」以 `[内部]` 触发词执行并回发输出；
/// - 逐条消息（文本 / 二进制）以消息文本为触发词执行，执行前注入 `_WS连接_` / `访问数据` / `断开连接`，
///   并把消息类型写入 P 的「类型」；
/// - 断开时以 `[内部]`「断开连接」触发词执行；
/// - 由心跳线程按 `pingPeriod` 发 Ping，并在 `pongWait` 内无任何活动时关闭连接。
fn ws_serve(mut conn: WsConn, file: &str, req: &HttpRequest, writer: Option<WsWriter>) {
    // 活动时间戳 + 心跳线程（仅在有共享写句柄时启用）。
    let activity = Arc::new(AtomicU64::new(now_ms()));
    let running = Arc::new(AtomicBool::new(true));
    if let Some(w) = &writer {
        let w = w.clone();
        let activity = activity.clone();
        let running = running.clone();
        std::thread::spawn(move || ws_heartbeat(w, activity, running));
    }

    // 连接成功（内部触发词）
    let out = run_ws_private_trigger(file, req, &writer, "连接成功");
    if !out.is_empty() {
        send_out(&mut conn, &writer, &out);
    }

    loop {
        match conn.read_message() {
            Ok(None) => {
                run_ws_private_trigger(file, req, &writer, "断开连接");
                break;
            }
            Ok(Some(WsMessage::Close)) => {
                run_ws_private_trigger(file, req, &writer, "断开连接");
                close_ws(&mut conn, &writer);
                break;
            }
            Ok(Some(WsMessage::Ping(p))) => {
                activity.store(now_ms(), Ordering::SeqCst);
                if let Some(w) = &writer {
                    let _ = w.send_pong(&p);
                } else {
                    let _ = conn.send_pong(&p);
                }
            }
            Ok(Some(WsMessage::Pong(_))) => {
                activity.store(now_ms(), Ordering::SeqCst);
            }
            Ok(Some(WsMessage::Binary(b))) => {
                activity.store(now_ms(), Ordering::SeqCst);
                let text = String::from_utf8_lossy(&b).to_string();
                let out = run_ws_message(file, req, &writer, &text, "二进制消息");
                if !out.is_empty() {
                    send_out(&mut conn, &writer, &out);
                }
            }
            Ok(Some(WsMessage::Text(msg))) => {
                activity.store(now_ms(), Ordering::SeqCst);
                let out = run_ws_message(file, req, &writer, &msg, "文本消息");
                if !out.is_empty() {
                    send_out(&mut conn, &writer, &out);
                }
            }
            Err(_) => {
                run_ws_private_trigger(file, req, &writer, "断开连接");
                break;
            }
        }
    }
    running.store(false, Ordering::SeqCst);
}

/// 以 `[内部]` 触发词执行词库，返回输出。
fn run_ws_private_trigger(
    file: &str,
    req: &HttpRequest,
    writer: &Option<WsWriter>,
    trigger: &str,
) -> String {
    match NebulaDic::from_file(file) {
        Ok(mut dic) => {
            if let Some(w) = writer {
                inject_ws_context(&mut dic, req, w);
            }
            dic_run_private(&dic, trigger)
        }
        Err(_) => String::new(),
    }
}

/// 以普通触发词执行词库，把消息类型写入 P 的「类型」。
fn run_ws_message(
    file: &str,
    req: &HttpRequest,
    writer: &Option<WsWriter>,
    trigger: &str,
    typ: &str,
) -> String {
    match NebulaDic::from_file(file) {
        Ok(mut dic) => {
            if let Some(w) = writer {
                inject_ws_context(&mut dic, req, w);
            }
            let p = Val::arc();
            p.set("类型", Value::Str(typ.to_string()));
            dic_run_with_p(&dic, trigger, p)
        }
        Err(_) => String::new(),
    }
}

/// 心跳/空闲看门狗：
/// 每 `WS_PING_PERIOD_MS` 发一次 Ping；若 `WS_PONG_WAIT_MS` 内无任何活动则关闭连接。
fn ws_heartbeat(w: WsWriter, activity: Arc<AtomicU64>, running: Arc<AtomicBool>) {
    let mut next_ping = now_ms() + WS_PING_PERIOD_MS;
    while running.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1000));
        if !running.load(Ordering::SeqCst) {
            break;
        }
        let now = now_ms();
        if now.saturating_sub(activity.load(Ordering::SeqCst)) > WS_PONG_WAIT_MS {
            let _ = w.send_close();
            w.shutdown();
            break;
        }
        if now >= next_ping {
            if w.send_ping().is_err() {
                break;
            }
            next_ping = now + WS_PING_PERIOD_MS;
        }
    }
}

/// 心跳周期（毫秒）：`pongWait * 9 / 10`。
const WS_PONG_WAIT_MS: u64 = 60_000;
const WS_PING_PERIOD_MS: u64 = WS_PONG_WAIT_MS * 9 / 10;

/// 当前 UNIX 毫秒（看门狗用）。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 回发一条文本输出（优先走共享写句柄，保证与广播写入串行化）。
fn send_out(conn: &mut WsConn, writer: &Option<WsWriter>, out: &str) {
    match writer {
        Some(w) => {
            let _ = w.send_text(out);
        }
        None => {
            let _ = conn.send_text(out);
        }
    }
}

/// 关闭当前连接（发关闭帧并关闭套接字，唤醒读取线程）。
fn close_ws(conn: &mut WsConn, writer: &Option<WsWriter>) {
    match writer {
        Some(w) => {
            let _ = w.send_close();
            w.shutdown();
        }
        None => {
            // 无共享句柄时无法主动关闭底层套接字，仅依赖读取线程退回 EOF。
            let _ = conn.send_close();
        }
    }
}

/// 向会话词库注入 WS 上下文：
///   - `访问数据`：连接元信息 JSON（路径 / 来源 / GET / 请求头 / IP / Host）；
///   - `_WS连接_`：连接句柄对象（可调用 `发送` / `断开连接` 方法）；
///   - 原生函数 `断开连接`：关闭当前连接。
fn inject_ws_context(dic: &mut NebulaDic, req: &HttpRequest, writer: &WsWriter) {
    // 1) 访问数据
    dic.val
        .g
        .set("访问数据", Value::Str(ws_access_json(req)));
    // 2) _WS连接_（原始键写入，绕过下划线规范化）
    dic.val
        .g
        .set_raw("_WS连接_", ws_handle_object(req, writer));
    // 3) 原生函数 断开连接（注入到词库自定义函数表，`$断开连接$` 可用）
    let w = writer.clone();
    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        bv.my_func.insert(
            "断开连接".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = w.send_close();
                w.shutdown();
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
}

/// 构造 WS 连接句柄对象（可用对象）。
fn ws_handle_object(req: &HttpRequest, writer: &WsWriter) -> Value {
    let local = Val::arc();
    local.set("访问路径", Value::Str(req.path.clone()));
    local.set("IP", Value::Str(req.remote_addr.clone()));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let w = writer.clone();
        fn_map.insert(
            "发送".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let msg = d.inputs.string(1);
                w.send_text(&msg)
                    .map_err(|e| EngineError::new(format!("WS发送失败：{}", e)))?;
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let w = writer.clone();
        fn_map.insert(
            "断开连接".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = w.send_close();
                w.shutdown();
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 构建 WS 连接的「访问数据」JSON。
fn ws_access_json(req: &HttpRequest) -> String {
    use serde_json::{json, Map, Value as J};
    let mut m = Map::new();
    m.insert("路径".to_string(), json!(req.path));
    m.insert("来源".to_string(), json!(req.method));
    let mut q = Map::new();
    for (k, v) in &req.query {
        q.insert(k.clone(), json!(v));
    }
    m.insert("GET".to_string(), J::Object(q));
    let mut h = Map::new();
    for (k, v) in &req.headers {
        h.insert(k.clone(), json!(v));
    }
    m.insert("请求头".to_string(), J::Object(h));
    m.insert("IP".to_string(), json!(req.remote_addr));
    m.insert(
        "Host".to_string(),
        json!(req.headers.get("host").cloned().unwrap_or_default()),
    );
    serde_json::to_string(&J::Object(m)).unwrap_or_else(|_| "{}".to_string())
}

// ===================== 辅助 =====================

/// 默认监听地址：`NEBULA_HTTP_LISTEN` 或 `127.0.0.1:8080`。
fn default_listen_addr() -> String {
    std::env::var("NEBULA_HTTP_LISTEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "127.0.0.1:8080".to_string())
}

/// 源码文本转临时词库文件路径（`服务器.设置路由词库` 传入源码时用）。
fn temp_dic_path() -> String {
    let dir = std::env::temp_dir();
    let name = format!("nebula_router_{}.n", std::process::id());
    dir.join(name).to_string_lossy().to_string()
}

fn any_to_string(v: &Value) -> String {
    crate::util::any_to_string(v)
}

/// 从入参提取「编译数据」字节：`Value::Bytes`（`//@资源` 编译产物）或
/// `Value::Map` 的「编译数据」字段（`$编译词库$` 返回值）。
fn extract_compiled_bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Bytes(b) if !b.is_empty() => Some((**b).clone()),
        Value::Map(m) => match m.get("编译数据") {
            Some(Value::Bytes(b)) if !b.is_empty() => Some((**b).clone()),
            _ => None,
        },
        _ => None,
    }
}

// ===================== WS 客户端（WS连接 / WS发送 / WS断开）=====================

/// 发送给读线程的指令：文本发送 / 关闭连接。
///
/// 读线程独占底层连接（`read()` 为阻塞调用），外部线程通过 channel 投递待发内容，
/// 由读线程在读超时的间隙统一写出——避免把「单写者」语义误实现为
/// 「整条连接加锁 + 阻塞读持锁」而死锁。
enum WsClientCmd {
    Text(String),
    Close,
}

/// `WS连接 <地址> [词库路径]`：
/// 建立客户端连接，以 `[内部]` 触发词「连接成功」执行词库并回发输出；随后后台读取，
/// 每条消息作为触发词执行词库并把输出回发；消息类型写入 P 的「类型」。
fn ws_connect(d: &mut DicInputs) -> Result<Value> {
    let addr = d.inputs.string(1);
    if addr.trim().is_empty() {
        return Err(EngineError::new("WS连接：地址不能为空"));
    }
    let dicpath = d.inputs.string_default(2, "private/websocket/app.n");
    if dicpath == "private/websocket/app.n" {
        httpd::release_asset("dic/websocket/app.n", &dicpath);
    }
    // 归一化 Scheme 与前缀：wss:// 或 https:// 记为 wss，其余为 ws。
    let scheme = if addr.starts_with("wss://") || addr.starts_with("https://") {
        "wss"
    } else {
        "ws"
    };
    let stripped = addr
        .trim_start_matches("ws://")
        .trim_start_matches("wss://")
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let url = format!("{}://{}", scheme, stripped);
    let (mut socket, _resp) = tungstenite::connect(url.as_str())
        .map_err(|e| EngineError::new(format!("WS连接：{}", e)))?;
    // 设读超时：读线程可在超时间隙统一处理发送队列（避免读写互斥）。
    set_ws_read_timeout(&socket, Duration::from_millis(100));

    let (tx, rx) = std::sync::mpsc::channel::<WsClientCmd>();

    // 连接成功：以 `[内部]` 触发词执行词库并回发输出。
    let out = run_ws_client_private(&dicpath, "连接成功", &tx);
    if !out.is_empty() {
        let _ = tx.send(WsClientCmd::Text(out));
    }

    // 后台读取：把每条消息作为触发词执行词库，输出回发。
    {
        let path = dicpath.clone();
        let tx2 = tx.clone();
        std::thread::spawn(move || ws_client_loop(&mut socket, &path, rx, tx2));
    }

    // 返回 WS 句柄对象（方法：发送 / 断开连接）。
    let local = Val::arc();
    local.set("地址", Value::Str(addr));
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let tx = tx.clone();
        fn_map.insert(
            "发送".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let _ = tx.send(WsClientCmd::Text(d.inputs.string(1)));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        fn_map.insert(
            "断开连接".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = tx.send(WsClientCmd::Close);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// 设置底层套接字读超时（`MaybeTlsStream` 为非穷尽枚举）。
fn set_ws_read_timeout(ws: &WebSocket<MaybeTlsStream<std::net::TcpStream>>, t: Duration) {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(t));
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_ref().set_read_timeout(Some(t));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        MaybeTlsStream::Rustls(s) => {
            let _ = s.get_ref().set_read_timeout(Some(t));
        }
        _ => {}
    }
}

/// 是否为读超时（非致命，可继续）。
fn is_read_timeout(e: &tungstenite::Error) -> bool {
    matches!(
        e,
        tungstenite::Error::Io(io)
            if io.kind() == std::io::ErrorKind::WouldBlock
                || io.kind() == std::io::ErrorKind::TimedOut
    )
}

/// 客户端读线程：独占连接，循环「读超时 → 处理发送队列 → 再读」。
fn ws_client_loop(
    socket: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    path: &str,
    rx: std::sync::mpsc::Receiver<WsClientCmd>,
    tx: std::sync::mpsc::Sender<WsClientCmd>,
) {
    loop {
        // 统一写出待发送指令（读线程是唯一写者）。
        let mut closing = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                WsClientCmd::Text(t) => {
                    let _ = socket.send(tungstenite::Message::text(t));
                }
                WsClientCmd::Close => {
                    let _ = socket.close(None);
                    let _ = socket.flush();
                    closing = true;
                }
            }
        }
        if closing {
            break;
        }

        match socket.read() {
            Ok(m) => {
                if m.is_close() {
                    let _ = run_ws_client_private(path, "断开连接", &tx);
                    break;
                }
                if m.is_ping() || m.is_pong() {
                    continue;
                }
                let (text, typ) = match &m {
                    tungstenite::Message::Binary(b) => {
                        (String::from_utf8_lossy(b).to_string(), "二进制消息")
                    }
                    _ => (m.to_text().map(|c| c.to_string()).unwrap_or_default(), "文本消息"),
                };
                let out = run_ws_client_message(path, &text, typ, &tx);
                if !out.is_empty() {
                    let _ = socket.send(tungstenite::Message::text(out));
                }
            }
            Err(e) if is_read_timeout(&e) => {
                // 读超时：回到循环顶部处理发送队列。
            }
            Err(_) => {
                let _ = run_ws_client_private(path, "断开连接", &tx);
                break;
            }
        }
    }
}

/// 加载 WS 词库并注入 `断开连接`（关闭连接 = 投递 Close 指令）。
fn load_ws_dic(path: &str, tx: &std::sync::mpsc::Sender<WsClientCmd>) -> Option<NebulaDic> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut dic = NebulaDic::from_text(path, &content);
    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        let tx = tx.clone();
        bv.my_func.insert(
            "断开连接".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = tx.send(WsClientCmd::Close);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    Some(dic)
}

/// 以 `[内部]` 触发词执行 WS 词库：用于「连接成功」「断开连接」。
fn run_ws_client_private(
    path: &str,
    trigger: &str,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
) -> String {
    match load_ws_dic(path, tx) {
        Some(dic) => dic_run_private(&dic, trigger),
        None => String::new(),
    }
}

/// 以普通触发词执行 WS 词库，消息类型写入 P 的「类型」。
fn run_ws_client_message(
    path: &str,
    trigger: &str,
    typ: &str,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
) -> String {
    match load_ws_dic(path, tx) {
        Some(dic) => {
            let p = Val::arc();
            p.set("类型", Value::Str(typ.to_string()));
            dic_run_with_p(&dic, trigger, p)
        }
        None => String::new(),
    }
}

/// `WS发送` / `WS断开`：把参数转交给 WS 句柄对象对应方法（连接句柄封装在对象闭包内）。
fn ws_call_method(d: &mut DicInputs, method: &str) -> Result<Value> {
    let obj = d.inputs.get_cloned(1);
    let Value::Class(cls) = obj else {
        return Err(EngineError::new("参数1 WS数据错误"));
    };
    let Some(f) = cls.fn_map.get(method).cloned() else {
        return Err(EngineError::new("参数1 WS数据错误"));
    };
    // 方法入参：[方法名] + 去掉（函数名, WS对象）后的其余参数。
    let mut list = vec![Value::Str(method.to_string())];
    list.extend(d.inputs.list.iter().skip(2).cloned());
    let mut di = DicInputs::new(
        d.dic.clone(),
        d.v.clone(),
        crate::inputs::Args { list },
        d.output.clone(),
    );
    f(&mut di)
}
