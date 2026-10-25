//! 宿主编排动态库（启动器侧的 `nebula_host.dll`）。
//!
//! 引擎归引擎：`nebula.dll`（`nebula-dll`）只对外提供词库引擎能力；本库负责**宿主生命周期**
//! ——创建引擎、装配核心插件、暴露 [`NebulaHostApi`] 能力表给外置插件 DLL，并提供
//! `NebulaHostCreate` / `NebulaHostRun` / `NebulaHostStop` / `NebulaHostServing`。
//!
//! 启动器（`nebula-launcher`）加载本库后：
//!   1. `NebulaHostCreate` 建立引擎与核心插件（cloudtool / dic-loader）；
//!   2. 扫描 `plugins/*/plugin.json`，`LoadLibrary` 各插件 DLL 并调用 `nebula_plugin_init`；
//!   3. `NebulaHostRun` 启动插件，再调用各插件 `nebula_plugin_start`。
//!
//! 插件注册的菜单 / 面板 API 都落在这份唯一的引擎实例里，不会出现「多份注册表」。

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::httpd::WsWriter;
use nebula_engine::ws::{WsConn, WsMessage};
use nebula_engine::{
    funcs, httpd, ApiHandler, ApiRequest, ApiResponse, Engine, EngineConfig, HttpHandler,
    HttpRequest, HttpResponse, MenuGroup, MenuItem, PluginInfo, Value, WsHandler,
};
use nebula_plugin_abi::{
    AssetReleaser, DicFuncCallback, FrpApplyHook, HttpCallback, NebulaBuf, NebulaHostApi,
    NebulaWsCallbacks, ObjectMethodCallback, OpuiCallback, RuntimeBusSubscriber, HOST_ABI_VERSION,
    WS_BINARY, WS_PING, WS_PONG, WS_TEXT,
};

// ===================== 引擎实例 =====================

struct HostState {
    engine: Engine,
}

fn state() -> &'static Mutex<Option<HostState>> {
    static STATE: OnceLock<Mutex<Option<HostState>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

/// 在已创建的引擎上执行只读访问。
fn with_engine<T>(f: impl FnOnce(&Engine) -> T) -> Option<T> {
    let guard = state().lock().ok()?;
    guard.as_ref().map(|s| f(&s.engine))
}

/// 在已创建的引擎上执行可变访问（仅用于启动前安装内置插件）。
fn with_engine_mut<T>(f: impl FnOnce(&mut Engine) -> T) -> Option<T> {
    let mut guard = state().lock().ok()?;
    guard.as_mut().map(|s| f(&mut s.engine))
}

/// 把闭包结果压成 C ABI 的 0 / -1。
fn status(f: impl FnOnce() -> Result<(), String>) -> c_int {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => 0,
        Ok(Err(_)) | Err(_) => -1,
    }
}

// ===================== 内存 =====================

/// 宿主分配器：`len` 字节，所有权交给调用方，最终由 [`api_free_buf`] 释放。
unsafe extern "C" fn api_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let boxed = vec![0u8; len].into_boxed_slice();
    let ptr = boxed.as_ptr() as *mut u8;
    std::mem::forget(boxed);
    ptr
}

unsafe extern "C" fn api_free_buf(buf: NebulaBuf) {
    if buf.ptr.is_null() {
        return;
    }
    let slice = std::ptr::slice_from_raw_parts_mut(buf.ptr, buf.len);
    drop(Box::from_raw(slice));
}

/// 复制一段字节到宿主分配器，返回跨边界的缓冲区。
fn alloc_copy(data: &[u8]) -> NebulaBuf {
    if data.is_empty() {
        return NebulaBuf::empty();
    }
    let ptr = unsafe { api_alloc(data.len()) };
    if ptr.is_null() {
        return NebulaBuf::empty();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    }
    NebulaBuf {
        ptr,
        len: data.len(),
    }
}

/// 复制并释放插件返回的缓冲区。
fn take_buf(buf: NebulaBuf) -> Vec<u8> {
    let out = if buf.ptr.is_null() || buf.len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec()
    };
    if !buf.ptr.is_null() {
        unsafe { api_free_buf(buf) };
    }
    out
}

// ===================== 日志 / 路径 =====================

unsafe extern "C" fn api_log(level: c_int, msg: *const c_char) {
    let text = crate::cstr(msg);
    match level {
        1 => eprintln!("[插件] {}", text),
        2 => eprintln!("[插件][错误] {}", text),
        _ => println!("[插件] {}", text),
    }
}

unsafe extern "C" fn api_app_dir(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let dir = nebula_engine::layout::app_dir_path();
    *out = alloc_copy(dir.to_string_lossy().as_bytes());
    0
}

// ===================== 控制面板 API =====================

#[derive(Clone, Copy)]
struct CallbackCtx {
    cb: OpuiCallback,
    user: usize,
}

unsafe impl Send for CallbackCtx {}
unsafe impl Sync for CallbackCtx {}

/// 把插件回调包成引擎的 `ApiHandler`：JSON 进、JSON 出，panic 不跨边界。
fn invoke_opui(ctx: CallbackCtx, req: &ApiRequest) -> ApiResponse {
    let payload = serde_json::json!({
        "type": req.type_name,
        "data": req.data,
        "remoteAddr": req.remote_addr,
        "headers": req.headers,
    });
    let Ok(c_payload) = std::ffi::CString::new(payload.to_string()) else {
        return ApiResponse::error(400, "请求序列化失败");
    };
    let buf = match catch_unwind(AssertUnwindSafe(|| unsafe {
        (ctx.cb)(ctx.user as *mut c_void, c_payload.as_ptr())
    })) {
        Ok(b) => b,
        Err(_) => return ApiResponse::error(500, "插件回调异常"),
    };
    let bytes = take_buf(buf);
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return ApiResponse::error(500, format!("插件响应不是合法 JSON：{e}")),
    };
    let status = value.get("status").and_then(|v| v.as_u64()).unwrap_or(200) as u16;
    let body = value
        .get("body")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    ApiResponse { status, body }
}

unsafe extern "C" fn api_register_opui_api(
    types_json: *const c_char,
    cb: OpuiCallback,
    user: *mut c_void,
) -> c_int {
    status(|| {
        let text = crate::cstr(types_json);
        let types: Vec<String> =
            serde_json::from_str(&text).map_err(|e| format!("类型列表不是合法 JSON：{e}"))?;
        if types.is_empty() {
            return Err("类型列表为空".to_string());
        }
        let opui = with_engine(|e| e.opui().clone()).ok_or("宿主尚未创建")?;
        let ctx = CallbackCtx {
            cb,
            user: user as usize,
        };
        let handler: ApiHandler = Arc::new(move |req: &ApiRequest| invoke_opui(ctx, req));
        let refs: Vec<&str> = types.iter().map(String::as_str).collect();
        opui.register(&refs, handler);
        Ok(())
    })
}

