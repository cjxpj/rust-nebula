//! 引擎宿主 ↔ 动态插件之间的稳定 C ABI（当前版本 3）。
//!
//! 设计约束（与 P1/P2 原型一致）：
//!   - **插件不链接 `nebula-engine`**：插件只依赖本 crate，通过 [`NebulaHostApi`] 的
//!     函数指针回调宿主，避免每个插件 DLL 各自持有一份引擎全局状态；
//!   - **不跨边界传 Rust 类型**：字符串一律 UTF-8 C 字符串，结构化数据一律 JSON，
//!     WebSocket 连接用 `u64` 句柄表示；
//!   - **内存所有权**：谁用 [`NebulaHostApi::alloc`] 分配，谁负责在消费后调用
//!     [`NebulaHostApi::free_buf`]（响应方向由宿主释放，宿主返回的数据由插件释放）；
//!   - **版本门禁**：[`HOST_ABI_VERSION`] 不匹配时插件拒绝初始化。
//!
//! 插件 DLL 需要导出的符号：
//! ```c
//! const char* nebula_plugin_info(void);                  // 静态驻留 JSON
//! int nebula_plugin_init(const NebulaHostApi* host);     // 0 = 成功
//! int nebula_plugin_start(void);
//! int nebula_plugin_stop(void);
//! ```

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

/// 当前宿主 ABI 版本。v2 WS；v3 HTTP；v4 runtime_bus；v5 内置插件；v6 funcs/httpd；v7 定时任务；v8 缓存/线程变量；v9 词库调试。
pub const HOST_ABI_VERSION: u32 = 9;

/// WebSocket 消息类型（与 RFC6455 opcode 对齐）。
pub const WS_TEXT: u32 = 0x1;
pub const WS_BINARY: u32 = 0x2;
pub const WS_PING: u32 = 0x9;
pub const WS_PONG: u32 = 0xA;

/// 宿主分配的一段字节（不保证以 NUL 结尾）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NebulaBuf {
    pub ptr: *mut u8,
    pub len: usize,
}

impl NebulaBuf {
    pub const fn empty() -> NebulaBuf {
        NebulaBuf {
            ptr: std::ptr::null_mut(),
            len: 0,
        }
    }
}

/// 控制面板 API 回调：`req_json` 为 `{"type":...,"data":...,"remoteAddr":...,"headers":...}`，
/// 返回 `{"status":200,"body":...}` 形式的 JSON。
pub type OpuiCallback =
    unsafe extern "C" fn(user: *mut c_void, req_json: *const c_char) -> NebulaBuf;

/// WebSocket 连接建立回调：`req_json` 为 `{"path","query","headers","remoteAddr"}`。
/// 返回 0 表示接受连接，非 0 表示立即关闭。
pub type WsOpenCallback =
    unsafe extern "C" fn(user: *mut c_void, conn: u64, req_json: *const c_char) -> c_int;

/// WebSocket 消息回调。`kind` 取 [`WS_TEXT`] / [`WS_BINARY`] / [`WS_PING`] / [`WS_PONG`]，
/// `data`/`len` 为原始载荷。返回 0 继续，非 0 关闭连接。
///
/// 注意：`WS_PING` 已由宿主在传输层自动回 Pong，插件只收到通知，无需再调用
/// `ws_pong`。
pub type WsMessageCallback = unsafe extern "C" fn(
    user: *mut c_void,
    conn: u64,
    kind: u32,
    data: *const u8,
    len: usize,
) -> c_int;

/// WebSocket 连接关闭回调（读取循环退出后调用一次）。
pub type WsCloseCallback = unsafe extern "C" fn(user: *mut c_void, conn: u64);

/// WebSocket 回调集合；任一字段为 `None` 表示忽略该事件。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NebulaWsCallbacks {
    pub on_open: Option<WsOpenCallback>,
    pub on_message: Option<WsMessageCallback>,
    pub on_close: Option<WsCloseCallback>,
}

impl NebulaWsCallbacks {
    pub const fn none() -> NebulaWsCallbacks {
        NebulaWsCallbacks {
            on_open: None,
            on_message: None,
            on_close: None,
        }
    }
}

/// HTTP 响应：`content_type` 与 `body` 均由插件用 `host.alloc` 分配，宿主消费后释放。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NebulaHttpResponse {
    pub status: u16,
    pub content_type: NebulaBuf,
    pub body: NebulaBuf,
}

impl NebulaHttpResponse {
    pub const fn empty() -> NebulaHttpResponse {
        NebulaHttpResponse {
            status: 200,
            content_type: NebulaBuf::empty(),
            body: NebulaBuf::empty(),
        }
    }
}

