//! # nebula-dll
//!
//! Nebula 词库引擎的 **C ABI 动态库**封装。
//!
//! 设计约定：
//!   - 所有对外函数名与签名固定；字符串一律走
//!     `*const c_char` / `*mut c_char`，返回值由本库分配，调用方必须用
//!     [`NebulaFreeString`]（别名 [`NebulaFreeString`]）释放；
//!   - 除 legacy 的 [`NebulaRunN`] / [`NebulaRunCompiled`] 外，其余导出统一返回 JSON 信封：
//!     `{"ok":true,"data":...}` / `{"ok":false,"error":"..."}`；
//!   - 机器人事件通过 [`NebulaPollEvent`] 轮询（本实现未链接机器人插件，队列恒空）；
//!   - 所有可能执行不可信词库的入口都用 [`guard`] 包裹，把 panic 转成错误信封，
//!     **不允许 panic 跨越 FFI 边界**。
//!
//! 内部转调 [`nebula_engine`]：`init()` / [`NebulaDic`] / `dic_run` / `dic_run_timeout` /
//! `dic_run_event` / `dic_run_private` / `sandbox::scan` / `webdic::run_web_file`。

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_longlong, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use nebula_engine::runner::{dic_run_event, dic_run_private};
use nebula_engine::{dic_run, dic_run_timeout, NebulaDic};

// Android 专用启动入口（`--features full`：链接全部插件 + `NebulaRun`）。
#[cfg(feature = "full")]
mod android;

// 动态插件宿主 API（启动器构建启用 `host-external`：读取 `NebulaHostApi` 并加载插件 DLL）。
#[cfg(feature = "host")]
mod host;

// ===================== 版本 / 全局状态 =====================

/// 引擎版本。
const VERSION: &str = nebula_engine::VERSION;

fn debug_flag() -> &'static AtomicBool {
    static DEBUG: AtomicBool = AtomicBool::new(false);
    &DEBUG
}

fn app_dir() -> &'static Mutex<String> {
    static DIR: OnceLock<Mutex<String>> = OnceLock::new();
    DIR.get_or_init(|| Mutex::new(String::new()))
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

// ===================== 词库执行辅助 =====================

/// 用「路径 + 内容」构造词库并执行。
fn run_dic_text(path: &str, content: &str, trigger: &str) -> String {
    nebula_engine::init();
    let d = NebulaDic::from_text(path, content);
    dic_run(&d, trigger)
}

// ===================== 账号 CPU 配额 / 占用统计 =====================
// 本实现不做词库执行的并发令牌与耗时归集
// （Rust 引擎未导出按账号的路径反推与执行钩子，见 README「未实现项」），仅维护配置快照。

const DEFAULT_ACCOUNT_CORES: i32 = 1;
const MAX_ACCOUNT_CORES: i32 = 64;

#[derive(Clone)]
struct AcctState {
    cores: i32,
    active: i32,
    percent: f64,
    vip_expire: i64,
}

fn accts() -> &'static Mutex<HashMap<String, AcctState>> {
    static ACCTS: OnceLock<Mutex<HashMap<String, AcctState>>> = OnceLock::new();
    ACCTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn set_user_cores(uid: &str, cores: i32) {
    let uid = uid.trim().to_string();
    if uid.is_empty() {
        return;
    }
    let cores = if cores < 1 {
        DEFAULT_ACCOUNT_CORES
    } else {
        cores.min(MAX_ACCOUNT_CORES)
    };
    let mut m = accts().lock().unwrap();
    let e = m.entry(uid).or_insert(AcctState {
        cores: DEFAULT_ACCOUNT_CORES,
        active: 0,
        percent: 0.0,
        vip_expire: 0,
    });
    e.cores = cores;
}