// ===================== 插件元信息 / 菜单 =====================

/// 把运行时字符串提升为 `'static`：菜单结构使用 `&'static str`，插件集合有限，进程内不回收。
fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

unsafe extern "C" fn api_register_plugin(info_json: *const c_char) -> c_int {
    status(|| {
        let text = crate::cstr(info_json);
        let info: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("插件信息不是合法 JSON：{e}"))?;
        let name = info.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty() {
            return Err("插件信息缺少 name".to_string());
        }
        let version = info
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("0.0.0");
        let description = info
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let deps: Vec<String> = info
            .get("deps")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let registry = with_engine(|e| e.registry()).ok_or("宿主尚未创建")?;
        registry.push_plugin(PluginInfo {
            name: name.to_string(),
            version: version.to_string(),
            description: description.to_string(),
            dependencies: deps,
        });

        if let Some(menus) = info.get("menus") {
            let mut groups = Vec::new();
            if let Some(list) = menus.get("groups").and_then(|v| v.as_array()) {
                for g in list {
                    let id = g.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        continue;
                    }
                    groups.push(MenuGroup::new(
                        leak(id),
                        leak(g.get("title").and_then(|v| v.as_str()).unwrap_or(id)),
                        leak(g.get("icon").and_then(|v| v.as_str()).unwrap_or("")),
                        g.get("order").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    ));
                }
            }
            let mut items = Vec::new();
            if let Some(list) = menus.get("items").and_then(|v| v.as_array()) {
                for it in list {
                    let id = it.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        continue;
                    }
                    items.push(MenuItem::new(
                        leak(id),
                        leak(it.get("title").and_then(|v| v.as_str()).unwrap_or(id)),
                        leak(it.get("icon").and_then(|v| v.as_str()).unwrap_or("")),
                        leak(it.get("group").and_then(|v| v.as_str()).unwrap_or("")),
                        it.get("order").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        leak(it.get("when").and_then(|v| v.as_str()).unwrap_or("")),
                    ));
                }
            }
            registry.push_menus(groups, items);
        }
        Ok(())
    })
}

// ===================== 词库编译 =====================

unsafe extern "C" fn api_compile_dic(path: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<u8>, String> {
        let path = crate::cstr(path);
        let dic = nebula_engine::runner::NebulaDic::from_file(&path).map_err(|e| e.message)?;
        nebula_engine::imports::marshal_build_value(&dic.data).map_err(|e| e.message)
    }));
    match result {
        Ok(Ok(bytes)) => {
            *out = alloc_copy(&bytes);
            0
        }
        Ok(Err(e)) => {
            *out = alloc_copy(e.as_bytes());
            1
        }
        Err(_) => {
            *out = alloc_copy("编译词库发生内部异常".as_bytes());
            2
        }
    }
}

// ===================== WebSocket 句柄 =====================

/// 活跃 WS 连接：句柄 → 线程安全写句柄（可从任意线程发送）。
fn ws_conns() -> &'static Mutex<HashMap<u64, WsWriter>> {
    static CONNS: OnceLock<Mutex<HashMap<u64, WsWriter>>> = OnceLock::new();
    CONNS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 连接句柄自增序号（不复用，避免插件拿旧句柄误发到新连接）。
fn next_ws_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::SeqCst)
}

/// 插件 WS 回调上下文。
#[derive(Clone, Copy)]
struct WsCtx {
    cb: NebulaWsCallbacks,
    user: usize,
}

unsafe extern "C" fn api_register_ws(
    path: *const c_char,
    cb: NebulaWsCallbacks,
    user: *mut c_void,
) -> c_int {
    status(|| {
        let path = crate::cstr(path);
        if path.trim().is_empty() {
            return Err("WS 路由路径不能为空".to_string());
        }
        let http = with_engine(|e| e.http().clone()).ok_or("宿主尚未创建")?;
        let ctx = WsCtx {
            cb,
            user: user as usize,
        };
        let handler: WsHandler =
            Arc::new(move |conn: WsConn, req: &HttpRequest| ws_serve(ctx, conn, req));
        http.register_ws(&path, handler);
        Ok(())
    })
}

/// 连接主循环：宿主负责收发帧与句柄生命周期，事件转交插件回调。
fn ws_serve(ctx: WsCtx, mut conn: WsConn, req: &HttpRequest) {
    let Some(writer) = nebula_engine::httpd::current_ws_writer() else {
        let _ = conn.send_close();
        return;
    };
    let id = next_ws_id();
    ws_conns().lock().unwrap().insert(id, writer.clone());

    let req_json = serde_json::json!({
        "path": req.path,
        "query": req.query,
        "headers": req.headers,
        "remoteAddr": req.remote_addr,
    });

    let accepted = match ctx.cb.on_open {
        Some(f) => match std::ffi::CString::new(req_json.to_string()) {
            Ok(c) => catch_unwind(AssertUnwindSafe(|| unsafe {
                f(ctx.user as *mut c_void, id, c.as_ptr()) == 0
            }))
            .unwrap_or(false),
            Err(_) => false,
        },
        None => true,
    };

    if accepted {
        loop {
            match conn.read_message() {
                Ok(Some(WsMessage::Text(text))) => {
                    if notify_ws(ctx, id, WS_TEXT, text.as_bytes()) {
                        break;
                    }
                }
                Ok(Some(WsMessage::Binary(data))) => {
                    if notify_ws(ctx, id, WS_BINARY, &data) {
                        break;
                    }
                }
                Ok(Some(WsMessage::Ping(payload))) => {
                    // 传输层自动回 Pong；插件只收到通知，无需自行回复。
                    let _ = writer.send_pong(&payload);
                    if notify_ws(ctx, id, WS_PING, &payload) {
                        break;
                    }
                }
                Ok(Some(WsMessage::Pong(payload))) => {
                    if notify_ws(ctx, id, WS_PONG, &payload) {
                        break;
                    }
                }
                Ok(Some(WsMessage::Close)) | Ok(None) | Err(_) => break,
            }
        }
    }

    if let Some(f) = ctx.cb.on_close {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            f(ctx.user as *mut c_void, id)
        }));
    }
    let _ = writer.send_close();
    writer.shutdown();
    ws_conns().lock().unwrap().remove(&id);
}

/// 转交一条消息；返回 true 表示插件要求关闭连接。
fn notify_ws(ctx: WsCtx, id: u64, kind: u32, data: &[u8]) -> bool {
    let Some(f) = ctx.cb.on_message else {
        return false;
    };
    let ptr = if data.is_empty() {
        std::ptr::null()
    } else {
        data.as_ptr()
    };
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        f(ctx.user as *mut c_void, id, kind, ptr, data.len())
    })) {
        Ok(rc) => rc != 0,
        Err(_) => true,
    }
}