/// HTTP 请求回调：`query_json` / `headers_json` 为 JSON 对象，`body`/`body_len` 为原始请求体。
pub type HttpCallback = unsafe extern "C" fn(
    user: *mut c_void,
    method: *const c_char,
    path: *const c_char,
    query_json: *const c_char,
    headers_json: *const c_char,
    remote_addr: *const c_char,
    body: *const u8,
    body_len: usize,
) -> NebulaHttpResponse;

/// runtime_bus 广播订阅回调：`type_name` + `data_json`。
pub type RuntimeBusSubscriber =
    unsafe extern "C" fn(user: *mut c_void, type_name: *const c_char, data_json: *const c_char);

/// 字典函数回调：`args_json` 为 JSON 数组（不含函数名），返回 JSON 信封
/// `{"ok":true,"data":...}` / `{"ok":false,"error":"..."}`。
pub type DicFuncCallback =
    unsafe extern "C" fn(user: *mut c_void, args_json: *const c_char) -> NebulaBuf;

/// 服务器对象方法回调：`addr` 为对象地址，`args_json` 为参数 JSON 数组。
pub type ObjectMethodCallback = unsafe extern "C" fn(
    user: *mut c_void,
    addr: *const c_char,
    args_json: *const c_char,
) -> NebulaBuf;

/// 内嵌资源释放钩子：把 `embedded` 资源释放到 `dest`。
pub type AssetReleaser =
    unsafe extern "C" fn(user: *mut c_void, embedded: *const c_char, dest: *const c_char);

/// FRP 隧道应用钩子。
pub type FrpApplyHook = unsafe extern "C" fn(
    user: *mut c_void,
    addr: *const c_char,
    open: c_int,
    server_addr: *const c_char,
    token: *const c_char,
    debug: c_int,
);

/// 宿主能力表。字段只增不改；新增能力时追加到结构体末尾并递增版本号。
#[repr(C)]
pub struct NebulaHostApi {
    pub abi_version: u32,
    /// 申请 `len` 字节（内容未初始化）。
    pub alloc: unsafe extern "C" fn(len: usize) -> *mut u8,
    /// 释放由 [`Self::alloc`] 分配的缓冲区。
    pub free_buf: unsafe extern "C" fn(buf: NebulaBuf),
    /// 写日志：`level` 0=info 1=warn 2=error。
    pub log: unsafe extern "C" fn(level: c_int, msg: *const c_char),
    /// 读取应用数据目录，结果写入 `out`（由插件负责 `free_buf`）。
    pub app_dir: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 注册控制面板 API：`types_json` 为 JSON 字符串数组。
    pub register_opui_api: unsafe extern "C" fn(
        types_json: *const c_char,
        cb: OpuiCallback,
        user: *mut c_void,
    ) -> c_int,
    /// 注册插件元信息与菜单贡献（JSON）。
    pub register_plugin: unsafe extern "C" fn(info_json: *const c_char) -> c_int,
    /// 编译词库为可序列化产物；失败时 `out` 内为 UTF-8 错误信息且返回非 0。
    pub compile_dic: unsafe extern "C" fn(path: *const c_char, out: *mut NebulaBuf) -> c_int,

    // ---- v2：WebSocket 句柄 ----
    /// 注册 WebSocket 路由。连接建立后宿主按 [`NebulaWsCallbacks`] 回调插件。
    pub register_ws: unsafe extern "C" fn(
        path: *const c_char,
        cb: NebulaWsCallbacks,
        user: *mut c_void,
    ) -> c_int,
    /// 向指定连接发送文本帧。
    pub ws_send_text: unsafe extern "C" fn(conn: u64, text: *const c_char) -> c_int,
    /// 向指定连接发送二进制帧。
    pub ws_send_binary: unsafe extern "C" fn(conn: u64, data: *const u8, len: usize) -> c_int,
    /// 发送 Ping 帧。
    pub ws_ping: unsafe extern "C" fn(conn: u64) -> c_int,
    /// 发送 Pong 帧（通常回显 Ping 载荷）。
    pub ws_pong: unsafe extern "C" fn(conn: u64, data: *const u8, len: usize) -> c_int,
    /// 发送关闭帧并关闭底层连接（连接随后会触发 `on_close`）。
    pub ws_close: unsafe extern "C" fn(conn: u64) -> c_int,

    // ---- v3：HTTP 路由 ----
    /// 注册 HTTP 路由。`method` 支持 `*`；`path` 以 `*` 结尾表示前缀匹配。
    pub register_http_route: unsafe extern "C" fn(
        method: *const c_char,
        path: *const c_char,
        cb: HttpCallback,
        user: *mut c_void,
    ) -> c_int,