fn set_user_vip(uid: &str, expire: i64) {
    let uid = uid.trim().to_string();
    if uid.is_empty() {
        return;
    }
    let mut m = accts().lock().unwrap();
    let e = m.entry(uid).or_insert(AcctState {
        cores: DEFAULT_ACCOUNT_CORES,
        active: 0,
        percent: 0.0,
        vip_expire: 0,
    });
    e.vip_expire = expire;
}

fn account_stats() -> serde_json::Value {
    let m = accts().lock().unwrap();
    let mut obj = serde_json::Map::new();
    for (k, s) in m.iter() {
        obj.insert(
            k.clone(),
            serde_json::json!({
                "cores": s.cores,
                "active": s.active,
                "percent": s.percent,
                "vipExpire": s.vip_expire,
            }),
        );
    }
    serde_json::Value::Object(obj)
}

// ===================== 事件队列 =====================
// 宿主轮询取走。本实现未链接机器人插件，无事件入队。

const EV_QUEUE_MAX: usize = 10000;

fn ev_queue() -> &'static Mutex<VecDeque<String>> {
    static Q: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// 入队一个事件（超过上限时丢弃最旧事件）。
#[allow(dead_code)]
fn push_event(raw: String) {
    let mut q = ev_queue().lock().unwrap();
    if q.len() >= EV_QUEUE_MAX {
        q.pop_front();
    }
    q.push_back(raw);
}

fn poll_event() -> String {
    ev_queue().lock().unwrap().pop_front().unwrap_or_default()
}

// ===================== 网页词库辅助 =====================

static WEB_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 执行网页词库（`.wn`）：内容为空则按 `path` 读文件，否则写入临时文件执行
/// （Rust 引擎的网页词库管线为文件入口）。返回渲染后的 HTML 正文。
fn run_web(path: &str, content: &str) -> Result<String, String> {
    if content.is_empty() {
        if path.is_empty() {
            return Err("缺少网页词库内容与路径".to_string());
        }
        return nebula_engine::webdic::run_web_file(path)
            .map(|o| String::from_utf8_lossy(&o.body).into_owned())
            .map_err(|e| e.to_string());
    }
    let mut tmp = std::env::temp_dir();
    let seq = WEB_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    tmp.push(format!("nebula_web_{}_{}.wn", std::process::id(), seq));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    let path_str = tmp.to_string_lossy().into_owned();
    let out = nebula_engine::webdic::run_web_file(&path_str)
        .map(|o| String::from_utf8_lossy(&o.body).into_owned())
        .map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    out
}

// ===================== 初始化 / 版本 / 调试 =====================

/// 初始化引擎（幂等）：注册内置函数、记录配置、设置 appDir。
/// cfgJSON：`{"botsRoot":"...","logDir":"...","debug":true,"accountLayout":{...}}`。
#[no_mangle]
pub extern "C" fn NebulaInit(cfg_json: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(cfg_json) };
        let cfg: serde_json::Value = if raw.trim().is_empty() {
            serde_json::Value::Null
        } else {
            match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(e) => return err_env(format!("初始化配置解析失败: {e}")),
            }
        };
        nebula_engine::init();

        // 宿主下发的账号目录布局 / 数据根目录 / 编译缓存开关 → 引擎（供账号隔离的缓存、
        // 账号库落位与 `$引入` 边界使用）。
        apply_engine_config(&cfg);

        if let Some(dir) = cfg.get("botsRoot").and_then(|v| v.as_str()) {
            if !dir.is_empty() {
                *app_dir().lock().unwrap() = dir.to_string();
            }
        }
        if let Some(debug) = cfg.get("debug").and_then(|v| v.as_bool()) {
            debug_flag().store(debug, Ordering::Relaxed);
        }
        ok_env(serde_json::json!({ "version": VERSION }))
    })
}

