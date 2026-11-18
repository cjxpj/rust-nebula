//! C ABI 引擎 SDK：生命周期、词库执行、沙箱、云渲染与宿主函数注入。

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_longlong, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use crate::ffi::{cstr, err_env, guard, ok_env};
use crate::runner::{dic_run_event, dic_run_private};
use crate::{dic_run, dic_run_timeout, NebulaDic};

#[cfg(feature = "full")]
mod android;

const VERSION: &str = crate::VERSION;

fn debug_flag() -> &'static AtomicBool {
    static DEBUG: AtomicBool = AtomicBool::new(false);
    &DEBUG
}

fn app_dir() -> &'static Mutex<String> {
    static DIR: OnceLock<Mutex<String>> = OnceLock::new();
    DIR.get_or_init(|| Mutex::new(String::new()))
}

/// 用「路径 + 内容」构造词库并执行。
fn run_dic_text(path: &str, content: &str, trigger: &str) -> String {
    crate::init();
    let d = NebulaDic::from_text(path, content);
    dic_run(&d, trigger)
}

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

static WEB_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 执行网页词库（.wn）：内容为空则按 path 读文件，否则写入临时文件执行 （Rust 引擎的网页词库管线为文件入口）。返回渲染后的 HTML 正文。
fn run_web(path: &str, content: &str) -> Result<String, String> {
    if content.is_empty() {
        if path.is_empty() {
            return Err("缺少网页词库内容与路径".to_string());
        }
        return crate::webdic::run_web_file(path)
            .map(|o| String::from_utf8_lossy(&o.body).into_owned())
            .map_err(|e| e.to_string());
    }
    let mut tmp = std::env::temp_dir();
    let seq = WEB_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    tmp.push(format!("nebula_web_{}_{}.wn", std::process::id(), seq));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    let path_str = tmp.to_string_lossy().into_owned();
    let out = crate::webdic::run_web_file(&path_str)
        .map(|o| String::from_utf8_lossy(&o.body).into_owned())
        .map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    out
}

// ---------------------------------------------------------------------------
// 生命周期与版本
// ---------------------------------------------------------------------------

/// 初始化引擎（幂等）：注册内置函数、记录配置、设置 appDir。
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
        crate::init();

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
            crate::layout::set_app_dir(dir);
        }
    }
    if let Some(addr) = cfg.get("listen").and_then(|v| v.as_str()) {
        crate::httpd::set_default_listen(addr);
    }
    if let Some(al) = cfg.get("accountLayout") {
        let gs = |k: &str| al.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        crate::layout::set_account_layout(crate::layout::AccountLayout {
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
        crate::runner::set_dic_cache(Some(cache));
    } else {
        crate::runner::set_dic_cache(Some(true));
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
        for n in injected().lock().unwrap().drain(..) {
            crate::funcs::unregister(&n);
        }
        accts().lock().unwrap().clear();
        ev_queue().lock().unwrap().clear();
        app_dir().lock().unwrap().clear();
        ok_env(serde_json::Value::Null)
    })
}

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

