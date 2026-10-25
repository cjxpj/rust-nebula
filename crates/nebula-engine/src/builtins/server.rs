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
use crate::plugin::{HttpRequest, HttpResponse, RouteRegistry};
use crate::runner::{call_func_with_p, dic_run, dic_run_private, NebulaDic};
use crate::value::{Val, Value};
use crate::ws::{WsConn, WsMessage};
use crate::Result;

/// WS 客户端标签表：`$WS连接` 对象 `设置变量 标签 <标签>` → 该连接的命令通道。
/// 供 `$WS断开 <标签>$` 按账号 / 业务断开（无需持有 WS 句柄，可跨执行回收连接）。
static WS_TAGS: std::sync::LazyLock<Mutex<HashMap<String, std::sync::mpsc::Sender<WsClientCmd>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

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
        reg("创建服务器", 2, false, move |d| {
            create_server(d, &routes)
        });
    }

    // 创建WS <访问路径> <词库路径> [跨域]
    {
        let routes = routes.clone();
        reg("创建WS", 3, false, move |d| create_ws(d, &routes));
    }

    // WS连接 <地址> [自动重连] [心跳毫秒] [请求头JSON]：返回 WS 客户端对象（未连接）。
    // 会话词库 / 注入变量改为对象方法 `设置词库` / `设置变量`，配置完再 `启动`。
    reg("WS连接", 4, false, ws_connect);
    // WS发送 <WS对象> <文本>：向连接发送文本。
    reg("WS发送", 2, false, |d| ws_call_method(d, "发送"));
    // WS断开 <WS对象|标签>：关闭连接（传标签时按 `$WS连接` 注入变量里的 `标签` 查表断开）。
    reg("WS断开", 1, false, ws_close);
    // WS等待 <WS对象> <超时毫秒>：阻塞等待该连接下一条收到的消息文本（超时返回空串）。
    reg("WS等待", 2, false, |d| ws_call_method(d, "等待"));
    // WS请求 <WS对象> <文本> <超时毫秒>：发送文本并阻塞等待下一条收到的消息文本（超时返回空串）。
    reg("WS请求", 3, false, |d| ws_call_method(d, "请求"));
    // WSPing <WS对象>：向连接发送一个 WebSocket Ping 帧（协议级心跳）。
    reg("WSPing", 1, false, |d| ws_call_method(d, "Ping"));

    // 注册路由 <方法> <路径> <词库文件> [触发词]（最多 4 个参数）：把一条 HTTP 路由挂到
    // **进程级全局路由表**（与插件路由 / 库加载器共用）；命中时执行该词库文件的触发词
    // （默认 `main`，即 `[f]main`），注入 `请求方法/请求路径/请求体/请求参数/请求头/远端地址`，输出即响应体
    // （`{`/`[` 开头视为 JSON），`$响应状态$` 可指定状态码。供纯词库库登记回调路径（如飞书）。
    reg("注册路由", 4, false, |d| {
        let method = d.inputs.string(1);
        let path = d.inputs.string(2);
        let file = d.inputs.string(3);
        let trigger = d.inputs.string_default(4, crate::model::MAIN_TRIGGER);
        if method.trim().is_empty() || path.trim().is_empty() || file.trim().is_empty() {
            return Err(EngineError::new(
                "注册路由：方法 / 路径 / 词库文件 不能为空",
            ));
        }
        let routes = httpd::routes();
        routes.unregister(&method, &path);
        let (file2, trigger2) = (file.clone(), trigger.clone());
        routes.register(
            &method,
            &path,
            Arc::new(move |req: &HttpRequest| dispatch_dic_file(&file2, &trigger2, req)),
        );
        Ok(Value::Str(String::new()))
    });
}