/// 把宿主下发的初始化配置同步到引擎：数据根目录、账号目录布局、词库编译缓存开关。
fn apply_engine_config(cfg: &serde_json::Value) {
    if let Some(dir) = cfg.get("botsRoot").and_then(|v| v.as_str()) {
        if !dir.is_empty() {
            nebula_engine::layout::set_app_dir(dir);
        }
    }
    if let Some(al) = cfg.get("accountLayout") {
        let gs = |k: &str| al.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        nebula_engine::layout::set_account_layout(nebula_engine::layout::AccountLayout {
            my_dic_dir: gs("myDicDir"),
            my_store_dir: gs("myStoreDir"),
            my_cloud_dir: gs("myCloudDir"),
            database_dir: gs("databaseDir"),
            bot_dic_dir: gs("botDicDir"),
            private_dir: gs("privateDir"),
            site_prefix: gs("sitePrefix"),
        });
    }
    if let Some(cache) = cfg.get("dicCache").and_then(|v| v.as_bool()) {
        nebula_engine::runner::set_dic_cache(Some(cache));
    } else {
        // 宿主 DLL 模式默认开启编译缓存。
        nebula_engine::runner::set_dic_cache(Some(true));
    }
}

/// 返回引擎版本（JSON 信封）。
#[no_mangle]
pub extern "C" fn NebulaVersion() -> *mut c_char {
    guard(|| ok_env(serde_json::json!(VERSION)))
}

/// 设置调试开关（on=0 关闭，非 0 打开）。
#[no_mangle]
pub extern "C" fn NebulaSetDebug(on: c_int) -> *mut c_char {
    guard(|| {
        debug_flag().store(on != 0, Ordering::Relaxed);
        ok_env(serde_json::Value::Null)
    })
}

/// 关闭引擎（释放本库持有的运行期状态）。
#[no_mangle]
pub extern "C" fn NebulaClose() -> *mut c_char {
    guard(|| {
        // 回收宿主注入的函数（对齐「连接/宿主生命周期结束即注销」）。
        for n in injected().lock().unwrap().drain(..) {
            nebula_engine::funcs::unregister(&n);
        }
        accts().lock().unwrap().clear();
        ev_queue().lock().unwrap().clear();
        app_dir().lock().unwrap().clear();
        ok_env(serde_json::Value::Null)
    })
}

// ===================== appDir =====================
// 任务要求的「setAppDir/getAppDir 类」。
// 此处维护一个进程级字符串，供宿主注入/查询（引擎自身不感知 appDir）。

/// 设置应用目录（供宿主注入）。
#[no_mangle]
pub extern "C" fn NebulaSetAppDir(dir: *const c_char) -> *mut c_char {
    guard(|| {
        let d = unsafe { cstr(dir) };
        *app_dir().lock().unwrap() = d;
        ok_env(serde_json::Value::Null)
    })
}

/// 返回已设置的应用目录（JSON 信封，data 为字符串）。
#[no_mangle]
pub extern "C" fn NebulaGetAppDir() -> *mut c_char {
    guard(|| ok_env(serde_json::json!(app_dir().lock().unwrap().clone())))
}

// ===================== 词库执行 =====================

/// 执行一次词库匹配。
#[no_mangle]
pub extern "C" fn NebulaDicRun(
    path: *const c_char,
    content: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (path, content, trigger) = unsafe { (cstr(path), cstr(content), cstr(trigger)) };
        ok_env(serde_json::json!(run_dic_text(&path, &content, &trigger)))
    })
}

/// 执行一次词库匹配（带超时，毫秒；0 表示不限制）。
/// 信封 data：`{"output":"...","timedOut":false,"fellBack":false}`。
#[no_mangle]
pub extern "C" fn NebulaDicRunTimeout(
    path: *const c_char,
    content: *const c_char,
    trigger: *const c_char,
    timeout_ms: c_longlong,
) -> *mut c_char {
    guard(|| {
        let (path, content, trigger) = unsafe { (cstr(path), cstr(content), cstr(trigger)) };
        nebula_engine::init();
        let d = Arc::new(NebulaDic::from_text(&path, &content));
        let ms = if timeout_ms < 0 { 0 } else { timeout_ms as u64 };
        let out = dic_run_timeout(&d, &trigger, ms);
        ok_env(serde_json::json!({
            "output": out.output,
            "timedOut": out.timed_out,
            "fellBack": out.fell_back,
        }))
    })
}