fn ws_writer(conn: u64) -> Option<WsWriter> {
    ws_conns().lock().unwrap().get(&conn).cloned()
}

unsafe extern "C" fn api_ws_send_text(conn: u64, text: *const c_char) -> c_int {
    let Some(writer) = ws_writer(conn) else {
        return -1;
    };
    let text = crate::cstr(text);
    match writer.send_text(&text) {
        Ok(()) => 0,
        Err(_) => -2,
    }
}

unsafe extern "C" fn api_ws_send_binary(conn: u64, data: *const u8, len: usize) -> c_int {
    let Some(writer) = ws_writer(conn) else {
        return -1;
    };
    let bytes = if data.is_null() || len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(data, len)
    };
    match writer.send_binary(bytes) {
        Ok(()) => 0,
        Err(_) => -2,
    }
}

unsafe extern "C" fn api_ws_ping(conn: u64) -> c_int {
    let Some(writer) = ws_writer(conn) else {
        return -1;
    };
    match writer.send_ping() {
        Ok(()) => 0,
        Err(_) => -2,
    }
}

unsafe extern "C" fn api_ws_pong(conn: u64, data: *const u8, len: usize) -> c_int {
    let Some(writer) = ws_writer(conn) else {
        return -1;
    };
    let bytes = if data.is_null() || len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(data, len)
    };
    match writer.send_pong(bytes) {
        Ok(()) => 0,
        Err(_) => -2,
    }
}

unsafe extern "C" fn api_ws_close(conn: u64) -> c_int {
    let Some(writer) = ws_writer(conn) else {
        return -1;
    };
    let _ = writer.send_close();
    writer.shutdown();
    0
}

// ===================== HTTP 路由 =====================

/// 插件 HTTP 回调上下文。
#[derive(Clone, Copy)]
struct HttpCtx {
    cb: HttpCallback,
    user: usize,
}

unsafe extern "C" fn api_register_http_route(
    method: *const c_char,
    path: *const c_char,
    cb: HttpCallback,
    user: *mut c_void,
) -> c_int {
    status(|| {
        let method = crate::cstr(method);
        let path = crate::cstr(path);
        if path.trim().is_empty() {
            return Err("HTTP 路由路径不能为空".to_string());
        }
        let http = with_engine(|e| e.http().clone()).ok_or("宿主尚未创建")?;
        let ctx = HttpCtx {
            cb,
            user: user as usize,
        };
        let handler: HttpHandler = Arc::new(move |req: &HttpRequest| invoke_http(ctx, req));
        http.register(&method, &path, handler);
        Ok(())
    })
}

/// 把插件回调包装成引擎的 `HttpHandler`：请求上下文转 JSON，响应体按字节返回。
fn invoke_http(ctx: HttpCtx, req: &HttpRequest) -> HttpResponse {
    let query = serde_json::to_string(&req.query).unwrap_or_else(|_| "{}".to_string());
    let headers = serde_json::to_string(&req.headers).unwrap_or_else(|_| "{}".to_string());
    let (Ok(method), Ok(path), Ok(query), Ok(headers), Ok(remote)) = (
        std::ffi::CString::new(req.method.as_str()),
        std::ffi::CString::new(req.path.as_str()),
        std::ffi::CString::new(query),
        std::ffi::CString::new(headers),
        std::ffi::CString::new(req.remote_addr.as_str()),
    ) else {
        return HttpResponse {
            status: 500,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: b"invalid request context".to_vec(),
        };
    };
    let body_ptr = if req.body.is_empty() {
        std::ptr::null()
    } else {
        req.body.as_ptr()
    };
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        (ctx.cb)(
            ctx.user as *mut c_void,
            method.as_ptr(),
            path.as_ptr(),
            query.as_ptr(),
            headers.as_ptr(),
            remote.as_ptr(),
            body_ptr,
            req.body.len(),
        )
    }));
    match result {
        Ok(resp) => {
            let content_type = String::from_utf8_lossy(&take_buf(resp.content_type)).into_owned();
            let body = take_buf(resp.body);
            HttpResponse {
                status: resp.status,
                content_type: if content_type.is_empty() {
                    "application/octet-stream".to_string()
                } else {
                    content_type
                },
                body,
            }
        }
        Err(_) => HttpResponse {
            status: 500,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: b"plugin panic".to_vec(),
        },
    }
}

// ===================== runtime_bus =====================

/// 广播订阅上下文。
#[derive(Clone, Copy)]
struct BusCtx {
    cb: RuntimeBusSubscriber,
    user: usize,
}

unsafe extern "C" fn api_runtime_bus_subscribe(cb: RuntimeBusSubscriber, user: *mut c_void) -> u64 {
    let ctx = BusCtx {
        cb,
        user: user as usize,
    };
    nebula_engine::runtime_bus::register_subscriber_with_id(Arc::new(
        move |type_name: &str, data: &serde_json::Value| {
            let Ok(t) = std::ffi::CString::new(type_name) else {
                return;
            };
            let Ok(d) = std::ffi::CString::new(data.to_string()) else {
                return;
            };
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                (ctx.cb)(ctx.user as *mut c_void, t.as_ptr(), d.as_ptr())
            }));
        },
    ))
}

unsafe extern "C" fn api_runtime_bus_unsubscribe(id: u64) {
    nebula_engine::runtime_bus::unregister_subscriber(id);
}

unsafe extern "C" fn api_runtime_bus_broadcast(type_name: *const c_char, data_json: *const c_char) {
    let type_name = crate::cstr(type_name);
    let data: serde_json::Value =
        serde_json::from_str(&crate::cstr(data_json)).unwrap_or(serde_json::Value::Null);
    nebula_engine::runtime_bus::broadcast(&type_name, &data);
}

unsafe extern "C" fn api_runtime_bus_emit(
    event: *const c_char,
    data_json: *const c_char,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let event = crate::cstr(event);
    let data: serde_json::Value =
        serde_json::from_str(&crate::cstr(data_json)).unwrap_or(serde_json::Value::Null);
    let value = nebula_engine::runtime_bus::emit(&event, &data)
        .into_iter()
        .next()
        .unwrap_or(serde_json::Value::Null);
    match serde_json::to_vec(&value) {
        Ok(bytes) => {
            *out = alloc_copy(&bytes);
            0
        }
        Err(_) => {
            *out = NebulaBuf::empty();
            1
        }
    }
}