// ---------------------------------------------------------------------------
// 词库执行
// ---------------------------------------------------------------------------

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
#[no_mangle]
pub extern "C" fn NebulaDicRunTimeout(
    path: *const c_char,
    content: *const c_char,
    trigger: *const c_char,
    timeout_ms: c_longlong,
) -> *mut c_char {
    guard(|| {
        let (path, content, trigger) = unsafe { (cstr(path), cstr(content), cstr(trigger)) };
        crate::init();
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

/// 执行词库内部触发（以给定触发词执行 [内部]触发词）。
#[no_mangle]
pub extern "C" fn NebulaDicRunPrivate(
    path: *const c_char,
    content: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (path, content, trigger) = unsafe { (cstr(path), cstr(content), cstr(trigger)) };
        crate::init();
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
        crate::init();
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

/// 静态读取词库 [函数]词库信息 的名称/描述/价格。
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

// ---------------------------------------------------------------------------
// 沙箱与云渲染
// ---------------------------------------------------------------------------

/// 扫描词库内容，返回其中调用的高危函数名（字符串数组）。
#[no_mangle]
pub extern "C" fn NebulaSandboxScan(content: *const c_char) -> *mut c_char {
    guard(|| {
        let content = unsafe { cstr(content) };
        ok_env(serde_json::json!(crate::sandbox::scan(&content)))
    })
}

/// 执行一次网站词库页面请求（.n/.wn）。
#[no_mangle]
pub extern "C" fn NebulaCloudServe(req_json: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(req_json) };
        let req: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return err_env(format!("请求解析失败: {e}")),
        };
        crate::init();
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

        match crate::webdic::serve_content(&file_path, &ext, &content, &web_root, &trigger, &http) {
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

/// 用宿主下发的「访问数据」重建引擎 [crate::HttpRequest]（字段名对齐宿主 CloudAccess）。
fn build_http_request(access: &Value, body: &str) -> crate::HttpRequest {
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
    crate::HttpRequest {
        method,
        path: s("路径"),
        params: HashMap::new(),
        query,
        headers,
        body: body.as_bytes().to_vec(),
        remote_addr: s("IP"),
    }
}

// ---------------------------------------------------------------------------
// 宿主函数注入
// ---------------------------------------------------------------------------

pub type NebulaHostFunc =
    extern "C" fn(name: *const c_char, args_json: *const c_char) -> *mut c_char;

/// 已注入的宿主函数名（供 [NebulaClose] 回收）。
fn injected() -> &'static Mutex<Vec<String>> {
    static INJECTED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    INJECTED.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注入（或覆盖）一个由宿主实现的全局字典函数，实现体由 func 回调承载。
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
        if (func as usize) == 0 {
            return err_env("注入函数失败：函数指针为空");
        }
        let fname = name.clone();
        crate::funcs::register(
            &name,
            l,
            unlimited,
            move |d: &mut crate::inputs::DicInputs| {
                let args: Vec<String> = d
                    .inputs
                    .list
                    .iter()
                    .skip(1)
                    .map(crate::util::any_to_string)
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

/// 注销一个宿主注入的函数（与 [NebulaInjectFunc] 对应；未注入时为空操作）。
#[no_mangle]
pub extern "C" fn NebulaRemoveFunc(name: *const c_char) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        if !name.is_empty() {
            crate::funcs::unregister(&name);
        }
        injected().lock().unwrap().retain(|n| n != &name);
        ok_env(serde_json::Value::Null)
    })
}

/// 读取宿主回调返回的字符串并释放其内存（约定由宿主用 C malloc 分配）。
unsafe fn take_host_string(p: *mut c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(p).to_string_lossy().into_owned();
    libc::free(p as *mut c_void);
    s
}

/// 把宿主回调返回的文本转为引擎结果：优先按 JSON 信封解释，否则原样作为字符串。
fn host_result(text: &str) -> crate::Result<crate::Value> {
    if let Ok(j) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(obj) = j.as_object() {
            if let Some(ok) = obj.get("ok").and_then(|v| v.as_bool()) {
                if !ok {
                    let msg = obj
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("宿主函数执行失败")
                        .to_string();
                    return Err(crate::EngineError::new(msg));
                }
                return Ok(match obj.get("data") {
                    Some(serde_json::Value::String(s)) => crate::Value::Str(s.clone()),
                    Some(serde_json::Value::Null) | None => crate::Value::Str(String::new()),
                    Some(v) => crate::util::json_to_value(v),
                });
            }
        }
    }
    Ok(crate::Value::Str(text.to_string()))
}

// ---------------------------------------------------------------------------
// 机器人运行期（预留接口，DLL 未链接）
// ---------------------------------------------------------------------------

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

/// 下线机器人（幂等空操作）。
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

// ---------------------------------------------------------------------------
// 账号配额与事件
// ---------------------------------------------------------------------------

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

/// 取出一个事件（空串表示暂无事件）。
#[no_mangle]
pub extern "C" fn NebulaPollEvent() -> *mut c_char {
    guard(poll_event)
}

// ---------------------------------------------------------------------------
// 编译执行（legacy）
// ---------------------------------------------------------------------------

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
#[no_mangle]
pub extern "C" fn NebulaRunCompiled(
    _data: *const c_void,
    _data_len: c_int,
    _trigger: *const c_char,
) -> *mut c_char {
    guard(|| "编译产物加载失败：暂未实现（Rust 引擎未导出 BuildValue 反序列化）".to_string())
}

// ---------------------------------------------------------------------------
// v10: host session (opaque handle + object-method injection + dictionary run)
//
// These symbols are ADDITIVE: no v9 export changes. They give an external host
// (e.g. Java FFM) a way to register `world` object methods backed by C callbacks
// with a `user` pointer, which NebulaInjectFunc (global functions only) cannot do.
//
// LIMIT OF THIS SLICE: the engine's INJECTED_CLASSES table is process-global, so
// only one active host session is supported. Real per-handle isolation requires
// moving that table into the session (an engine-core change tracked in the v10
// migration plan).
// ---------------------------------------------------------------------------

/// Writes an UTF-8 result into `out` (capacity `cap`, NUL included) and returns
/// the byte count, or -1 on failure. No ownership crosses this boundary.
pub type NebulaHostMethodCallback = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *mut c_char,
    c_longlong,
) -> c_longlong;

const HOST_OUT_CAP: usize = 64 * 1024;

struct HostSession {
    #[allow(dead_code)]
    class_name: String,
    methods: HashMap<String, crate::model::NasFunc>,
    dic: Option<Arc<NebulaDic>>,
}

fn host_session<'a>(h: *mut c_void) -> Option<&'a mut HostSession> {
    if h.is_null() {
        return None;
    }
    Some(unsafe { &mut *(h as *mut HostSession) })
}

/// Publish a class BOTH ways: the parser needs the injected-class table and the
/// runtime needs a system variable holding a DicClass instance. Registering only
/// the table leaves `$世界.xxx$` as plain text (a real trap found in the FFM smoke).
fn publish_host_class(class: &str, methods: HashMap<String, crate::model::NasFunc>) {
    let local_value = crate::value::Val::arc();
    local_value.set_class_name(Some(class.to_string()));
    let instance = Arc::new(crate::model::DicClass {
        local_value,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(methods.clone()),
    });
    crate::imports::register_injected_class(class, methods);
    crate::value::set_system_var(class, crate::value::Value::Class(instance));
}

fn host_closure(
    _name: String,
    cb: NebulaHostMethodCallback,
    user: usize,
) -> crate::model::NasFunc {
    Arc::new(move |d: &mut crate::inputs::DicInputs| {
        let args: Vec<String> = d
            .inputs
            .list
            .iter()
            .skip(1)
            .map(crate::util::any_to_string)
            .collect();
        let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "[]".to_string());
        let cargs = CString::new(args_json).unwrap_or_default();
        let mut out = vec![0u8; HOST_OUT_CAP];
        let written = unsafe {
            cb(
                user as *mut c_void,
                cargs.as_ptr(),
                out.as_mut_ptr() as *mut c_char,
                HOST_OUT_CAP as c_longlong,
            )
        };
        if written <= 0 {
            return Ok(crate::value::Value::Str(String::new()));
        }
        let n = (written as usize).min(HOST_OUT_CAP - 1);
        out.truncate(n);
        Ok(crate::value::Value::Str(
            String::from_utf8_lossy(&out).into_owned(),
        ))
    })
}