/// 执行词库内部触发（以给定触发词执行 `[内部]触发词`）。
///
/// 语义：新建执行帧（不继承调用方），挂到词库实例根 / 库模块，执行 `DicFuncs["内部"]`
/// 中匹配 `trigger` 的词条正文，返回其输出。等价于 `runner::dic_run_private`。
#[no_mangle]
pub extern "C" fn NebulaDicRunPrivate(
    path: *const c_char,
    content: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (path, content, trigger) = unsafe { (cstr(path), cstr(content), cstr(trigger)) };
        nebula_engine::init();
        let d = NebulaDic::from_text(&path, &content);
        ok_env(serde_json::json!(dic_run_private(&d, &trigger)))
    })
}

/// 执行词库特殊事件触发。
#[no_mangle]
pub extern "C" fn NebulaDicRunEvent(
    path: *const c_char,
    content: *const c_char,
    event: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (path, content, event, trigger) =
            unsafe { (cstr(path), cstr(content), cstr(event), cstr(trigger)) };
        nebula_engine::init();
        let d = NebulaDic::from_text(&path, &content);
        ok_env(serde_json::json!(dic_run_event(&d, &event, &trigger)))
    })
}

/// 执行一次网页词库。
#[no_mangle]
pub extern "C" fn NebulaDicRunWeb(path: *const c_char, content: *const c_char) -> *mut c_char {
    guard(|| {
        let (path, content) = unsafe { (cstr(path), cstr(content)) };
        match run_web(&path, &content) {
            Ok(out) => ok_env(serde_json::json!(out)),
            Err(e) => err_env(e),
        }
    })
}

/// 静态读取词库 `[函数]词库信息` 的名称/描述/价格。
#[no_mangle]
pub extern "C" fn NebulaDicReadInfo(path: *const c_char, content: *const c_char) -> *mut c_char {
    guard(|| {
        let (path, content) = unsafe { (cstr(path), cstr(content)) };
        let d = NebulaDic::from_text(&path, &content);
        match d.read_info() {
            Ok(v) => ok_env(v),
            Err(e) => err_env(e.message),
        }
    })
}

/// 扫描词库内容，返回其中调用的高危函数名（字符串数组）。
#[no_mangle]
pub extern "C" fn NebulaSandboxScan(content: *const c_char) -> *mut c_char {
    guard(|| {
        let content = unsafe { cstr(content) };
        ok_env(serde_json::json!(nebula_engine::sandbox::scan(&content)))
    })
}

/// 执行一次网站词库页面请求（`.n`/`.wn`）。
///
/// 入参 JSON（字段名与宿主 `CloudRequest` 契约一致）：
/// `{"filePath":"..","ext":".wn|.n","content":"..","webRoot":"..","trigger":"..",
///   "access":{"路径":..,"来源":..,"GET":{..},"请求头":{..},"IP":..,"Host":..},"body":".."}`
/// 返回信封 `data`：`{"status":200,"headers":{"Name":["Value"]},"body":"..."}`。
#[no_mangle]
pub extern "C" fn NebulaCloudServe(req_json: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(req_json) };
        let req: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return err_env(format!("请求解析失败: {e}")),
        };
        nebula_engine::init();
        let gs = |k: &str| {
            req.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        let file_path = gs("filePath");
        let ext = gs("ext");
        let content = gs("content");
        let web_root = gs("webRoot");
        let trigger = gs("trigger");
        let body = gs("body");
        let access = req.get("access").cloned().unwrap_or(Value::Null);
        let http = build_http_request(&access, &body);

        match nebula_engine::webdic::serve_content(
            &file_path, &ext, &content, &web_root, &trigger, &http,
        ) {
            Ok(o) => {
                let mut hmap = serde_json::Map::new();
                for (k, v) in o.headers {
                    let e = hmap.entry(k).or_insert_with(|| Value::Array(Vec::new()));
                    if let Some(a) = e.as_array_mut() {
                        a.push(Value::String(v));
                    }
                }
                ok_env(json!({
                    "status": o.status,
                    "headers": Value::Object(hmap),
                    "body": o.body,
                }))
            }
            Err(e) => err_env(e.message),
        }
    })
}