unsafe extern "C" fn api_runtime_bus_add_client(id: *const c_char, ip: *const c_char) {
    let id = crate::cstr(id);
    let ip = crate::cstr(ip);
    nebula_engine::runtime_bus::add_client(&id, &ip);
}

unsafe extern "C" fn api_runtime_bus_remove_client(id: *const c_char) {
    let id = crate::cstr(id);
    nebula_engine::runtime_bus::remove_client(&id);
}

unsafe extern "C" fn api_runtime_bus_clients(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let list: Vec<serde_json::Value> = nebula_engine::runtime_bus::clients()
        .iter()
        .map(|c| c.to_json())
        .collect();
    let bytes = serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec());
    *out = alloc_copy(&bytes);
    0
}

// ===================== runtime_bus 定时任务 =====================

/// 把任务操作结果写成 JSON 信封。
fn task_envelope(result: Result<serde_json::Value, String>, out: *mut NebulaBuf) -> c_int {
    let ok = result.is_ok();
    let value = match result {
        Ok(v) => serde_json::json!({ "ok": true, "data": v }),
        Err(e) => serde_json::json!({ "ok": false, "error": e }),
    };
    unsafe {
        *out = alloc_copy(&serde_json::to_vec(&value).unwrap_or_default());
    }
    if ok {
        0
    } else {
        1
    }
}

unsafe extern "C" fn api_runtime_bus_tasks(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let list: Vec<serde_json::Value> = nebula_engine::runtime_bus::list_tasks()
        .iter()
        .map(|t| t.to_json())
        .collect();
    *out = alloc_copy(&serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec()));
    0
}

unsafe extern "C" fn api_runtime_bus_add_task(
    dic: *const c_char,
    trigger: *const c_char,
    interval: *const c_char,
    once: c_int,
    run_at_start: c_int,
    async_exec: c_int,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let result = nebula_engine::runtime_bus::add_task_scheduled(
        &crate::cstr(dic),
        &crate::cstr(trigger),
        &crate::cstr(interval),
        once != 0,
        run_at_start != 0,
        async_exec != 0,
    )
    .map(|id| serde_json::json!({ "id": id }));
    task_envelope(result, out)
}

unsafe extern "C" fn api_runtime_bus_remove_task(id: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let result =
        nebula_engine::runtime_bus::remove_task(&crate::cstr(id)).map(|_| serde_json::Value::Null);
    task_envelope(result, out)
}

unsafe extern "C" fn api_runtime_bus_set_task_enabled(
    id: *const c_char,
    on: c_int,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let result = nebula_engine::runtime_bus::set_task_enabled(&crate::cstr(id), on != 0)
        .map(|_| serde_json::Value::Null);
    task_envelope(result, out)
}

unsafe extern "C" fn api_runtime_bus_run_task(id: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let result =
        nebula_engine::runtime_bus::run_task(&crate::cstr(id)).map(serde_json::Value::String);
    task_envelope(result, out)
}

// ===================== 词库编译缓存 / 线程变量 =====================

unsafe extern "C" fn api_imports_dic_cache(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let list: Vec<serde_json::Value> = nebula_engine::imports::list_dic_cache()
        .into_iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name,
                "dic_path": c.dic_path,
                "size": c.size,
                "mod_time": c.mod_time,
                "deps": c.deps,
            })
        })
        .collect();
    *out = alloc_copy(&serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec()));
    0
}

unsafe extern "C" fn api_imports_remove_dic_cache(
    name: *const c_char,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let result = nebula_engine::imports::remove_dic_cache(&crate::cstr(name))
        .map(|_| serde_json::Value::Null)
        .map_err(|e| e.message);
    task_envelope(result, out)
}

unsafe extern "C" fn api_imports_clear_dic_cache(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    nebula_engine::imports::clear_dic_cache(&nebula_engine::imports::dic_cache_dir());
    task_envelope(Ok(serde_json::Value::Null), out)
}

unsafe extern "C" fn api_thread_vars(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let mut map = serde_json::Map::new();
    for (k, v) in nebula_engine::value::global_var().get_all() {
        map.insert(k, v.to_json());
    }
    *out = alloc_copy(
        &serde_json::to_vec(&serde_json::Value::Object(map)).unwrap_or_else(|_| b"{}".to_vec()),
    );
    0
}

unsafe extern "C" fn api_thread_var_set(
    key: *const c_char,
    value: *const c_char,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let key = crate::cstr(key);
    if key.trim().is_empty() {
        return task_envelope(Err("线程变量键不能为空".to_string()), out);
    }
    nebula_engine::value::global_var().set(&key, Value::Str(crate::cstr(value)));
    task_envelope(Ok(serde_json::Value::Null), out)
}

unsafe extern "C" fn api_thread_var_del(key: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let key = crate::cstr(key);
    if key.trim().is_empty() {
        return task_envelope(Err("线程变量键不能为空".to_string()), out);
    }
    nebula_engine::value::delete_thread_var(&key);
    task_envelope(Ok(serde_json::Value::Null), out)
}

unsafe extern "C" fn api_thread_vars_clear(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    nebula_engine::value::clear_thread_vars();
    task_envelope(Ok(serde_json::Value::Null), out)
}

// ===================== 词库调试 =====================

use std::time::Duration;