/// Create an isolated-looking host session. `cfg_json` is reserved for the full v10.
#[no_mangle]
pub extern "C" fn NebulaHostCreate(cfg_json: *const c_char) -> *mut c_void {
    crate::init();
    let _ = unsafe { cstr(cfg_json) };
    let s = Box::new(HostSession {
        class_name: String::new(),
        methods: HashMap::new(),
        dic: None,
    });
    Box::into_raw(s) as *mut c_void
}

#[no_mangle]
pub extern "C" fn NebulaHostDestroy(h: *mut c_void) {
    if !h.is_null() {
        unsafe { drop(Box::from_raw(h as *mut HostSession)) };
    }
    crate::imports::clear_injected_classes();
}

/// Register (or replace) one method on an injected object class.
/// Returns 1 on success, -1 on a bad handle / name / null callback.
#[no_mangle]
pub extern "C" fn NebulaHostRegisterMethod(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
    cb: Option<NebulaHostMethodCallback>,
    user: *mut c_void,
) -> c_int {
    let Some(session) = host_session(h) else { return -1 };
    let Some(cb) = cb else { return -1 };
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    if class.is_empty() || name.is_empty() {
        return -1;
    }
    session.class_name = class.clone();
    session
        .methods
        .insert(name.clone(), host_closure(name, cb, user as usize));
    publish_host_class(&class, session.methods.clone());
    1
}