/// 用宿主下发的「访问数据」重建引擎 [`nebula_engine::HttpRequest`]（字段名对齐宿主 `CloudAccess`）。
fn build_http_request(access: &Value, body: &str) -> nebula_engine::HttpRequest {
    let s = |k: &str| {
        access
            .get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let first = |v: &Value| -> String {
        v.as_array()
            .and_then(|a| a.first())
            .and_then(|x| x.as_str())
            .or_else(|| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut query = HashMap::new();
    if let Some(o) = access.get("GET").and_then(|x| x.as_object()) {
        for (k, v) in o {
            query.insert(k.clone(), first(v));
        }
    }
    let mut headers = HashMap::new();
    if let Some(o) = access.get("请求头").and_then(|x| x.as_object()) {
        for (k, v) in o {
            headers.insert(k.clone(), first(v));
        }
    }
    // Host 由宿主单独下发（引擎请求头按 Content-Type/Host 读取）。
    let host = s("Host");
    if !host.is_empty() {
        headers.entry("Host".to_string()).or_insert(host);
    }
    let method = {
        let m = s("来源");
        if m.is_empty() {
            "GET".to_string()
        } else {
            m
        }
    };
    nebula_engine::HttpRequest {
        method,
        path: s("路径"),
        query,
        headers,
        body: body.as_bytes().to_vec(),
        remote_addr: s("IP"),
    }
}

// ===================== 宿主函数注入（通用） =====================
// 供宿主（手机端 Java 等）把依赖端侧能力的函数（`设备信息`/`设备电量`/`发送通知`/
// `执行DEX`/`Shizuku检查`/`Shizuku执行` 等）注入引擎，实现体由宿主回调承载。
// 引擎不再内置这些函数。

/// 宿主函数实现签名：`name` 为函数名，`args_json` 为参数 JSON 数组（如 `["标题","内容"]`）。
///
/// 返回值必须是**经 C `malloc` 分配**的以 NUL 结尾的 UTF-8 字符串（引擎读取后用 `free` 释放）；
/// 返回空指针等同于空结果。
///
/// 返回文本按 JSON 信封解释：`{"ok":true,"data":...}` 为成功（`data` 缺失按空串），
/// `{"ok":false,"error":"..."}` 为失败；其余文本（含非 JSON）按普通字符串结果原样返回。
pub type NebulaHostFunc =
    extern "C" fn(name: *const c_char, args_json: *const c_char) -> *mut c_char;

/// 已注入的宿主函数名（供 [`NebulaClose`] 回收）。
fn injected() -> &'static Mutex<Vec<String>> {
    static INJECTED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    INJECTED.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注入（或覆盖）一个由宿主实现的全局字典函数，实现体由 `func` 回调承载。
///
/// - `name`：函数名（词库内以 `$name 参数…$` 调用）；
/// - `l`：**最多参数个数**；`unlimited` 为无上限开关（为真时不校验参数个数）；
/// - `func`：宿主实现（C ABI）。函数对**所有**词库生效；同名覆盖先前注入。
#[no_mangle]
pub extern "C" fn NebulaInjectFunc(
    name: *const c_char,
    l: u32,
    unlimited: bool,
    func: NebulaHostFunc,
) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        if name.trim().is_empty() {
            return err_env("注入函数失败：函数名为空");
        }
        // 防御空函数指针（宿主以 NULL 传入时调用即崩溃）。
        if (func as usize) == 0 {
            return err_env("注入函数失败：函数指针为空");
        }
        let fname = name.clone();
        nebula_engine::funcs::register(
            &name,
            l,
            unlimited,
            move |d: &mut nebula_engine::inputs::DicInputs| {
                // 第 1 个之后的参数（`$函数 参数1 参数2…$` 的参数部分）序列化为 JSON 数组。
                let args: Vec<String> = d
                    .inputs
                    .list
                    .iter()
                    .skip(1)
                    .map(nebula_engine::util::any_to_string)
                    .collect();
                let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "[]".to_string());
                let cname = CString::new(fname.as_str()).unwrap_or_default();
                let cargs = CString::new(args_json).unwrap_or_default();
                let ret = func(cname.as_ptr(), cargs.as_ptr());
                let text = unsafe { take_host_string(ret) };
                host_result(&text)
            },
        );
        let mut g = injected().lock().unwrap();
        if !g.iter().any(|n| n == &name) {
            g.push(name);
        }
        ok_env(serde_json::Value::Null)
    })
}