use nebula_engine::model::BuildWarning;
use nebula_engine::runner::{
    dic_has_trigger, dic_run_with_p, dic_run_with_p_cancel, NebulaDic, RunCancel,
};
use nebula_engine::value;
use nebula_engine::dic_debug;
/// 执行 `.n` 词库并返回面板调试结果。
fn debug_exec(req: &serde_json::Value) -> Result<serde_json::Value, String> {
    let path = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let inline = req.get("content").and_then(|v| v.as_str());
    let trigger = req.get("trigger").and_then(|v| v.as_str()).unwrap_or("");
    let timeout_ms = req.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(0);
    let g = req
        .get("g")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let resolved_rel = if path.is_empty() {
        "private/doc_example.n"
    } else {
        path
    };
    let resolved = nebula_engine::layout::app_dir_path().join(resolved_rel);
    let resolved_str = resolved.to_string_lossy().to_string();
    let content = match inline {
        Some(text) => text.to_string(),
        // 与内置实现 `read_text` 一致：按字节读取后做有损 UTF-8 解码，
        // 避免 GBK / ANSI 保存的词库在动态路径下直接报「不是合法 UTF-8」。
        None => match std::fs::read(&resolved) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => return Err(format!("词库加载失败: {}", e)),
        },
    };

    let dic = if inline.is_some() {
        NebulaDic::from_text(&resolved_str, &content)
    } else {
        NebulaDic::from_file(&resolved_str).map_err(|e| format!("词库加载失败: {}", e))?
    };

    let warnings = warnings_value(&dic.data.warnings);
    if dic.data.warnings.iter().any(|w| w.level == "error") {
        return Ok(serde_json::json!({
            "output": "",
            "timedOut": false,
            "segments": [],
            "warnings": warnings,
            "compileError": "编译存在错误，无法运行",
            "fellBack": false,
            "triggerMissLine": 1,
            "triggerMissWarning": "",
            "respStatus": "200",
            "respHeaders": [],
            "errorLine": 0,
        }));
    }

    // 注入全局变量 G。
    for (k, v) in &g {
        dic.val
            .root()
            .set(k, Value::Str(v.as_str().unwrap_or("").to_string()));
    }

    // 清空上一次运行遗留的响应头收集器。
    let _ = httpd::take_response_headers();

    let arc = Arc::new(dic);
    let fell_back = !dic_has_trigger(&content, trigger);
    let p = value::Val::arc();
    let (output, timed_out) = run_n_timeout(&arc, trigger, timeout_ms, p.clone());

    let resp_headers: Vec<serde_json::Value> = httpd::take_response_headers()
        .into_iter()
        .map(|(k, v)| serde_json::json!({ "key": k, "value": v }))
        .collect();
    let resp_status = {
        let status = httpd::take_response_status();
        if status == 0 {
            "200".to_string()
        } else {
            status.to_string()
        }
    };

    Ok(serde_json::json!({
        "output": output,
        "timedOut": timed_out,
        "segments": nebula_engine::output_segments::parse(&output),
        "warnings": warnings,
        "compileError": "",
        "fellBack": fell_back,
        "triggerMissLine": trigger_miss_line(&arc),
        "triggerMissWarning": dic_debug::trigger_miss_warning(trigger),
        "respStatus": resp_status,
        "respHeaders": resp_headers,
        "errorLine": error_line(&output),
    }))
}

/// 执行 `.n` 词库并按超时回收（含局部变量表 P）。
fn run_n_timeout(
    dic: &Arc<NebulaDic>,
    trigger: &str,
    timeout_ms: u64,
    p: Arc<value::Val>,
) -> (String, bool) {
    if timeout_ms == 0 {
        return (dic_run_with_p(dic, trigger, p), false);
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d = dic.clone();
    let t = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let out = dic_run_with_p_cancel(&d, &t, p, &cancel2);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(o) => (o, false),
        Err(_) => {
            cancel.cancel();
            (String::new(), true)
        }
    }
}

/// 触发词未命中告警的定位行。
fn trigger_miss_line(dic: &NebulaDic) -> i64 {
    for e in dic.data.dic.iter() {
        if e.trigger_line > 0 {
            return e.trigger_line;
        }
    }
    1
}

/// 输出中的错误行号标记 `(line:N)`。
fn error_line(output: &str) -> i64 {
    let Some(i) = output.find("(line:") else {
        return 0;
    };
    let digits: String = output[i + 6..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().unwrap_or(0)
}

/// 编译诊断 → JSON 数组。
fn warnings_value(ws: &[BuildWarning]) -> serde_json::Value {
    serde_json::Value::Array(
        ws.iter()
            .map(|w| {
                serde_json::json!({
                    "code": w.code,
                    "line": w.line,
                    "column": w.column,
                    "file": w.file,
                    "text": w.text,
                    "level": w.level,
                })
            })
            .collect(),
    )
}

unsafe extern "C" fn api_dic_debug_exec(req_json: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let text = crate::cstr(req_json);
    // 词库执行会运行用户脚本，panic 不能跨越 C ABI 边界。
    let result = catch_unwind(AssertUnwindSafe(|| {
        let req: serde_json::Value =
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        debug_exec(&req)
    }));
    let (payload, rc) = match result {
        Ok(Ok(data)) => (serde_json::json!({ "ok": true, "data": data }), 0),
        Ok(Err(e)) => (serde_json::json!({ "ok": false, "error": e }), 1),
        Err(_) => (
            serde_json::json!({ "ok": false, "error": "词库执行异常：panic 已被捕获" }),
            1,
        ),
    };
    *out = alloc_copy(&serde_json::to_vec(&payload).unwrap_or_default());
    rc
}

unsafe extern "C" fn api_dic_web_debug(req_json: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let req: serde_json::Value =
        serde_json::from_str(&crate::cstr(req_json)).unwrap_or(serde_json::Value::Null);
    let path = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let timeout_ms = req.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(0);
    let (payload, rc) = match nebula_engine::web_debug_panel::run(path, timeout_ms) {
        Ok(data) => (serde_json::json!({ "ok": true, "data": data }), 0),
        Err(e) => (serde_json::json!({ "ok": false, "error": e }), 1),
    };
    *out = alloc_copy(&serde_json::to_vec(&payload).unwrap_or_default());
    rc
}

unsafe extern "C" fn api_sandbox_scan(text: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let list = nebula_engine::sandbox::scan(&crate::cstr(text));
    *out = alloc_copy(&serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec()));
    0
}

// ===================== funcs =====================

/// 把一次字典函数调用的参数（跳过函数名）序列化为 JSON 数组。
fn dic_args_json(inputs: &nebula_engine::inputs::DicInputs) -> String {
    let items: Vec<serde_json::Value> = inputs
        .inputs
        .list
        .iter()
        .skip(1)
        .map(|v| v.to_json())
        .collect();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// 解析插件返回的 JSON 信封。
fn parse_func_envelope(bytes: &[u8]) -> Result<Value, nebula_engine::EngineError> {
    let envelope: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| nebula_engine::EngineError::new(format!("插件函数响应不是合法 JSON：{e}")))?;
    if envelope.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        let data = envelope
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        Ok(nebula_engine::util::json_to_value(&data))
    } else {
        Err(nebula_engine::EngineError::new(
            envelope
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("插件函数返回错误"),
        ))
    }
}

/// 调用插件字典函数回调并解析结果。
fn invoke_dic_cb(
    cb: DicFuncCallback,
    user: usize,
    args_json: &str,
) -> Result<Value, nebula_engine::EngineError> {
    let Ok(c) = std::ffi::CString::new(args_json) else {
        return Err(nebula_engine::EngineError::new("参数含非法空字节"));
    };
    let buf = match catch_unwind(AssertUnwindSafe(|| unsafe {
        (cb)(user as *mut c_void, c.as_ptr())
    })) {
        Ok(b) => b,
        Err(_) => return Err(nebula_engine::EngineError::new("插件函数回调异常")),
    };
    parse_func_envelope(&take_buf(buf))
}