    // ---- v4：runtime_bus ----
    /// 订阅广播，返回订阅 id（0 表示失败）。
    pub runtime_bus_subscribe:
        unsafe extern "C" fn(cb: RuntimeBusSubscriber, user: *mut c_void) -> u64,
    /// 取消广播订阅。
    pub runtime_bus_unsubscribe: unsafe extern "C" fn(id: u64),
    /// 向所有订阅者广播一条消息。
    pub runtime_bus_broadcast:
        unsafe extern "C" fn(type_name: *const c_char, data_json: *const c_char),
    /// 发布事件给库监听器，首个结果写入 `out`（无监听者时为空缓冲区）。
    pub runtime_bus_emit: unsafe extern "C" fn(
        event: *const c_char,
        data_json: *const c_char,
        out: *mut NebulaBuf,
    ) -> c_int,
    /// 记录一个在线控制面板连接。
    pub runtime_bus_add_client: unsafe extern "C" fn(id: *const c_char, ip: *const c_char),
    /// 移除一个在线连接。
    pub runtime_bus_remove_client: unsafe extern "C" fn(id: *const c_char),
    /// 读取在线连接列表（JSON 数组）。
    pub runtime_bus_clients: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,

    // ---- v5：内置插件安装 ----
    /// 安装宿主内置插件（当前支持 `opui`），插件本体随引擎 DLL 分发、由外壳按需激活。
    pub install_builtin: unsafe extern "C" fn(name: *const c_char) -> c_int,

    // ---- v6：funcs ----
    /// 注册全局字典函数。
    pub register_dic_func: unsafe extern "C" fn(
        name: *const c_char,
        l: u32,
        unlimited: c_int,
        cb: DicFuncCallback,
        user: *mut c_void,
    ) -> c_int,
    /// 注销全局字典函数。
    pub unregister_dic_func: unsafe extern "C" fn(name: *const c_char),
    /// 列出全局字典函数（JSON 数组 `[{"name","l"}]`）。
    pub list_dic_funcs: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 按名调用全局字典函数；`out` 为 JSON 信封，返回 0=找到 / 1=未注册。
    pub call_dic_func: unsafe extern "C" fn(
        name: *const c_char,
        args_json: *const c_char,
        out: *mut NebulaBuf,
    ) -> c_int,
    /// 注册「插件变量」提供者（`$插件变量 <key> ...$`）。
    pub register_plugin_var:
        unsafe extern "C" fn(key: *const c_char, cb: DicFuncCallback, user: *mut c_void) -> c_int,
    /// 注册服务器对象扩展方法。
    pub register_object_method: unsafe extern "C" fn(
        name: *const c_char,
        cb: ObjectMethodCallback,
        user: *mut c_void,
    ) -> c_int,

    // ---- v6：httpd ----
    /// 全部运行期服务器（JSON 数组）。
    pub httpd_servers: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 按地址取服务器（JSON；0=找到 / 1=不存在）。
    pub httpd_get: unsafe extern "C" fn(addr: *const c_char, out: *mut NebulaBuf) -> c_int,
    /// 核心服务器（JSON；0=存在 / 1=未指定）。
    pub httpd_core: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 指定核心服务器。
    pub httpd_set_core: unsafe extern "C" fn(addr: *const c_char),
    /// 关闭服务器（0=已关闭 / 1=不存在 / 2=核心服务器拒绝关闭）。
    pub httpd_close: unsafe extern "C" fn(addr: *const c_char) -> c_int,
    /// CORS 是否开启。
    pub httpd_cors_enabled: unsafe extern "C" fn() -> c_int,
    /// 设置 CORS。
    pub httpd_set_cors: unsafe extern "C" fn(on: c_int),
    /// 拼接 WebUI 地址。
    pub httpd_webui_url: unsafe extern "C" fn(
        addr: *const c_char,
        path: *const c_char,
        out: *mut NebulaBuf,
    ) -> c_int,
    /// 写入面板快捷登录码明文。
    pub httpd_set_quick_token: unsafe extern "C" fn(token: *const c_char),
    /// 应用 FRP 配置。
    pub httpd_apply_frp: unsafe extern "C" fn(
        addr: *const c_char,
        open: c_int,
        server_addr: *const c_char,
        token: *const c_char,
        debug: c_int,
    ),
    /// 安装内嵌资源释放钩子（传 `None` 清除）。
    pub httpd_set_asset_releaser:
        unsafe extern "C" fn(cb: Option<AssetReleaser>, user: *mut c_void),
    /// 安装 FRP 应用钩子（传 `None` 清除）。
    pub httpd_set_frp_apply_hook: unsafe extern "C" fn(cb: Option<FrpApplyHook>, user: *mut c_void),
    /// 取走当前请求的响应头（JSON 对象）。
    pub httpd_take_response_headers: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 取走当前请求的响应状态码（0 表示未设置）。
    pub httpd_take_response_status: unsafe extern "C" fn() -> c_int,