/// 注销一个宿主注入的函数（与 [`NebulaInjectFunc`] 对应；未注入时为空操作）。
#[no_mangle]
pub extern "C" fn NebulaRemoveFunc(name: *const c_char) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        if !name.is_empty() {
            nebula_engine::funcs::unregister(&name);
        }
        injected().lock().unwrap().retain(|n| n != &name);
        ok_env(serde_json::Value::Null)
    })
}

/// 读取宿主回调返回的字符串并释放其内存（约定由宿主用 C `malloc` 分配）。
///
/// # Safety
/// `p` 若非空，必须是 `malloc` 分配的、以 NUL 结尾的有效 C 字符串。
unsafe fn take_host_string(p: *mut c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(p).to_string_lossy().into_owned();
    libc::free(p as *mut c_void);
    s
}

/// 把宿主回调返回的文本转为引擎结果：优先按 JSON 信封解释，否则原样作为字符串。
fn host_result(text: &str) -> nebula_engine::Result<nebula_engine::Value> {
    if let Ok(j) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(obj) = j.as_object() {
            if let Some(ok) = obj.get("ok").and_then(|v| v.as_bool()) {
                if !ok {
                    let msg = obj
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("宿主函数执行失败")
                        .to_string();
                    return Err(nebula_engine::EngineError::new(msg));
                }
                return Ok(match obj.get("data") {
                    Some(serde_json::Value::String(s)) => nebula_engine::Value::Str(s.clone()),
                    Some(serde_json::Value::Null) | None => {
                        nebula_engine::Value::Str(String::new())
                    }
                    Some(v) => nebula_engine::util::json_to_value(v),
                });
            }
        }
    }
    Ok(nebula_engine::Value::Str(text.to_string()))
}

// ===================== 机器人生命周期 =====================
// 机器人能力位于插件（QQ官方机器人 等），未链接进本 DLL，故返回错误/幂等空操作。

const BOT_UNSUPPORTED: &str = "机器人：暂未实现（bot 能力在插件中，DLL 未链接）";

/// 机器人上线（未实现）。
#[no_mangle]
pub extern "C" fn NebulaBotStart(
    _id: c_longlong,
    _app_id: *const c_char,
    _secret: *const c_char,
    _name: *const c_char,
    _file_path: *const c_char,
    _cfg_json: *const c_char,
) -> *mut c_char {
    guard(|| err_env(BOT_UNSUPPORTED))
}

/// 机器人下线（幂等空操作）。
#[no_mangle]
pub extern "C" fn NebulaBotStop(_id: c_longlong) -> *mut c_char {
    guard(|| ok_env(serde_json::Value::Null))
}

/// 停止全部机器人（幂等空操作）。
#[no_mangle]
pub extern "C" fn NebulaBotStopAll() -> *mut c_char {
    guard(|| ok_env(serde_json::Value::Null))
}