/// Compile a word-library text into the session (no plugin registry in this slice).
#[no_mangle]
pub extern "C" fn NebulaHostCompile(
    h: *mut c_void,
    path: *const c_char,
    text: *const c_char,
) -> c_int {
    let Some(session) = host_session(h) else { return -1 };
    let path = unsafe { cstr(path) };
    let text = unsafe { cstr(text) };
    session.dic = Some(Arc::new(NebulaDic::from_text(&path, &text)));
    1
}

/// Run one trigger against the compiled dictionary. Free with NebulaFreeString.
#[no_mangle]
pub extern "C" fn NebulaHostRun(h: *mut c_void, trigger: *const c_char) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.as_ref() else {
        return std::ptr::null_mut();
    };
    let trigger = unsafe { cstr(trigger) };
    let out = dic_run(dic.as_ref(), &trigger);
    CString::new(out).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

#[cfg(test)]
mod host_abi_tests {
    use super::*;
    use crate::inputs::Args;
    use crate::model::{BuildValue, SingleValue};
    use crate::value::DicVal;

    unsafe extern "C" fn echo(
        _user: *mut c_void,
        args: *const c_char,
        out: *mut c_char,
        cap: c_longlong,
    ) -> c_longlong {
        let text = CStr::from_ptr(args).to_string_lossy().into_owned();
        let reply = format!("ECHO:{text}");
        let b = reply.as_bytes();
        let n = b.len().min(cap as usize - 1);
        std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
        *out.add(n) = 0;
        n as c_longlong
    }

    #[test]
    fn host_method_callback_roundtrip() {
        let h = NebulaHostCreate(std::ptr::null());
        assert!(!h.is_null());
        let cls = CString::new("世界").unwrap();
        let name = CString::new("回声").unwrap();
        let mut user: i32 = 7;
        let rc = NebulaHostRegisterMethod(
            h,
            cls.as_ptr(),
            name.as_ptr(),
            Some(echo),
            &mut user as *mut _ as *mut c_void,
        );
        assert_eq!(rc, 1);
        let session = unsafe { &*(h as *const HostSession) };
        let f = session.methods.get("回声").unwrap();
        let list = vec!["回声".to_string(), "你好".to_string()];
        let mut d = crate::inputs::DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            Arc::new(SingleValue::new()),
        );
        let out = f(&mut d).unwrap();
        assert_eq!(crate::util::any_to_string(&out), "ECHO:[\"你好\"]");
        NebulaHostDestroy(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::NebulaFreeString;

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

    /// 宿主回调示例：返回 {"ok":true,"data":"<name> <argsJson>"}（内存由 malloc 分配）。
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
        assert!(out.contains("宿主测试"), "{out}");
        assert!(out.contains("你好"), "{out}");

        let r = to_str(NebulaRemoveFunc(name.as_ptr()));
        assert!(r.contains("\"ok\":true"), "{r}");
    }
}