/// 执行一个「路由词库」文件并合成响应：注入请求上下文全局变量，输出即响应体。
fn dispatch_dic_file(path: &str, trigger: &str, req: &HttpRequest) -> HttpResponse {
    // 磁盘优先，缺失时回退内嵌库种子（内置库不落盘，见 `imports::read_app_bytes`）。
    let Ok(dic) = NebulaDic::from_file(path) else {
        return HttpResponse::text(format!("词库文件缺失：{}", path));
    };
    let g = &dic.val.root();
    g.set("请求方法", Value::Str(req.method.clone()));
    g.set("请求路径", Value::Str(req.path.clone()));
    g.set(
        "请求体",
        Value::Str(String::from_utf8_lossy(&req.body).into_owned()),
    );
    g.set("远端地址", Value::Str(req.remote_addr.clone()));
    g.set("请求参数", Value::Str(json_map(&req.query)));
    g.set("请求头", Value::Str(json_map(&req.headers)));
    let out = dic_run(&dic, trigger);
    // 词库侧可经 `$响应状态 <码>$` 指定状态码（未设置按 200）；响应头本链路不消费，取走丢弃。
    let st = crate::httpd::take_response_status();
    let _ = crate::httpd::take_response_headers();
    let status = if st == 0 { 200 } else { st };
    let head = out.trim_start();
    let content_type = if head.starts_with('{') || head.starts_with('[') {
        "application/json; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    };
    HttpResponse {
        status,
        content_type: content_type.to_string(),
        body: out.into_bytes(),
    }
}

/// 把字符串映射序列化为 JSON 对象文本（用于注入 `请求头` / `请求参数`）。
fn json_map(m: &std::collections::HashMap<String, String>) -> String {
    serde_json::to_string(m).unwrap_or_else(|_| "{}".to_string())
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

/// 以 `[函数]消息` 派发一条 WS 消息：调用会话词库的全局函数 `消息`，实参为**消息原文**
/// （词库内 `%参数1%` / `%括号0%` 即原文），并把消息类型写入 P 的「类型」。
///
/// **无回退**：不再按消息文本匹配触发词；未定义 `消息` 函数时输出空串（不打印日志）。
fn run_ws_message(
    file: &str,
    req: &HttpRequest,
    writer: &Option<WsWriter>,
    text: &str,
    typ: &str,
) -> String {
    match NebulaDic::from_file(file) {
        Ok(mut dic) => {
            if let Some(w) = writer {
                inject_ws_context(&mut dic, req, w);
            }
            let p = Val::arc();
            p.set("类型", Value::Str(typ.to_string()));
            call_func_with_p(&dic, "消息", &[text.to_string()], p)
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
        .root()
        .set("访问数据", Value::Str(ws_access_json(req)));
    // 2) _WS连接_（原始键写入，绕过下划线规范化）
    dic.val
        .root()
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
    /// 发送一个 WebSocket Ping 帧（协议级心跳）。
    Ping,
}

/// 一条 WS 客户端连接的「收件箱」：读线程把每条收到的消息文本推入，供 `等待` / `请求`
/// 从**其它线程**（词库执行线程）阻塞取用；容量有限（超出丢弃最旧）。
struct WsInbox {
    q: Mutex<std::collections::VecDeque<String>>,
    cv: std::sync::Condvar,
}

impl WsInbox {
    fn new() -> Arc<WsInbox> {
        Arc::new(WsInbox {
            q: Mutex::new(std::collections::VecDeque::new()),
            cv: std::sync::Condvar::new(),
        })
    }

    fn push(&self, msg: String) {
        let mut q = self.q.lock().unwrap();
        if q.len() >= 256 {
            q.pop_front();
        }
        q.push_back(msg);
        self.cv.notify_all();
    }

    /// 阻塞等待下一条消息（`timeout_ms` 毫秒超时返回空串）。
    fn wait(&self, timeout_ms: u64) -> String {
        let mut q = self.q.lock().unwrap();
        if let Some(m) = q.pop_front() {
            return m;
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms.max(1));
        loop {
            let now = std::time::Instant::now();
            if now >= deadline {
                return String::new();
            }
            let (g, t) = self.cv.wait_timeout(q, deadline - now).unwrap();
            q = g;
            if let Some(m) = q.pop_front() {
                return m;
            }
            if t.timed_out() {
                return String::new();
            }
        }
    }
}

/// 构造带自定义请求头的客户端握手请求（`headers` 为 JSON 对象；解析失败则忽略）。
fn client_request(url: &str, headers: Option<&Value>) -> Result<tungstenite::http::Request<()>> {
    use tungstenite::client::IntoClientRequest;
    let mut req = url
        .into_client_request()
        .map_err(|e| EngineError::new(format!("WS连接：{}", e)))?;
    // 原样 JSON 框存下的对象直接使用，省去「序列化 → 解析」。
    let parsed = match headers {
        Some(Value::Str(s)) if s.trim().is_empty() => None,
        Some(Value::Str(s)) => serde_json::from_str::<serde_json::Value>(s).ok(),
        Some(v @ (Value::Map(_) | Value::List(_))) => Some(crate::util::value_to_json(v)),
        Some(v) => serde_json::from_str::<serde_json::Value>(&crate::util::any_to_string(v)).ok(),
        None => None,
    };
    if let Some(serde_json::Value::Object(m)) = parsed {
        for (k, v) in m {
            let Some(val) = v.as_str() else { continue };
            if let (Ok(name), Ok(hv)) = (
                tungstenite::http::header::HeaderName::from_bytes(k.as_bytes()),
                tungstenite::http::header::HeaderValue::from_str(val),
            ) {
                req.headers_mut().insert(name, hv);
            }
        }
    }
    Ok(req)
}

/// `WS连接 <地址> [自动重连] [心跳毫秒] [请求头JSON]`：返回 **WS 客户端对象**（尚未连接），
/// 通过对象方法配置后再 `启动`：
///
/// - `设置词库 <词库路径>`：会话词库（默认 `private/websocket/app.n`）；
/// - `设置变量 <键> <值>`：每次回调注入会话词库实例根的变量（可多次，回调里 `%键%`；
///   键 `标签` 会登记到进程级连接表，供 `$WS断开 <标签>` 跨执行断开）；
/// - `启动`：开始连接（自动重连 / 非自动重连与心跳逻辑同前）；
/// - `发送` / `断开连接` / `Ping` / `等待 <超时毫秒>` / `请求 <文本> <超时毫秒>`。
///
/// 「自动重连」为真时：连接 / 读取都在后台线程，断线后按退避重连（上限 5 秒），
/// 每次连上都会重新执行 `[内部]连接成功`；`WS断开` 停止重连。此时 `启动` 不因连不上而报错。
/// 「心跳毫秒」大于 0 时：每 N 毫秒以 `[内部]心跳` 执行会话词库，输出非空即发往连接。
fn ws_connect(d: &mut DicInputs) -> Result<Value> {
    let addr = d.inputs.string(1);
    if addr.trim().is_empty() {
        return Err(EngineError::new("WS连接：地址不能为空"));
    }
    let auto = d.inputs.bool(2);
    let hb_ms = d.inputs.int(3).max(0) as u64;
    // 请求头可以是 JSON 文本，也可以是原样 JSON 框存下的对象。
    let headers = d
        .inputs
        .get(4)
        .cloned()
        .unwrap_or_else(|| Value::Str(String::new()));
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

    let (tx, rx) = std::sync::mpsc::channel::<WsClientCmd>();
    let stop = Arc::new(AtomicBool::new(false));
    let inbox = WsInbox::new();
    // 连接开始前可改的配置：`设置词库` / `设置变量` 改它，`启动` 读取一次。
    let cfg = Arc::new(Mutex::new(WsClientCfg {
        url,
        auto,
        hb_ms,
        headers,
        dicpath: String::new(),
        inject: HashMap::new(),
    }));
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    let started = Arc::new(AtomicBool::new(false));

    let local = Val::arc();
    local.set("地址", Value::Str(addr));
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    // 设置词库 <词库路径>
    {
        let cfg = cfg.clone();
        fn_map.insert(
            "设置词库".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                cfg.lock().unwrap().dicpath = d.inputs.string(1);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    // 设置变量 <键> <值>（可多次；回调里 `%键%`）
    {
        let cfg = cfg.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let k = d.inputs.string(1);
                if !k.trim().is_empty() {
                    cfg.lock().unwrap().inject.insert(k, d.inputs.string(2));
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    // 启动：按当前配置建立连接（只生效一次）
    {
        let cfg = cfg.clone();
        let tx = tx.clone();
        let stop = stop.clone();
        let inbox = inbox.clone();
        let rx_slot = rx_slot.clone();
        let started = started.clone();
        fn_map.insert(
            "启动".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                if started.swap(true, Ordering::SeqCst) {
                    return Ok(Value::Str(String::new()));
                }
                let (url, auto, hb_ms, headers, path, inject) = {
                    let mut c = cfg.lock().unwrap();
                    let mut path = std::mem::take(&mut c.dicpath);
                    if path.trim().is_empty() {
                        path = "private/websocket/app.n".to_string();
                    }
                    let inject = std::mem::take(&mut c.inject);
                    (
                        c.url.clone(),
                        c.auto,
                        c.hb_ms,
                        c.headers.clone(),
                        path,
                        inject,
                    )
                };
                if path == "private/websocket/app.n" {
                    httpd::release_asset("dic/websocket/app.n", &path);
                }
                let inject_json = serde_json::to_string(&inject).unwrap_or_default();
                // 注入变量里的 `标签`：登记到进程级连接表，供 `$WS断开 <标签>` 跨执行断开。
                if let Some(tag) = inject.get("标签").map(|t| t.trim().to_string()) {
                    if !tag.is_empty() {
                        WS_TAGS.lock().unwrap().insert(tag, tx.clone());
                    }
                }
                let rx = rx_slot.lock().unwrap().take();
                if auto {
                    // 自动重连：连接 / 读取都在后台线程，句柄立即可用。
                    let (tx2, stop2, inbox2) = (tx.clone(), stop.clone(), inbox.clone());
                    let (p, inj, h) = (path.clone(), inject_json.clone(), headers);
                    if let Some(rx) = rx {
                        std::thread::spawn(move || {
                            ws_client_auto(url, p, rx, tx2, stop2, h, inbox2, inj)
                        });
                    }
                } else {
                    let req = client_request(&url, Some(&headers))?;
                    let (mut socket, _resp) = tungstenite::connect(req)
                        .map_err(|e| EngineError::new(format!("WS连接：{}", e)))?;
                    // 切非阻塞：读线程靠 `WouldBlock` 让出，间隙统一处理发送队列。
                    // **不能**用 `SO_RCVTIMEO` 读超时：TLS 流（wss，如 QQ 官方网关）在超时后会话即失效。
                    set_ws_nonblocking(&socket);
                    // 连接成功：以 `[内部]` 触发词执行词库并回发输出。
                    let out = run_ws_client_private(&path, "连接成功", &tx, &inject_json);
                    if !out.is_empty() {
                        let _ = tx.send(WsClientCmd::Text(out));
                    }
                    let (tx2, inbox2) = (tx.clone(), inbox.clone());
                    let (path2, inj) = (path.clone(), inject_json.clone());
                    if let Some(rx) = rx {
                        std::thread::spawn(move || {
                            ws_client_loop(&mut socket, &path2, &rx, &tx2, &inbox2, &inj);
                        });
                    }
                }
                // 协议级心跳：每 hb_ms 毫秒执行 `[内部]心跳` 并把非空输出发往连接。
                if hb_ms > 0 {
                    let (tx2, stop2) = (tx.clone(), stop.clone());
                    let (path2, inj) = (path.clone(), inject_json.clone());
                    std::thread::spawn(move || ws_client_heartbeat(path2, tx2, stop2, hb_ms, inj));
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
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
                // 自动重连：先置停止位，避免读线程退出后立刻重连。
                stop.store(true, Ordering::Relaxed);
                let _ = tx.send(WsClientCmd::Close);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        fn_map.insert(
            "Ping".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = tx.send(WsClientCmd::Ping);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let inbox = inbox.clone();
        fn_map.insert(
            "等待".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let t = d.inputs.int(1).max(0) as u64;
                Ok(Value::Str(inbox.wait(t)))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        let inbox = inbox.clone();
        fn_map.insert(
            "请求".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let text = d.inputs.string(1);
                let t = d.inputs.int(2).max(0) as u64;
                let _ = tx.send(WsClientCmd::Text(text));
                Ok(Value::Str(inbox.wait(t)))
            }) as NasFunc,
        );
    }
    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// `$WS连接` 客户端对象在 `启动` 前可配置的项。
struct WsClientCfg {
    url: String,
    auto: bool,
    hb_ms: u64,
    headers: Value,
    dicpath: String,
    inject: HashMap<String, String>,
}

/// 把底层套接字切为**非阻塞**（`MaybeTlsStream` 为非穷尽枚举）。
///
/// 读线程据此用 `WouldBlock` 取代读超时：`SO_RCVTIMEO` 会让 TLS 流（wss）会话失效，
/// 非阻塞读则是受支持路径（tungstenite 保留 `in_buffer` / `header` 中间态，可续读）。
fn set_ws_nonblocking(ws: &WebSocket<MaybeTlsStream<std::net::TcpStream>>) {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_nonblocking(true);
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_ref().set_nonblocking(true);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        MaybeTlsStream::Rustls(s) => {
            let _ = s.get_ref().set_nonblocking(true);
        }
        _ => {}
    }
}

/// 是否为「暂时无数据」（非致命，可继续）：非阻塞读返回 `WouldBlock`。
fn is_read_timeout(e: &tungstenite::Error) -> bool {
    matches!(
        e,
        tungstenite::Error::Io(io)
            if io.kind() == std::io::ErrorKind::WouldBlock
                || io.kind() == std::io::ErrorKind::TimedOut
    )
}

/// 客户端读线程：独占连接，循环「读超时 → 处理发送队列 → 再读」。
/// 返回 `true` 表示**用户主动断开**（`WS断开` / 句柄方法），返回 `false` 为对端关闭或读失败
/// （自动重连模式下据此重连）。
fn ws_client_loop(
    socket: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    path: &str,
    rx: &std::sync::mpsc::Receiver<WsClientCmd>,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
    inbox: &Arc<WsInbox>,
    inject: &str,
) -> bool {
    loop {
        // 统一写出待发送指令（读线程是唯一写者）。
        let mut closing = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                WsClientCmd::Text(t) => {
                    let _ = socket.send(tungstenite::Message::text(t));
                }
                WsClientCmd::Ping => {
                    let _ = socket.send(tungstenite::Message::Ping(Vec::new().into()));
                }
                WsClientCmd::Close => {
                    let _ = socket.close(None);
                    let _ = socket.flush();
                    closing = true;
                }
            }
        }
        if closing {
            return true;
        }
        // 非阻塞写：`send` 遇 `WouldBlock` 会把帧留在 tungstenite 写缓冲里，这里统一补刷。
        let _ = socket.flush();

        match socket.read() {
            Ok(m) => {
                if m.is_close() {
                    let _ = run_ws_client_private(path, "断开连接", tx, inject);
                    return false;
                }
                if m.is_ping() || m.is_pong() {
                    continue;
                }
                let (text, typ) = match &m {
                    tungstenite::Message::Binary(b) => {
                        (String::from_utf8_lossy(b).to_string(), "二进制消息")
                    }
                    _ => (
                        m.to_text().map(|c| c.to_string()).unwrap_or_default(),
                        "文本消息",
                    ),
                };
                // 同步推入收件箱，供 `等待` / `请求` 从词库执行线程阻塞取用。
                inbox.push(text.clone());
                let out = run_ws_client_message(path, &text, typ, tx, inject);
                if !out.is_empty() {
                    let _ = socket.send(tungstenite::Message::text(out));
                }
            }
            Err(e) if is_read_timeout(&e) => {
                // 暂无数据：让出 CPU，回到循环顶部处理发送队列。
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = run_ws_client_private(path, "断开连接", tx, inject);
                return false;
            }
        }
    }
}

/// 自动重连的后台线程：连接 → 读循环 → 断线退避重连（上限 5 秒），直到用户 `WS断开`。
/// 每次连上都会重新执行 `[内部]连接成功`（词库据此回报连接状态 / 重连后重新注册）。
fn ws_client_auto(
    url: String,
    path: String,
    rx: std::sync::mpsc::Receiver<WsClientCmd>,
    tx: std::sync::mpsc::Sender<WsClientCmd>,
    stop: Arc<AtomicBool>,
    headers: Value,
    inbox: Arc<WsInbox>,
    inject: String,
) {
    let mut retry = 0u32;
    while !stop.load(Ordering::Relaxed) {
        match client_request(&url, Some(&headers)).and_then(|req| {
            tungstenite::connect(req).map_err(|e| EngineError::new(format!("WS连接：{}", e)))
        }) {
            Ok((mut socket, _resp)) => {
                retry = 0;
                set_ws_nonblocking(&socket);
                let out = run_ws_client_private(&path, "连接成功", &tx, &inject);
                if !out.is_empty() {
                    let _ = socket.send(tungstenite::Message::text(out));
                }
                if ws_client_loop(&mut socket, &path, &rx, &tx, &inbox, &inject) {
                    return;
                }
            }
            Err(_) => {}
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // 退避重连（上限 5 秒），分段睡眠以便及时响应断开。
        retry = (retry + 1).min(5);
        let backoff = Duration::from_millis(200u64 * (1u64 << retry.min(5)));
        let deadline = std::time::Instant::now() + backoff;
        while std::time::Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// 协议级心跳线程：每 `hb_ms` 毫秒以 `[内部]心跳` 执行会话词库，输出非空即发往连接。
///
/// 输出为空表示「当前不该发」（如尚未鉴权完成），由词库自行判断；
/// 每轮结束后再以 `[内部]心跳间隔` 问一次会话词库：返回 ≥100 的整数即作为下一轮间隔
/// （供协议在握手帧里下发心跳周期的场景，如 QQ 官方 Hello 的 `heartbeat_interval`）；
/// `WS断开`（停止位）后线程退出。
fn ws_client_heartbeat(
    path: String,
    tx: std::sync::mpsc::Sender<WsClientCmd>,
    stop: Arc<AtomicBool>,
    hb_ms: u64,
    inject: String,
) {
    let mut cur = hb_ms;
    loop {
        // 分段睡眠，便于及时响应断开。
        let deadline = std::time::Instant::now() + Duration::from_millis(cur);
        while std::time::Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let out = run_ws_client_private(&path, "心跳", &tx, &inject);
        if !out.is_empty() {
            let _ = tx.send(WsClientCmd::Text(out));
        }
        // 下一轮间隔（会话词库可随握手帧调整；非法/过小则保持原值）。
        if let Ok(n) = run_ws_client_private(&path, "心跳间隔", &tx, &inject)
            .trim()
            .parse::<u64>()
        {
            if n >= 100 && n != cur {
                cur = n;
            }
        }
    }
}

/// 加载 WS 会话词库：注入 `断开连接` 原生函数，并把「注入变量 JSON」写入实例根
/// （每次回调前 `%名%` 直接可用；同一份会话词库可服务多条连接）。
///
/// 读取走 [`crate::imports::read_app_text`]：磁盘优先，缺失时回退内嵌库种子
/// （库未落盘时也能用 `%库目录%/…` 作为会话词库路径）。
fn load_ws_dic(
    path: &str,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
    inject: &str,
) -> Option<NebulaDic> {
    let content = crate::imports::read_app_text(path)?;
    let mut dic = NebulaDic::from_text(path, &content);
    // 注入变量：写到实例根（`[函数]消息` 的函数帧 / `[内部]` 事件帧都以它为外层帧）。
    if !inject.trim().is_empty() {
        if let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(inject)
        {
            for (k, v) in m {
                let text = match v {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                dic.val.root().set(&k, Value::Str(text));
            }
        }
    }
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
    inject: &str,
) -> String {
    match load_ws_dic(path, tx, inject) {
        Some(dic) => dic_run_private(&dic, trigger),
        None => String::new(),
    }
}

/// 以 `[函数]消息` 派发 WS 客户端收到的一条消息（实参为消息原文，类型写入 P 的「类型」）。
/// **无回退**：不再按消息文本匹配触发词。
fn run_ws_client_message(
    path: &str,
    text: &str,
    typ: &str,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
    inject: &str,
) -> String {
    match load_ws_dic(path, tx, inject) {
        Some(dic) => {
            let p = Val::arc();
            p.set("类型", Value::Str(typ.to_string()));
            call_func_with_p(&dic, "消息", &[text.to_string()], p)
        }
        None => String::new(),
    }
}

/// `WS断开 <WS对象|标签>`：对象直接关闭；标签则按 `$WS连接` 注入变量里的 `标签`
/// 查表断开（用于跨执行 / 按账号回收连接，不必持有句柄）。
fn ws_close(d: &mut DicInputs) -> Result<Value> {
    if matches!(d.inputs.get_cloned(1), Value::Class(_)) {
        return ws_call_method(d, "断开连接");
    }
    let tag = d.inputs.string(1);
    let tag = tag.trim();
    if tag.is_empty() {
        return Err(EngineError::new("WS断开：需要 WS 对象或标签"));
    }
    if let Some(tx) = WS_TAGS.lock().unwrap().remove(tag) {
        let _ = tx.send(WsClientCmd::Close);
    }
    Ok(Value::Str(String::new()))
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