    // ---- v7：runtime_bus 定时任务 ----
    /// 全部定时任务（JSON 数组，字段与 `ScheduledTask::to_json` 一致）。
    pub runtime_bus_tasks: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 新增定时任务；`out` 为 JSON 信封（成功时 `data.id` 为任务编号）。
    pub runtime_bus_add_task: unsafe extern "C" fn(
        dic: *const c_char,
        trigger: *const c_char,
        interval: *const c_char,
        once: c_int,
        run_at_start: c_int,
        async_exec: c_int,
        out: *mut NebulaBuf,
    ) -> c_int,
    /// 删除定时任务。
    pub runtime_bus_remove_task:
        unsafe extern "C" fn(id: *const c_char, out: *mut NebulaBuf) -> c_int,
    /// 启用/停用定时任务。
    pub runtime_bus_set_task_enabled:
        unsafe extern "C" fn(id: *const c_char, on: c_int, out: *mut NebulaBuf) -> c_int,
    /// 立即执行定时任务（`data` 为输出文本）。
    pub runtime_bus_run_task: unsafe extern "C" fn(id: *const c_char, out: *mut NebulaBuf) -> c_int,

    // ---- v8：词库编译缓存 / 线程变量 ----
    /// 列出词库编译缓存（JSON 数组）。
    pub imports_dic_cache: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 删除单条词库编译缓存，`out` 为 JSON 信封。
    pub imports_remove_dic_cache:
        unsafe extern "C" fn(name: *const c_char, out: *mut NebulaBuf) -> c_int,
    /// 清空词库编译缓存，`out` 为 JSON 信封。
    pub imports_clear_dic_cache: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 全部线程变量（JSON 对象 `{key: value}`）。
    pub thread_vars: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,
    /// 设置线程变量，`out` 为 JSON 信封。
    pub thread_var_set: unsafe extern "C" fn(
        key: *const c_char,
        value: *const c_char,
        out: *mut NebulaBuf,
    ) -> c_int,
    /// 删除线程变量，`out` 为 JSON 信封。
    pub thread_var_del: unsafe extern "C" fn(key: *const c_char, out: *mut NebulaBuf) -> c_int,
    /// 清空线程变量，`out` 为 JSON 信封。
    pub thread_vars_clear: unsafe extern "C" fn(out: *mut NebulaBuf) -> c_int,

    // ---- v9：词库调试执行 ----
    /// 执行 `.n` 词库并返回调试结果（输出 / 分段 / 变量快照 / 诊断 / 响应信息）。
    pub dic_debug_exec: unsafe extern "C" fn(req_json: *const c_char, out: *mut NebulaBuf) -> c_int,
    /// 渲染 `.wn` 网页词库并返回面板调试载荷。
    pub dic_web_debug: unsafe extern "C" fn(req_json: *const c_char, out: *mut NebulaBuf) -> c_int,
    /// 扫描文本中可能产生副作用的函数名（JSON 数组）。
    pub sandbox_scan: unsafe extern "C" fn(text: *const c_char, out: *mut NebulaBuf) -> c_int,
}

// ===================== 插件侧安全封装 =====================

mod host {
    use super::*;

    static HOST: AtomicPtr<NebulaHostApi> = AtomicPtr::new(std::ptr::null_mut());

    /// 保存宿主能力表（由插件在 `nebula_plugin_init` 中调用一次）。
    pub fn set_host(host: *const NebulaHostApi) {
        HOST.store(host as *mut NebulaHostApi, Ordering::SeqCst);
    }