/// 调用插件服务器对象方法回调并解析结果。
fn invoke_object_cb(
    cb: ObjectMethodCallback,
    user: usize,
    addr: &str,
    args_json: &str,
) -> Result<Value, nebula_engine::EngineError> {
    let (Ok(a), Ok(j)) = (
        std::ffi::CString::new(addr),
        std::ffi::CString::new(args_json),
    ) else {
        return Err(nebula_engine::EngineError::new("参数含非法空字节"));
    };
    let buf = match catch_unwind(AssertUnwindSafe(|| unsafe {
        (cb)(user as *mut c_void, a.as_ptr(), j.as_ptr())
    })) {
        Ok(b) => b,
        Err(_) => return Err(nebula_engine::EngineError::new("插件对象方法回调异常")),
    };
    parse_func_envelope(&take_buf(buf))
}

unsafe extern "C" fn api_register_dic_func(
    name: *const c_char,
    l: u32,
    unlimited: c_int,
    cb: DicFuncCallback,
    user: *mut c_void,
) -> c_int {
    status(|| {
        let name = crate::cstr(name);
        if name.trim().is_empty() {
            return Err("函数名不能为空".to_string());
        }
        let u = user as usize;
        funcs::register(&name, l, unlimited != 0, move |d| {
            let args = dic_args_json(d);
            invoke_dic_cb(cb, u, &args)
        });
        Ok(())
    })
}

unsafe extern "C" fn api_unregister_dic_func(name: *const c_char) {
    let name = crate::cstr(name);
    funcs::unregister(&name);
}

unsafe extern "C" fn api_list_dic_funcs(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let list: Vec<serde_json::Value> = funcs::list_funcs()
        .into_iter()
        .map(|(name, l)| serde_json::json!({ "name": name, "l": l }))
        .collect();
    *out = alloc_copy(&serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec()));
    0
}

unsafe extern "C" fn api_call_dic_func(
    name: *const c_char,
    args_json: *const c_char,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let name = crate::cstr(name);
    let parsed: serde_json::Value =
        serde_json::from_str(&crate::cstr(args_json)).unwrap_or(serde_json::Value::Null);
    let arr = parsed.as_array().cloned().unwrap_or_default();
    let mut args: Vec<Value> = Vec::with_capacity(arr.len() + 1);
    args.push(Value::Str(name.clone()));
    for v in arr {
        args.push(nebula_engine::util::json_to_value(&v));
    }
    let (found, envelope) = match funcs::call_func(&name, args) {
        None => (
            false,
            serde_json::json!({ "ok": false, "error": "函数未注册" }),
        ),
        Some(Ok(v)) => (true, serde_json::json!({ "ok": true, "data": v.to_json() })),
        Some(Err(e)) => (true, serde_json::json!({ "ok": false, "error": e.message })),
    };
    *out = alloc_copy(&serde_json::to_vec(&envelope).unwrap_or_else(|_| b"{}".to_vec()));
    if found {
        0
    } else {
        1
    }
}

unsafe extern "C" fn api_register_plugin_var(
    key: *const c_char,
    cb: DicFuncCallback,
    user: *mut c_void,
) -> c_int {
    status(|| {
        let key = crate::cstr(key);
        if key.trim().is_empty() {
            return Err("插件变量键不能为空".to_string());
        }
        let u = user as usize;
        funcs::register_value(
            &key,
            Arc::new(move |_d, args: &[String]| {
                let json = serde_json::to_string(args).unwrap_or_else(|_| "[]".to_string());
                invoke_dic_cb(cb, u, &json)
            }),
        );
        Ok(())
    })
}

unsafe extern "C" fn api_register_object_method(
    name: *const c_char,
    cb: ObjectMethodCallback,
    user: *mut c_void,
) -> c_int {
    status(|| {
        let name = crate::cstr(name);
        if name.trim().is_empty() {
            return Err("对象方法名不能为空".to_string());
        }
        let u = user as usize;
        nebula_engine::register_object_method(&name, move |d, addr| {
            let args = dic_args_json(d);
            invoke_object_cb(cb, u, addr, &args)
        });
        Ok(())
    })
}

// ===================== httpd =====================

/// 运行期服务器转 JSON。
fn server_json(s: &httpd::HttpServer) -> serde_json::Value {
    serde_json::json!({
        "addr": s.addr(),
        "running": s.is_running(),
        "core": s.is_core(),
        "webRoot": s.web_root().unwrap_or_default(),
        "routerDic": s.router_dic().unwrap_or_default(),
    })
}

unsafe extern "C" fn api_httpd_servers(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let list: Vec<serde_json::Value> = httpd::all().iter().map(|s| server_json(s)).collect();
    *out = alloc_copy(&serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec()));
    0
}

unsafe extern "C" fn api_httpd_get(addr: *const c_char, out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let addr = crate::cstr(addr);
    match httpd::get(&addr) {
        Some(s) => {
            *out = alloc_copy(&serde_json::to_vec(&server_json(&s)).unwrap_or_default());
            0
        }
        None => {
            *out = NebulaBuf::empty();
            1
        }
    }
}

unsafe extern "C" fn api_httpd_core(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    match httpd::core_server() {
        Some(s) => {
            *out = alloc_copy(&serde_json::to_vec(&server_json(&s)).unwrap_or_default());
            0
        }
        None => {
            *out = NebulaBuf::empty();
            1
        }
    }
}

unsafe extern "C" fn api_httpd_set_core(addr: *const c_char) {
    let addr = crate::cstr(addr);
    httpd::set_core(&addr);
}

unsafe extern "C" fn api_httpd_close(addr: *const c_char) -> c_int {
    let addr = crate::cstr(addr);
    match httpd::get(&addr) {
        Some(s) => {
            if s.is_core() {
                return 2;
            }
            s.close();
            0
        }
        None => 1,
    }
}

unsafe extern "C" fn api_httpd_cors_enabled() -> c_int {
    httpd::cors_enabled() as c_int
}

unsafe extern "C" fn api_httpd_set_cors(on: c_int) {
    httpd::set_cors(on != 0);
}

unsafe extern "C" fn api_httpd_webui_url(
    addr: *const c_char,
    path: *const c_char,
    out: *mut NebulaBuf,
) -> c_int {
    if out.is_null() {
        return -1;
    }
    let url = httpd::webui_url(&crate::cstr(addr), &crate::cstr(path));
    *out = alloc_copy(url.as_bytes());
    0
}

unsafe extern "C" fn api_httpd_set_quick_token(token: *const c_char) {
    httpd::set_quick_token(&crate::cstr(token));
}

unsafe extern "C" fn api_httpd_apply_frp(
    addr: *const c_char,
    open: c_int,
    server_addr: *const c_char,
    token: *const c_char,
    debug: c_int,
) {
    httpd::apply_frp(
        &crate::cstr(addr),
        open != 0,
        &crate::cstr(server_addr),
        &crate::cstr(token),
        debug != 0,
    );
}