/// 机器人是否已与网关鉴权（未实现，恒 false）。
#[no_mangle]
pub extern "C" fn NebulaBotOnline(_id: c_longlong) -> *mut c_char {
    guard(|| ok_env(serde_json::json!(false)))
}

/// 机器人是否已下发上线任务（未实现，恒 false）。
#[no_mangle]
pub extern "C" fn NebulaBotRunning(_id: c_longlong) -> *mut c_char {
    guard(|| ok_env(serde_json::json!(false)))
}

/// 为机器人下发外部词库（未实现）。
#[no_mangle]
pub extern "C" fn NebulaBotSetExtraDic(_id: c_longlong, _req_json: *const c_char) -> *mut c_char {
    guard(|| err_env(BOT_UNSUPPORTED))
}

/// 下线机器人并释放线程变量（幂等空操作）。
#[no_mangle]
pub extern "C" fn NebulaBotRemove(_id: c_longlong, _file_path: *const c_char) -> *mut c_char {
    guard(|| ok_env(serde_json::Value::Null))
}

/// 撤回消息（未实现）。
#[no_mangle]
pub extern "C" fn NebulaBotRecall(
    _id: c_longlong,
    _app_id: *const c_char,
    _secret: *const c_char,
    _scene: *const c_char,
    _target: *const c_char,
    _msg_id: *const c_char,
) -> *mut c_char {
    guard(|| err_env(BOT_UNSUPPORTED))
}

/// 回复/发送消息（未实现）。
#[no_mangle]
pub extern "C" fn NebulaBotReply(
    _id: c_longlong,
    _app_id: *const c_char,
    _secret: *const c_char,
    _scene: *const c_char,
    _target: *const c_char,
    _msg_id: *const c_char,
    _content: *const c_char,
) -> *mut c_char {
    guard(|| err_env(BOT_UNSUPPORTED))
}

// ===================== 账号 CPU 配额 / 占用统计 =====================

/// 下发某账号可用的词库执行并发上限（核）。
#[no_mangle]
pub extern "C" fn NebulaSetUserCores(cores: c_int, uid: *const c_char) -> *mut c_char {
    guard(|| {
        let uid = unsafe { cstr(uid) };
        set_user_cores(&uid, cores);
        ok_env(serde_json::Value::Null)
    })
}

/// 下发某账号的会员到期时间（unix 秒）。
#[no_mangle]
pub extern "C" fn NebulaSetUserVip(expire: c_longlong, uid: *const c_char) -> *mut c_char {
    guard(|| {
        let uid = unsafe { cstr(uid) };
        set_user_vip(&uid, expire);
        ok_env(serde_json::Value::Null)
    })
}

/// 返回各账号的 CPU 占用快照（JSON 信封）。
#[no_mangle]
pub extern "C" fn NebulaAccountStats() -> *mut c_char {
    guard(|| ok_env(account_stats()))
}

// ===================== 事件轮询 =====================

/// 取出一个事件（空串表示暂无事件）。
#[no_mangle]
pub extern "C" fn NebulaPollEvent() -> *mut c_char {
    guard(poll_event)
}

// ===================== 内存释放 =====================

/// 释放本库返回的任意 C 字符串。
///
/// # Safety
/// `s` 必须是本库返回的、尚未释放的指针（或空指针）。
#[no_mangle]
pub extern "C" fn NebulaFreeString(s: *mut c_char) {
    if !s.is_null() {
        unsafe {
            drop(CString::from_raw(s));
        }
    }
}

// ===================== legacy 导出 =====================

/// 执行一次词库匹配（legacy，返回原始结果字符串）。
#[no_mangle]
pub extern "C" fn NebulaRunN(
    text: *const c_char,
    trigger: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (text, trigger, path) = unsafe { (cstr(text), cstr(trigger), cstr(path)) };
        run_dic_text(&path, &text, &trigger)
    })
}