    /// 读取宿主能力表；未初始化时为 `None`。
    pub fn api() -> Option<&'static NebulaHostApi> {
        let p = HOST.load(Ordering::SeqCst);
        if p.is_null() {
            None
        } else {
            Some(unsafe { &*p })
        }
    }

    /// 用宿主分配器分配一段字节，返回可供宿主消费的缓冲区。
    pub fn alloc_bytes(data: &[u8]) -> NebulaBuf {
        let Some(api) = api() else {
            return NebulaBuf::empty();
        };
        if data.is_empty() {
            return NebulaBuf::empty();
        }
        let ptr = unsafe { (api.alloc)(data.len()) };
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

    /// 复制宿主返回的缓冲区内容并释放它。
    pub fn take_bytes(buf: NebulaBuf) -> Vec<u8> {
        let out = if buf.ptr.is_null() || buf.len == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec()
        };
        if let Some(api) = api() {
            if !buf.ptr.is_null() {
                unsafe { (api.free_buf)(buf) };
            }
        }
        out
    }

    /// 读取应用数据目录。
    pub fn app_dir() -> String {
        let Some(api) = api() else {
            return String::new();
        };
        let mut buf = NebulaBuf::empty();
        let rc = unsafe { (api.app_dir)(&mut buf) };
        if rc != 0 {
            return String::new();
        }
        String::from_utf8_lossy(&take_bytes(buf)).into_owned()
    }

    /// 注册控制面板 API 类型。
    pub fn register_opui_api(types: &[&str], cb: OpuiCallback, user: usize) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let json = serde_json_lite::array_of_str(types);
        let Ok(c) = std::ffi::CString::new(json) else {
            return false;
        };
        unsafe { (api.register_opui_api)(c.as_ptr(), cb, user as *mut c_void) == 0 }
    }

    /// 注册插件元信息与菜单。
    pub fn register_plugin(info_json: &str) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(info_json) else {
            return false;
        };
        unsafe { (api.register_plugin)(c.as_ptr()) == 0 }
    }

    /// 编译词库为可序列化产物。
    pub fn compile_dic(path: &str) -> Result<Vec<u8>, String> {
        let Some(api) = api() else {
            return Err("宿主 ABI 未初始化".to_string());
        };
        let Ok(c) = std::ffi::CString::new(path) else {
            return Err("词库路径含非法空字节".to_string());
        };
        let mut buf = NebulaBuf::empty();
        let rc = unsafe { (api.compile_dic)(c.as_ptr(), &mut buf) };
        let bytes = take_bytes(buf);
        if rc == 0 {
            Ok(bytes)
        } else {
            Err(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    /// 写日志。
    pub fn log(level: c_int, msg: &str) {
        let Some(api) = api() else {
            return;
        };
        if let Ok(c) = std::ffi::CString::new(msg) {
            unsafe { (api.log)(level, c.as_ptr()) };
        }
    }

    // ===================== WebSocket =====================

    /// 注册 WebSocket 路由。
    pub fn register_ws(path: &str, cb: NebulaWsCallbacks, user: usize) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(path) else {
            return false;
        };
        unsafe { (api.register_ws)(c.as_ptr(), cb, user as *mut c_void) == 0 }
    }

    /// 向指定连接发送文本帧。
    pub fn ws_send_text(conn: u64, text: &str) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(text) else {
            return false;
        };
        unsafe { (api.ws_send_text)(conn, c.as_ptr()) == 0 }
    }

    /// 向指定连接发送二进制帧。
    pub fn ws_send_binary(conn: u64, data: &[u8]) -> bool {
        let Some(api) = api() else {
            return false;
        };
        unsafe { (api.ws_send_binary)(conn, bytes_ptr(data), data.len()) == 0 }
    }

    /// 发送 Ping 帧。
    pub fn ws_ping(conn: u64) -> bool {
        let Some(api) = api() else {
            return false;
        };
        unsafe { (api.ws_ping)(conn) == 0 }
    }

    /// 发送 Pong 帧。
    pub fn ws_pong(conn: u64, data: &[u8]) -> bool {
        let Some(api) = api() else {
            return false;
        };
        unsafe { (api.ws_pong)(conn, bytes_ptr(data), data.len()) == 0 }
    }

    /// 发送关闭帧并关闭底层连接。
    pub fn ws_close(conn: u64) -> bool {
        let Some(api) = api() else {
            return false;
        };
        unsafe { (api.ws_close)(conn) == 0 }
    }

    fn bytes_ptr(data: &[u8]) -> *const u8 {
        if data.is_empty() {
            std::ptr::null()
        } else {
            data.as_ptr()
        }
    }

    // ===================== HTTP =====================

    /// 注册 HTTP 路由。
    pub fn register_http_route(method: &str, path: &str, cb: HttpCallback, user: usize) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(m) = std::ffi::CString::new(method) else {
            return false;
        };
        let Ok(p) = std::ffi::CString::new(path) else {
            return false;
        };
        unsafe { (api.register_http_route)(m.as_ptr(), p.as_ptr(), cb, user as *mut c_void) == 0 }
    }

    /// 构造 HTTP 响应（`content_type` / `body` 由宿主分配器分配，宿主自动释放）。
    pub fn http_response(status: u16, content_type: &str, body: &[u8]) -> NebulaHttpResponse {
        NebulaHttpResponse {
            status,
            content_type: alloc_bytes(content_type.as_bytes()),
            body: alloc_bytes(body),
        }
    }

    // ===================== runtime_bus =====================

    /// 订阅广播，返回订阅 id（0 表示失败）。
    pub fn runtime_bus_subscribe(cb: RuntimeBusSubscriber, user: usize) -> u64 {
        match api() {
            Some(api) => unsafe { (api.runtime_bus_subscribe)(cb, user as *mut c_void) },
            None => 0,
        }
    }

    /// 取消广播订阅。
    pub fn runtime_bus_unsubscribe(id: u64) {
        if let Some(api) = api() {
            unsafe { (api.runtime_bus_unsubscribe)(id) };
        }
    }

    /// 向所有订阅者广播一条消息。
    pub fn runtime_bus_broadcast(type_name: &str, data_json: &str) {
        let Some(api) = api() else {
            return;
        };
        let (Ok(t), Ok(d)) = (
            std::ffi::CString::new(type_name),
            std::ffi::CString::new(data_json),
        ) else {
            return;
        };
        unsafe { (api.runtime_bus_broadcast)(t.as_ptr(), d.as_ptr()) };
    }

    /// 发布事件给库监听器，返回首个结果 JSON（无监听者时返回 `None`）。
    pub fn runtime_bus_emit(event: &str, data_json: &str) -> Option<String> {
        let api = api()?;
        let (Ok(e), Ok(d)) = (
            std::ffi::CString::new(event),
            std::ffi::CString::new(data_json),
        ) else {
            return None;
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.runtime_bus_emit)(e.as_ptr(), d.as_ptr(), &mut out) };
        if rc != 0 {
            return None;
        }
        let bytes = take_bytes(out);
        if bytes.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    /// 记录一个在线控制面板连接。
    pub fn runtime_bus_add_client(id: &str, ip: &str) {
        let Some(api) = api() else {
            return;
        };
        let (Ok(i), Ok(p)) = (std::ffi::CString::new(id), std::ffi::CString::new(ip)) else {
            return;
        };
        unsafe { (api.runtime_bus_add_client)(i.as_ptr(), p.as_ptr()) };
    }

    /// 移除一个在线连接。
    pub fn runtime_bus_remove_client(id: &str) {
        let Some(api) = api() else {
            return;
        };
        let Ok(c) = std::ffi::CString::new(id) else {
            return;
        };
        unsafe { (api.runtime_bus_remove_client)(c.as_ptr()) };
    }

    /// 读取在线连接列表（JSON 数组）。
    pub fn runtime_bus_clients_json() -> String {
        let Some(api) = api() else {
            return "[]".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.runtime_bus_clients)(&mut out) };
        if rc != 0 {
            return "[]".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 安装宿主内置插件（当前支持 `opui`）。
    pub fn install_builtin(name: &str) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(name) else {
            return false;
        };
        unsafe { (api.install_builtin)(c.as_ptr()) == 0 }
    }

    // ===================== runtime_bus 定时任务 =====================

    /// 全部定时任务（JSON 数组）。
    pub fn runtime_bus_tasks_json() -> String {
        let Some(api) = api() else {
            return "[]".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.runtime_bus_tasks)(&mut out) };
        if rc != 0 {
            return "[]".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 新增定时任务；返回 JSON 信封（成功时 `data.id`）。
    pub fn runtime_bus_add_task(
        dic: &str,
        trigger: &str,
        interval: &str,
        once: bool,
        run_at_start: bool,
        async_exec: bool,
    ) -> Option<String> {
        let api = api()?;
        let (Ok(d), Ok(t), Ok(i)) = (
            std::ffi::CString::new(dic),
            std::ffi::CString::new(trigger),
            std::ffi::CString::new(interval),
        ) else {
            return None;
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe {
            (api.runtime_bus_add_task)(
                d.as_ptr(),
                t.as_ptr(),
                i.as_ptr(),
                once as c_int,
                run_at_start as c_int,
                async_exec as c_int,
                &mut out,
            )
        };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 删除定时任务。
    pub fn runtime_bus_remove_task(id: &str) -> Option<String> {
        task_call(id, |api, id, out| unsafe {
            (api.runtime_bus_remove_task)(id, out)
        })
    }

    /// 启用/停用定时任务。
    pub fn runtime_bus_set_task_enabled(id: &str, on: bool) -> Option<String> {
        let api = api()?;
        let c = std::ffi::CString::new(id).ok()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.runtime_bus_set_task_enabled)(c.as_ptr(), on as c_int, &mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 立即执行定时任务。
    pub fn runtime_bus_run_task(id: &str) -> Option<String> {
        task_call(id, |api, id, out| unsafe {
            (api.runtime_bus_run_task)(id, out)
        })
    }

    fn task_call(
        id: &str,
        f: impl FnOnce(&NebulaHostApi, *const c_char, *mut NebulaBuf) -> c_int,
    ) -> Option<String> {
        let api = api()?;
        let c = std::ffi::CString::new(id).ok()?;
        let mut out = NebulaBuf::empty();
        let rc = f(api, c.as_ptr(), &mut out);
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    // ===================== 词库编译缓存 / 线程变量 =====================

    /// 列出词库编译缓存（JSON 数组）。
    pub fn imports_dic_cache_json() -> String {
        let Some(api) = api() else {
            return "[]".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.imports_dic_cache)(&mut out) };
        if rc != 0 {
            return "[]".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 删除单条词库编译缓存。
    pub fn imports_remove_dic_cache(name: &str) -> Option<String> {
        let api = api()?;
        let c = std::ffi::CString::new(name).ok()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.imports_remove_dic_cache)(c.as_ptr(), &mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 清空词库编译缓存。
    pub fn imports_clear_dic_cache() -> Option<String> {
        let api = api()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.imports_clear_dic_cache)(&mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 全部线程变量（JSON 对象）。
    pub fn thread_vars_json() -> String {
        let Some(api) = api() else {
            return "{}".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.thread_vars)(&mut out) };
        if rc != 0 {
            return "{}".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 设置线程变量。
    pub fn thread_var_set(key: &str, value: &str) -> Option<String> {
        let api = api()?;
        let (Ok(k), Ok(v)) = (std::ffi::CString::new(key), std::ffi::CString::new(value)) else {
            return None;
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.thread_var_set)(k.as_ptr(), v.as_ptr(), &mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 删除线程变量。
    pub fn thread_var_del(key: &str) -> Option<String> {
        let api = api()?;
        let k = std::ffi::CString::new(key).ok()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.thread_var_del)(k.as_ptr(), &mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 清空线程变量。
    pub fn thread_vars_clear() -> Option<String> {
        let api = api()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.thread_vars_clear)(&mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    // ===================== 词库调试 =====================

    /// 执行 `.n` 词库，返回 JSON 信封（`data` 为调试结果）。
    pub fn dic_debug_exec(req_json: &str) -> Option<String> {
        let api = api()?;
        let c = std::ffi::CString::new(req_json).ok()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.dic_debug_exec)(c.as_ptr(), &mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 渲染 `.wn` 网页词库，返回 JSON 信封（`data` 为面板载荷）。
    pub fn dic_web_debug(req_json: &str) -> Option<String> {
        let api = api()?;
        let c = std::ffi::CString::new(req_json).ok()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.dic_web_debug)(c.as_ptr(), &mut out) };
        if rc < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 扫描文本中可能产生副作用的函数名。
    pub fn sandbox_scan(text: &str) -> Vec<String> {
        let Some(api) = api() else {
            return Vec::new();
        };
        let Ok(c) = std::ffi::CString::new(text) else {
            return Vec::new();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.sandbox_scan)(c.as_ptr(), &mut out) };
        if rc != 0 {
            return Vec::new();
        }
        serde_json::from_slice(&take_bytes(out)).unwrap_or_default()
    }

    // ===================== funcs =====================

    /// 注册全局字典函数。
    pub fn register_dic_func(
        name: &str,
        l: u32,
        unlimited: bool,
        cb: DicFuncCallback,
        user: usize,
    ) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(name) else {
            return false;
        };
        unsafe {
            (api.register_dic_func)(c.as_ptr(), l, unlimited as c_int, cb, user as *mut c_void) == 0
        }
    }

    /// 注销全局字典函数。
    pub fn unregister_dic_func(name: &str) {
        let Some(api) = api() else {
            return;
        };
        let Ok(c) = std::ffi::CString::new(name) else {
            return;
        };
        unsafe { (api.unregister_dic_func)(c.as_ptr()) };
    }

    /// 列出全局字典函数（JSON 数组）。
    pub fn list_dic_funcs_json() -> String {
        let Some(api) = api() else {
            return "[]".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.list_dic_funcs)(&mut out) };
        if rc != 0 {
            return "[]".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 按名调用全局字典函数；返回 JSON 信封（未注册返回 `None`）。
    pub fn call_dic_func(name: &str, args_json: &str) -> Option<String> {
        let api = api()?;
        let (Ok(n), Ok(a)) = (
            std::ffi::CString::new(name),
            std::ffi::CString::new(args_json),
        ) else {
            return None;
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.call_dic_func)(n.as_ptr(), a.as_ptr(), &mut out) };
        if rc != 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 注册「插件变量」提供者。
    pub fn register_plugin_var(key: &str, cb: DicFuncCallback, user: usize) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(key) else {
            return false;
        };
        unsafe { (api.register_plugin_var)(c.as_ptr(), cb, user as *mut c_void) == 0 }
    }

    /// 注册服务器对象扩展方法。
    pub fn register_object_method(name: &str, cb: ObjectMethodCallback, user: usize) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let Ok(c) = std::ffi::CString::new(name) else {
            return false;
        };
        unsafe { (api.register_object_method)(c.as_ptr(), cb, user as *mut c_void) == 0 }
    }

    // ===================== httpd =====================

    /// 全部运行期服务器（JSON 数组）。
    pub fn httpd_servers_json() -> String {
        let Some(api) = api() else {
            return "[]".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.httpd_servers)(&mut out) };
        if rc != 0 {
            return "[]".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 按地址取服务器（JSON）。
    pub fn httpd_get_json(addr: &str) -> Option<String> {
        let api = api()?;
        let Ok(a) = std::ffi::CString::new(addr) else {
            return None;
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.httpd_get)(a.as_ptr(), &mut out) };
        if rc != 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 核心服务器（JSON）。
    pub fn httpd_core_json() -> Option<String> {
        let api = api()?;
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.httpd_core)(&mut out) };
        if rc != 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&take_bytes(out)).into_owned())
    }

    /// 指定核心服务器。
    pub fn httpd_set_core(addr: &str) {
        let Some(api) = api() else {
            return;
        };
        let Ok(a) = std::ffi::CString::new(addr) else {
            return;
        };
        unsafe { (api.httpd_set_core)(a.as_ptr()) };
    }

    /// 关闭服务器（0=已关闭 / 1=不存在 / 2=核心服务器拒绝关闭）。
    pub fn httpd_close(addr: &str) -> c_int {
        let Some(api) = api() else {
            return 1;
        };
        let Ok(a) = std::ffi::CString::new(addr) else {
            return 1;
        };
        unsafe { (api.httpd_close)(a.as_ptr()) }
    }

    /// CORS 是否开启。
    pub fn httpd_cors_enabled() -> bool {
        match api() {
            Some(api) => unsafe { (api.httpd_cors_enabled)() != 0 },
            None => false,
        }
    }

    /// 设置 CORS。
    pub fn httpd_set_cors(on: bool) {
        if let Some(api) = api() {
            unsafe { (api.httpd_set_cors)(on as c_int) };
        }
    }

    /// 拼接 WebUI 地址。
    pub fn httpd_webui_url(addr: &str, path: &str) -> String {
        let Some(api) = api() else {
            return String::new();
        };
        let (Ok(a), Ok(p)) = (std::ffi::CString::new(addr), std::ffi::CString::new(path)) else {
            return String::new();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.httpd_webui_url)(a.as_ptr(), p.as_ptr(), &mut out) };
        if rc != 0 {
            return String::new();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 写入面板快捷登录码明文。
    pub fn httpd_set_quick_token(token: &str) {
        let Some(api) = api() else {
            return;
        };
        let Ok(t) = std::ffi::CString::new(token) else {
            return;
        };
        unsafe { (api.httpd_set_quick_token)(t.as_ptr()) };
    }

    /// 应用 FRP 配置。
    pub fn httpd_apply_frp(addr: &str, open: bool, server_addr: &str, token: &str, debug: bool) {
        let Some(api) = api() else {
            return;
        };
        let (Ok(a), Ok(s), Ok(t)) = (
            std::ffi::CString::new(addr),
            std::ffi::CString::new(server_addr),
            std::ffi::CString::new(token),
        ) else {
            return;
        };
        unsafe {
            (api.httpd_apply_frp)(
                a.as_ptr(),
                open as c_int,
                s.as_ptr(),
                t.as_ptr(),
                debug as c_int,
            )
        };
    }

    /// 安装内嵌资源释放钩子（`None` 清除）。
    pub fn httpd_set_asset_releaser(cb: Option<AssetReleaser>, user: usize) {
        if let Some(api) = api() {
            unsafe { (api.httpd_set_asset_releaser)(cb, user as *mut c_void) };
        }
    }

    /// 安装 FRP 应用钩子（`None` 清除）。
    pub fn httpd_set_frp_apply_hook(cb: Option<FrpApplyHook>, user: usize) {
        if let Some(api) = api() {
            unsafe { (api.httpd_set_frp_apply_hook)(cb, user as *mut c_void) };
        }
    }

    /// 取走当前请求的响应头（JSON 对象）。
    pub fn httpd_take_response_headers_json() -> String {
        let Some(api) = api() else {
            return "{}".to_string();
        };
        let mut out = NebulaBuf::empty();
        let rc = unsafe { (api.httpd_take_response_headers)(&mut out) };
        if rc != 0 {
            return "{}".to_string();
        }
        String::from_utf8_lossy(&take_bytes(out)).into_owned()
    }

    /// 取走当前请求的响应状态码（0 表示未设置）。
    pub fn httpd_take_response_status() -> u16 {
        match api() {
            Some(api) => unsafe {
                (api.httpd_take_response_status)().clamp(0, u16::MAX as c_int) as u16
            },
            None => 0,
        }
    }
}

/// 最小 JSON 工具：仅为避免 ABI crate 依赖 `serde_json`。
mod serde_json_lite {
    /// 把字符串数组编码为 JSON 数组（只处理 ASCII 控制字符与引号/反斜杠转义）。
    pub fn array_of_str(items: &[&str]) -> String {
        let mut out = String::from("[");
        for (i, s) in items.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('"');
            for ch in s.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        out.push(']');
        out
    }
}

pub use host::*;