fn asset_ctx() -> &'static Mutex<Option<(AssetReleaser, usize)>> {
    static CTX: OnceLock<Mutex<Option<(AssetReleaser, usize)>>> = OnceLock::new();
    CTX.get_or_init(|| Mutex::new(None))
}

/// 引擎资源释放钩子的桥接函数（引擎只接受普通 fn 指针）。
fn asset_bridge(embedded: &str, dest: &str) {
    let ctx = *asset_ctx().lock().unwrap();
    let Some((cb, user)) = ctx else {
        return;
    };
    let (Ok(e), Ok(d)) = (
        std::ffi::CString::new(embedded),
        std::ffi::CString::new(dest),
    ) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        cb(user as *mut c_void, e.as_ptr(), d.as_ptr())
    }));
}

unsafe extern "C" fn api_httpd_set_asset_releaser(cb: Option<AssetReleaser>, user: *mut c_void) {
    *asset_ctx().lock().unwrap() = cb.map(|f| (f, user as usize));
    httpd::set_asset_releaser(asset_bridge);
}

unsafe extern "C" fn api_httpd_set_frp_apply_hook(cb: Option<FrpApplyHook>, user: *mut c_void) {
    let hook: httpd::FrpApplyHook = match cb {
        Some(f) => {
            let u = user as usize;
            Arc::new(
                move |addr: &str, open: bool, server_addr: &str, token: &str, debug: bool| {
                    let (Ok(a), Ok(s), Ok(t)) = (
                        std::ffi::CString::new(addr),
                        std::ffi::CString::new(server_addr),
                        std::ffi::CString::new(token),
                    ) else {
                        return;
                    };
                    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                        f(
                            u as *mut c_void,
                            a.as_ptr(),
                            open as c_int,
                            s.as_ptr(),
                            t.as_ptr(),
                            debug as c_int,
                        )
                    }));
                },
            )
        }
        None => {
            Arc::new(|_addr: &str, _open: bool, _server_addr: &str, _token: &str, _debug: bool| {})
        }
    };
    httpd::set_frp_apply_hook(hook);
}

unsafe extern "C" fn api_httpd_take_response_headers(out: *mut NebulaBuf) -> c_int {
    if out.is_null() {
        return -1;
    }
    let mut map = serde_json::Map::new();
    for (k, v) in httpd::take_response_headers() {
        map.insert(k, serde_json::Value::String(v));
    }
    *out = alloc_copy(
        &serde_json::to_vec(&serde_json::Value::Object(map)).unwrap_or_else(|_| b"{}".to_vec()),
    );
    0
}

unsafe extern "C" fn api_httpd_take_response_status() -> c_int {
    httpd::take_response_status() as c_int
}

// ===================== 内置插件安装 =====================

/// 安装随引擎 DLL 分发的内置插件（当前支持 `opui`）。
///
/// 插件本体仍在引擎 DLL 内（与引擎共享唯一一份全局状态），由外部 cdylib 外壳按需激活；
/// 这样插件可以从核心列表移除、通过 `plugins/` 目录动态启用/停用。
unsafe extern "C" fn api_install_builtin(name: *const c_char) -> c_int {
    status(|| {
        let name = crate::cstr(name);
        match name.as_str() {
            "opui" => with_engine_mut(|engine| {
                if engine.plugin_metas().iter().any(|m| m.name == "opui") {
                    return Err("插件 opui 已安装".to_string());
                }
                engine.add_plugin(Box::new(nebula_plugin_opui::OpuiPlugin::new()));
                Ok(())
            })
            .ok_or_else(|| "宿主尚未创建".to_string())?,
            other => Err(format!("未知内置插件：{other}")),
        }
    })
}

// ===================== 能力表 =====================

static API: NebulaHostApi = NebulaHostApi {
    abi_version: HOST_ABI_VERSION,
    alloc: api_alloc,
    free_buf: api_free_buf,
    log: api_log,
    app_dir: api_app_dir,
    register_opui_api: api_register_opui_api,
    register_plugin: api_register_plugin,
    compile_dic: api_compile_dic,
    register_ws: api_register_ws,
    ws_send_text: api_ws_send_text,
    ws_send_binary: api_ws_send_binary,
    ws_ping: api_ws_ping,
    ws_pong: api_ws_pong,
    ws_close: api_ws_close,
    register_http_route: api_register_http_route,
    runtime_bus_subscribe: api_runtime_bus_subscribe,
    runtime_bus_unsubscribe: api_runtime_bus_unsubscribe,
    runtime_bus_broadcast: api_runtime_bus_broadcast,
    runtime_bus_emit: api_runtime_bus_emit,
    runtime_bus_add_client: api_runtime_bus_add_client,
    runtime_bus_remove_client: api_runtime_bus_remove_client,
    runtime_bus_clients: api_runtime_bus_clients,
    install_builtin: api_install_builtin,
    register_dic_func: api_register_dic_func,
    unregister_dic_func: api_unregister_dic_func,
    list_dic_funcs: api_list_dic_funcs,
    call_dic_func: api_call_dic_func,
    register_plugin_var: api_register_plugin_var,
    register_object_method: api_register_object_method,
    httpd_servers: api_httpd_servers,
    httpd_get: api_httpd_get,
    httpd_core: api_httpd_core,
    httpd_set_core: api_httpd_set_core,
    httpd_close: api_httpd_close,
    httpd_cors_enabled: api_httpd_cors_enabled,
    httpd_set_cors: api_httpd_set_cors,
    httpd_webui_url: api_httpd_webui_url,
    httpd_set_quick_token: api_httpd_set_quick_token,
    httpd_apply_frp: api_httpd_apply_frp,
    httpd_set_asset_releaser: api_httpd_set_asset_releaser,
    httpd_set_frp_apply_hook: api_httpd_set_frp_apply_hook,
    httpd_take_response_headers: api_httpd_take_response_headers,
    httpd_take_response_status: api_httpd_take_response_status,
    runtime_bus_tasks: api_runtime_bus_tasks,
    runtime_bus_add_task: api_runtime_bus_add_task,
    runtime_bus_remove_task: api_runtime_bus_remove_task,
    runtime_bus_set_task_enabled: api_runtime_bus_set_task_enabled,
    runtime_bus_run_task: api_runtime_bus_run_task,
    imports_dic_cache: api_imports_dic_cache,
    imports_remove_dic_cache: api_imports_remove_dic_cache,
    imports_clear_dic_cache: api_imports_clear_dic_cache,
    thread_vars: api_thread_vars,
    thread_var_set: api_thread_var_set,
    thread_var_del: api_thread_var_del,
    thread_vars_clear: api_thread_vars_clear,
    dic_debug_exec: api_dic_debug_exec,
    dic_web_debug: api_dic_web_debug,
    sandbox_scan: api_sandbox_scan,
};