/// 执行已编译的词库产物（legacy）。
///
/// 未实现：Rust 引擎未导出 `BuildValue` 反序列化入口，无法从字节恢复编译产物。
#[no_mangle]
pub extern "C" fn NebulaRunCompiled(
    _data: *const c_void,
    _data_len: c_int,
    _trigger: *const c_char,
) -> *mut c_char {
    guard(|| "编译产物加载失败：暂未实现（Rust 引擎未导出 BuildValue 反序列化）".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_str(p: *mut c_char) -> String {
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        NebulaFreeString(p);
        s
    }

    #[test]
    fn version_envelope() {
        let s = to_str(NebulaVersion());
        assert!(s.contains("\"ok\":true"), "{s}");
        assert!(s.contains(VERSION), "{s}");
    }

    #[test]
    fn dic_run_roundtrip() {
        let path = CString::new("test.n").unwrap();
        let content = CString::new("名字:世界\n\n[f]main\n你好，%名字%！").unwrap();
        let trigger = CString::new("main").unwrap();
        let out = to_str(NebulaDicRun(
            path.as_ptr(),
            content.as_ptr(),
            trigger.as_ptr(),
        ));
        assert!(out.contains("\"ok\":true"), "{out}");
        assert!(out.contains("你好，世界！"), "{out}");
    }

    #[test]
    fn dic_run_private_runs_internal() {
        let path = CString::new("test.n").unwrap();
        let content = CString::new("\n[内部]延迟\n迟到的消息\n").unwrap();
        let trigger = CString::new("延迟").unwrap();
        let out = to_str(NebulaDicRunPrivate(
            path.as_ptr(),
            content.as_ptr(),
            trigger.as_ptr(),
        ));
        assert!(out.contains("\"ok\":true"), "{out}");
        assert!(out.contains("迟到的消息"), "{out}");
    }

    #[test]
    fn sandbox_scan_flags_blocked() {
        let content = CString::new("$设置工作目录 x$\n正常行").unwrap();
        let out = to_str(NebulaSandboxScan(content.as_ptr()));
        assert!(out.contains("设置工作目录"), "{out}");
    }

    #[test]
    fn null_pointers_are_safe() {
        let out = to_str(NebulaDicRun(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        ));
        assert!(out.contains("\"ok\":true"), "{out}");
    }

    /// 宿主回调示例：返回 `{"ok":true,"data":"<name> <argsJson>"}`（内存由 `malloc` 分配）。
    extern "C" fn host_echo(name: *const c_char, args_json: *const c_char) -> *mut c_char {
        let n = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        let a = unsafe { CStr::from_ptr(args_json) }
            .to_string_lossy()
            .into_owned();
        let c = CString::new(format!("{{\"ok\":true,\"data\":\"{n} {a}\"}}")).unwrap();
        let bytes = c.as_bytes_with_nul();
        unsafe {
            let p = libc::malloc(bytes.len()) as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            p as *mut c_char
        }
    }

    #[test]
    fn inject_func_bridges_to_host() {
        let name = CString::new("宿主测试").unwrap();
        let r = to_str(NebulaInjectFunc(name.as_ptr(), 1, false, host_echo));
        assert!(r.contains("\"ok\":true"), "{r}");

        let path = CString::new("t.n").unwrap();
        let content = CString::new("\n[f]main\n$宿主测试 你好$\n").unwrap();
        let trigger = CString::new("main").unwrap();
        let out = to_str(NebulaDicRun(
            path.as_ptr(),
            content.as_ptr(),
            trigger.as_ptr(),
        ));
        assert!(out.contains("\"ok\":true"), "{out}");
        // 输出为信封 JSON，宿主回调返回的正文经转义：断言函数名与参数都透传到位。
        assert!(out.contains("宿主测试"), "{out}");
        assert!(out.contains("你好"), "{out}");

        let r = to_str(NebulaRemoveFunc(name.as_ptr()));
        assert!(r.contains("\"ok\":true"), "{r}");
    }
}