/// 返回宿主能力表（v9）。启动器把它传给每个插件的 `nebula_plugin_init`。
#[no_mangle]
pub extern "C" fn NebulaHostApi() -> *const NebulaHostApi {
    &API
}

/// 释放本库返回的 C 字符串（与 [`guard`] / [`to_cstring`] 配对，必须由本库释放）。
#[no_mangle]
pub extern "C" fn NebulaFreeString(s: *mut c_char) {
    if !s.is_null() {
        unsafe {
            drop(CString::from_raw(s));
        }
    }
}

// ===================== 启动 / 停止 =====================

/// 创建引擎与核心插件（opui / cloudtool / dic-loader）。
///
/// `cfg_json`：`{"dataDir":"...","logDir":"","debug":false}`。
#[no_mangle]
pub extern "C" fn NebulaHostCreate(cfg_json: *const c_char) -> *mut c_char {
    crate::guard(|| {
        let raw = unsafe { crate::cstr(cfg_json) };
        let cfg: serde_json::Value =
            serde_json::from_str(raw.trim()).unwrap_or_else(|_| serde_json::json!({}));
        let data_dir = cfg
            .get("dataDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if data_dir.is_empty() {
            return crate::err_env("NebulaHostCreate 缺少 dataDir");
        }
        let log_dir = cfg
            .get("logDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let debug = cfg.get("debug").and_then(|v| v.as_bool()).unwrap_or(false);

        {
            let guard = state().lock().unwrap();
            if guard.is_some() {
                return crate::err_env("引擎已创建，请勿重复调用");
            }
        }

        std::env::set_var("NEBULA_DATA", &data_dir);
        let mut engine = Engine::new(EngineConfig {
            data_dir,
            log_dir,
            debug,
        });
        engine.add_plugin(Box::new(nebula_plugin_cloudtool::CloudToolPlugin::new()));
        engine.add_plugin(Box::new(nebula_plugin_dic_loader::DicLoaderPlugin::new()));

        let count = engine.plugin_count();
        *state().lock().unwrap() = Some(HostState { engine });
        crate::ok_env(serde_json::json!({ "corePlugins": count }))
    })
}

/// 启动核心插件（按依赖拓扑序 init / start）。
#[no_mangle]
pub extern "C" fn NebulaHostRun() -> *mut c_char {
    crate::guard(|| {
        let mut guard = match state().lock() {
            Ok(g) => g,
            Err(_) => return crate::err_env("宿主状态锁已损坏"),
        };
        let Some(s) = guard.as_mut() else {
            return crate::err_env("引擎尚未创建");
        };
        match s.engine.run() {
            Ok(()) => crate::ok_env(serde_json::json!({ "running": true })),
            Err(e) => crate::err_env(e.to_string()),
        }
    })
}

/// 停止核心插件。
#[no_mangle]
pub extern "C" fn NebulaHostStop() -> *mut c_char {
    crate::guard(|| {
        let mut guard = match state().lock() {
            Ok(g) => g,
            Err(_) => return crate::err_env("宿主状态锁已损坏"),
        };
        let Some(s) = guard.as_mut() else {
            return crate::ok_env(serde_json::json!({ "stopped": false }));
        };
        match s.engine.stop() {
            Ok(()) => crate::ok_env(serde_json::json!({ "stopped": true })),
            Err(e) => crate::err_env(format!("停止失败：{e}")),
        }
    })
}

/// 是否有 HTTP 服务在监听（启动器据此判断是否退出）。
#[no_mangle]
pub extern "C" fn NebulaHostServing() -> c_int {
    catch_unwind(|| nebula_engine::httpd::all().iter().any(|s| s.is_running()) as c_int)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take_json(buf: NebulaBuf) -> serde_json::Value {
        let bytes = if buf.ptr.is_null() || buf.len == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec()
        };
        unsafe { api_free_buf(buf) };
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
    }

    fn call_debug(req: serde_json::Value) -> (c_int, serde_json::Value) {
        let c = std::ffi::CString::new(req.to_string()).unwrap();
        let mut out = NebulaBuf::empty();
        let rc = unsafe { api_dic_debug_exec(c.as_ptr(), &mut out) };
        (rc, take_json(out))
    }

    /// `dic_debug_exec` 的 ABI 信封：成功时 `ok:true`，调试字段平铺在 `data` 下。
    #[test]
    fn dic_debug_exec_inline_envelope() {
        nebula_engine::init();
        let (rc, v) = call_debug(serde_json::json!({
            "content": "\n[f]main\n你好\n",
            "trigger": "main",
            "timeout_ms": 0,
            "g": {},
        }));
        assert_eq!(rc, 0);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["data"]["output"].as_str().unwrap().trim(), "你好");
        assert!(v["data"].get("vars").is_none(), "{v}");
        assert_eq!(v["data"]["fellBack"], false);
        assert_eq!(v["data"]["respStatus"], "200");
    }

    /// 文件不存在时返回错误信封，而不是 panic 或空缓冲区。
    #[test]
    fn dic_debug_exec_missing_file_envelope() {
        nebula_engine::init();
        let (rc, v) = call_debug(serde_json::json!({
            "path": "private/__nebula_missing__.n",
            "trigger": "main",
        }));
        assert_eq!(rc, 1);
        assert_eq!(v["ok"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or("").contains("词库加载失败"),
            "{v}"
        );
    }
}

// ===================== 信封 / FFI 辅助 =====================

/// 成功信封：`{"ok":true,"data":...}`。
fn ok_env(data: serde_json::Value) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": true, "data": data }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// 错误信封：`{"ok":false,"error":"..."}`。
fn err_env(msg: impl Into<String>) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": false, "error": msg.into() }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// 读取 C 字符串为 Rust `String`：空指针返回空串，非法 UTF-8 做有损替换（不 panic）。
///
/// # Safety
/// `p` 若非空，必须是有效的、以 NUL 结尾的 C 字符串指针。
unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

/// 把 Rust `String` 转成由本库分配的 `*mut c_char`（内部 NUL 字节会被剔除）。
fn to_cstring(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => c.into_raw(),
        Err(e) => {
            let cleaned: Vec<u8> = e.into_vec().into_iter().filter(|b| *b != 0).collect();
            CString::new(cleaned)
                .unwrap_or_else(|_| CString::new("").expect("empty"))
                .into_raw()
        }
    }
}

/// 执行闭包并把 panic 转成错误信封，结果转为 C 字符串。
fn guard<F: FnOnce() -> String>(f: F) -> *mut c_char {
    let out = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(s) => s,
        Err(_) => err_env("内部异常：panic 已被捕获"),
    };
    to_cstring(out)
}
