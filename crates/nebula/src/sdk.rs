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
        if !d.trim().is_empty() {
            crate::layout::set_app_dir(&d);
            crate::layout::set_program_dir(&d);
        }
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

// ---------------------------------------------------------------------------
// 调用运行中的星云进程
// ---------------------------------------------------------------------------

/// 运行中进程写出的 SDK 发现文件：{url,key,dic}。位于 <数据目录>/private/面板/sdk.json。
fn sdk_discovery() -> Result<serde_json::Value, String> {
    let path = crate::layout::app_dir_path()
        .join("private")
        .join("面板")
        .join("sdk.json");
    let text = std::fs::read_to_string(&path).map_err(|_| {
        format!(
            "未找到运行中的星云进程：{}（请先启动应用并加载 管理面板）",
            path.display()
        )
    })?;
    serde_json::from_str(&text).map_err(|e| format!("SDK 发现文件不是合法 JSON：{e}"))
}

/// 从运行中进程的 WebSocket 读取指定 id 的响应；忽略服务端主动推送。
fn ws_read_response(
    ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    id: &str,
) -> Result<serde_json::Value, String> {
    loop {
        let msg = ws
            .read()
            .map_err(|e| format!("读取运行中星云进程响应失败：{e}"))?;
        let text = match msg {
            tungstenite::Message::Text(t) => t.as_str().to_string(),
            tungstenite::Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
            tungstenite::Message::Ping(p) => {
                let _ = ws.send(tungstenite::Message::Pong(p));
                continue;
            }
            tungstenite::Message::Close(_) => {
                return Err("运行中星云进程已断开连接".to_string());
            }
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if v.get("id").and_then(|x| x.as_str()) == Some(id) {
            return Ok(v);
        }
    }
}

/// 经运行中面板的 WebSocket 执行词库函数；dic 为空时使用发现文件里的默认词库。
fn call_running(dic: &str, func: &str, args_json: &str) -> Result<String, String> {
    let discovery = sdk_discovery()?;
    let url = discovery
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "SDK 发现文件缺少 url".to_string())?
        .to_string();
    let key = discovery
        .get("key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let dic = if dic.trim().is_empty() {
        discovery
            .get("dic")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        dic.to_string()
    };
    let args: serde_json::Value = if args_json.trim().is_empty() {
        serde_json::json!([])
    } else {
        serde_json::from_str(args_json)
            .map_err(|e| format!("NebulaCallRunning：参数必须是 JSON 数组：{e}"))?
    };

    let (mut ws, _) = tungstenite::connect(url.as_str())
        .map_err(|e| format!("连接运行中星云进程失败（{url}）：{e}"))?;
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = ws.get_ref() {
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(20)));
    }

    let auth = serde_json::json!({
        "id": "nebula-sdk-auth",
        "type": "check_opui_key",
        "data": { "key": key },
    });
    ws.send(tungstenite::Message::text(auth.to_string()))
        .map_err(|e| format!("发送认证请求失败：{e}"))?;
    let resp = ws_read_response(&mut ws, "nebula-sdk-auth")?;
    if resp
        .get("data")
        .and_then(|d| d.get("valid"))
        .and_then(|v| v.as_bool())
        != Some(true)
    {
        return Err("运行中面板认证失败：快捷登录码已失效".to_string());
    }

    let mut data = serde_json::Map::new();
    data.insert("path".to_string(), serde_json::json!(dic));
    data.insert("func".to_string(), serde_json::json!(func));
    if let Some(list) = args.as_array() {
        for (i, v) in list.iter().enumerate() {
            let text = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            data.insert(format!("参数{i}"), serde_json::json!(text));
        }
    }
    let req = serde_json::json!({
        "id": "nebula-sdk-call",
        "type": "sdk_call",
        "data": serde_json::Value::Object(data),
    });
    ws.send(tungstenite::Message::text(req.to_string()))
        .map_err(|e| format!("发送调用请求失败：{e}"))?;
    let resp = ws_read_response(&mut ws, "nebula-sdk-call")?;
    let data = resp
        .get("data")
        .ok_or_else(|| "运行中星云进程返回缺少 data".to_string())?;
    if data.get("status").and_then(|v| v.as_str()) == Some("error") {
        return Err(data
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("运行中星云进程执行失败")
            .to_string());
    }
    match data.get("output") {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(v) => Ok(v.to_string()),
        None => Ok(data.to_string()),
    }
}

/// 调用运行中的星云进程执行词库函数；dic 为空时使用发现文件里的默认词库（管理面板/配置）。
#[no_mangle]
pub extern "C" fn NebulaCallRunning(
    dic: *const c_char,
    func: *const c_char,
    args_json: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (dic, func, args) = unsafe { (cstr(dic), cstr(func), cstr(args_json)) };
        if func.trim().is_empty() {
            return err_env("NebulaCallRunning：函数名不能为空");
        }
        match call_running(&dic, &func, &args) {
            Ok(out) => ok_env(serde_json::json!(out)),
            Err(e) => err_env(e),
        }
    })
}

/// 调用运行中面板的管理面板公开函数（等价 NebulaCallRunning 传空 dic）。
#[no_mangle]
pub extern "C" fn NebulaPanelCall(func: *const c_char, args_json: *const c_char) -> *mut c_char {
    guard(|| {
        let (func, args) = unsafe { (cstr(func), cstr(args_json)) };
        if func.trim().is_empty() {
            return err_env("NebulaPanelCall：函数名不能为空");
        }
        match call_running("", &func, &args) {
            Ok(out) => ok_env(serde_json::json!(out)),
            Err(e) => err_env(e),
        }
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
const HOST_OUT_CAP_MIN: usize = 1024;
const HOST_OUT_CAP_MAX: usize = 16 * 1024 * 1024;

/// 从 `cfg_json` 读回调缓冲大小：`{"outCap": 1048576}`。
/// 缺省 64 KiB，夹在 [1 KiB, 16 MiB]；坏 JSON 按缺省处理（不报错，保持 Create 简单）。
fn host_out_cap(cfg: &str) -> usize {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(cfg) else {
        return HOST_OUT_CAP;
    };
    let raw = v
        .get("outCap")
        .and_then(|x| x.as_u64())
        .unwrap_or(HOST_OUT_CAP as u64);
    (raw as usize).clamp(HOST_OUT_CAP_MIN, HOST_OUT_CAP_MAX)
}

#[derive(Clone)]
struct HostPlugin {
    path: String,
    dic: Arc<NebulaDic>,
}

struct HostSession {
    /// 每个注入类的完整方法表（解析期用）。类可能不止一个。
    classes: HashMap<String, HashMap<String, crate::model::NasFunc>>,
    /// 运行期实例：类名 → `Value::Class(DicClass)`，只在 `Run` 的作用域里生效。
    runtime: HashMap<String, crate::value::Value>,
    /// `runtime` 的不可变快照。注册/注销会让它失效，`Run` 命中时直接复用，
    /// 避免每次事件都克隆一张表。
    runtime_arc: Option<Arc<HashMap<String, crate::value::Value>>>,
    /// 插件注册表：id → 已编译词库。目录扫描留在宿主侧（它才知道沙箱与布局），
    /// 引擎只负责「按 id 装载/卸载/运行」。
    plugins: HashMap<String, HostPlugin>,
    /// 插件注册表的代次：每次装载/卸载/重载 +1。宿主用它判断「要不要重新订阅事件」，
    /// 不要去猜文件时间戳。
    epoch: i64,
    /// 主词库（`NebulaHostCompile` 的产物），与插件表分开，便于宿主先跑探针再做装载。
    dic: Option<Arc<NebulaDic>>,
    /// 回调结果缓冲字节数；创建会话时由 `cfg_json.outCap` 决定。
    out_cap: usize,
    /// 宿主方法的函数值句柄表（与会话共享，见 [`FuncTable`]）。
    funcs: FuncTable,
    /// 每个宿主方法声明的函数位次（键是「类名, 方法名」，值是逐位次标记）。
    arg_kinds: HashMap<(String, String), Vec<bool>>,
    /// 宿主对象类的签名表：构建「每实例一张方法表」时要用。
    specs: ClassSpecs,
}

/// 宿主方法的函数值句柄表。
///
/// `host_closure` 的闭包类型是 `Arc<dyn Fn + Send + Sync>`，闭包里拿不到
/// `&mut HostSession`，所以句柄表必须独立共享。只在「把实参里的函数存表」这一瞬间
/// 加锁，回调期间不持锁——宿主在回调里再次调用引擎时不会死锁。
#[derive(Clone, Default)]
struct FuncTable {
    entries: Arc<Mutex<HashMap<u64, crate::value::Value>>>,
    next: Arc<AtomicU64>,
}

impl FuncTable {
    /// 存一个函数值，返回句柄（从 1 开始；0 保留为「无效」）。
    fn store(&self, value: crate::value::Value) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut map) = self.entries.lock() {
            map.insert(id, value);
        }
        id
    }

    /// 取一个函数值；句柄无效时返回 `None`。
    fn get(&self, id: u64) -> Option<crate::value::Value> {
        self.entries.lock().ok().and_then(|map| map.get(&id).cloned())
    }
}

/// 一个宿主方法的签名：回调 + 位次声明。
///
/// 注册时留一份，宿主方法返回 `\u{1}nebula-obj:<类>:<实例>` 时就靠它把同一个回调
/// 绑到具体实例上，生成一张**独立的方法表**（每个实例各一张）。
#[derive(Clone)]
struct MethodSpec {
    cb: NebulaHostMethodCallback,
    user: usize,
    kinds: Vec<bool>,
}

/// 宿主对象类的签名表（类名 → 方法名 → 签名）。
///
/// 与 [`FuncTable`] 同理：`host_closure` 的闭包拿不到 `&mut HostSession`，构建实例时
/// 需要读签名，所以独立共享。只在构建实例那一瞬间加锁，回调期间不持锁。
#[derive(Clone, Default)]
struct ClassSpecs {
    inner: Arc<Mutex<HashMap<String, HashMap<String, MethodSpec>>>>,
}

/// 宿主方法返回这个前缀时，引擎把它解释成一个**宿主对象**而不是文本。
///
/// 格式：`\u{1}nebula-obj:<类名>:<实例ID>`。`\u{1}` 在词库源文本里无法出现，
/// 所以插件不可能靠字面量伪造一个对象。
const OBJ_HANDLE_PREFIX: &str = "\u{1}nebula-obj:";

impl HostSession {
    /// 把类的方法表同时装成运行期实例，供 `$类.方法$` 解析。
    /// 不写全局系统变量：两个会话注册同名类时，各查各的。
    fn publish_class(&mut self, class: &str) {
        let methods = self.classes.get(class).cloned().unwrap_or_default();
        let local_value = crate::value::Val::arc();
        local_value.set_class_name(Some(class.to_string()));
        let instance = Arc::new(crate::model::DicClass {
            local_value,
            dic_funcs: Arc::new(HashMap::new()),
            fn_map: Arc::new(methods),
        });
        self.runtime
            .insert(class.to_string(), crate::value::Value::Class(instance));
        self.runtime_arc = None;
    }

    fn drop_class(&mut self, class: &str) {
        self.classes.remove(class);
        self.runtime.remove(class);
        self.runtime_arc = None;
    }

    /// 运行期表的快照；没有变更时复用同一个 Arc（`Run` 不克隆表）。
    fn runtime_snapshot(&mut self) -> Arc<HashMap<String, crate::value::Value>> {
        if let Some(arc) = &self.runtime_arc {
            return arc.clone();
        }
        let arc = Arc::new(self.runtime.clone());
        self.runtime_arc = Some(arc.clone());
        arc
    }
}

fn host_session<'a>(h: *mut c_void) -> Option<&'a mut HostSession> {
    if h.is_null() {
        return None;
    }
    Some(unsafe { &mut *(h as *mut HostSession) })
}

// 回调结果缓冲按线程复用：默认 64 KiB，一次事件分发几百次回调时，
// 每次 new/free 一块 64 KiB 是纯浪费。重入时（回调内又调回引擎触发同一线程的
// 另一个宿主方法）借用会失败，退回一次临时分配，行为不变。
thread_local! {
    static CALLBACK_BUF: std::cell::RefCell<Vec<u8>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 调一次宿主回调并把结果读成 String；失败返回空串。
fn invoke_host(
    cb: NebulaHostMethodCallback,
    user: usize,
    cargs: &CStr,
    out_cap: usize,
) -> String {
    CALLBACK_BUF.with(|cell| {
        if let Ok(mut buf) = cell.try_borrow_mut() {
            if buf.len() < out_cap {
                buf.resize(out_cap, 0);
            }
            let written = unsafe {
                cb(
                    user as *mut c_void,
                    cargs.as_ptr(),
                    buf.as_mut_ptr() as *mut c_char,
                    out_cap as c_longlong,
                )
            };
            return take_reply(&buf, written, out_cap);
        }
        // 重入：外层还借着缓冲，本次退回临时分配。
        let mut buf = vec![0u8; out_cap];
        let written = unsafe {
            cb(
                user as *mut c_void,
                cargs.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                out_cap as c_longlong,
            )
        };
        take_reply(&buf, written, out_cap)
    })
}

fn take_reply(buf: &[u8], written: c_longlong, out_cap: usize) -> String {
    if written <= 0 {
        return String::new();
    }
    let n = (written as usize).min(out_cap.saturating_sub(1));
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// 函数值在 `args_json` 里的表示前缀：后面跟十进制句柄。
///
/// 用 `\u{1}` 开头是因为它不可能出现在正常的词库文本里，宿主一眼就能区分
/// 「这是句柄」还是「这是一段文本」。
const FUNC_HANDLE_PREFIX: &str = "\u{1}nebula-func:";

#[allow(clippy::too_many_arguments)]
fn host_closure(
    _name: String,
    cb: NebulaHostMethodCallback,
    user: usize,
    out_cap: usize,
    kinds: Vec<bool>,
    funcs: FuncTable,
    specs: ClassSpecs,
    instance: Option<String>,
) -> crate::model::NasFunc {
    Arc::new(move |d: &mut crate::inputs::DicInputs| {
        let mut args: Vec<String> = Vec::with_capacity(d.inputs.len() + 1);
        // 对象方法：实例 ID 永远排在实参最前面。词条侧看到的位次不变，
        // 因为宿主回调是「实例 + 原实参」一起收，Java 侧按 [0] 取实例。
        if let Some(id) = instance.as_deref() {
            args.push(id.to_string());
        }
        args.extend(
            d
            .inputs
            .list
            .iter()
            .skip(1)
            .enumerate()
            .map(|(index, value)| {
                // 只有注册时声明为「函数」的位次才转句柄，其余继续按文本拍平。
                if kinds.get(index).copied().unwrap_or(false) {
                    if let crate::value::Value::Func(_) = value {
                        return format!("{FUNC_HANDLE_PREFIX}{}", funcs.store(value.clone()));
                    }
                }
                crate::util::any_to_string(value)
            }),
        );
        let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "[]".to_string());
        let cargs = CString::new(args_json).unwrap_or_default();
        let out = invoke_host(cb, user, cargs.as_c_str(), out_cap);
        // 宿主可以「返回一个对象」：约定前缀 + 类名 + 实例 ID。
        // 我们在这里就地换成一个带独立方法表的 `Value::Class`，词条侧拿到的
        // 就是一个普通对象，`$怪.设 血量 20$` 与内建对象写法完全一致。
        if let Some(rest) = out.strip_prefix(OBJ_HANDLE_PREFIX) {
            if let Some((class, id)) = rest.rsplit_once(':') {
                if let Some(value) = host_object(class, id, &specs, &funcs, out_cap) {
                    return Ok(value);
                }
            }
        }
        Ok(crate::value::Value::Str(out))
    })
}

/// 用某个类的签名表构造一个**宿主对象实例**（每个实例一张方法表）。
///
/// 方法体仍然是同一条宿主回调，只是把实例 ID 预置在实参最前面；对象自身不存字段，
/// 状态由宿主按 ID 保管——这样宿主 GC 与对象生命周期可以分开处理。
fn host_object(
    class: &str,
    instance: &str,
    specs: &ClassSpecs,
    funcs: &FuncTable,
    out_cap: usize,
) -> Option<crate::value::Value> {
    let methods = specs.inner.lock().ok()?.get(class)?.clone();
    if methods.is_empty() {
        return None;
    }
    let mut fn_map = HashMap::with_capacity(methods.len());
    for (name, spec) in methods {
        let bound = host_closure(
            name.clone(),
            spec.cb,
            spec.user,
            out_cap,
            spec.kinds,
            funcs.clone(),
            specs.clone(),
            Some(instance.to_string()),
        );
        fn_map.insert(name, bound);
    }
    let local = crate::value::Val::arc();
    local.set_class_name(Some(class.to_string()));
    Some(crate::value::Value::Class(Arc::new(crate::model::DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// Create a host session. `cfg_json` 支持 `{"outCap": <字节>}`（回调结果缓冲，
/// 缺省 64 KiB，夹在 [1 KiB, 16 MiB]）；其余字段保留给后续阶段。
#[no_mangle]
pub extern "C" fn NebulaHostCreate(cfg_json: *const c_char) -> *mut c_void {
    crate::init();
    let cfg = unsafe { cstr(cfg_json) };
    let s = Box::new(HostSession {
        classes: HashMap::new(),
        runtime: HashMap::new(),
        runtime_arc: None,
        plugins: HashMap::new(),
        epoch: 0,
        dic: None,
        out_cap: host_out_cap(&cfg),
        funcs: FuncTable::default(),
        arg_kinds: HashMap::new(),
        specs: ClassSpecs::default(),
    });
    Box::into_raw(s) as *mut c_void
}

/// 释放句柄。会话的类只存在于句柄内部（解析期表 + 运行期实例），
/// 不写任何全局表，所以这里不需要“回收全局状态”，drop 就够。
#[no_mangle]
pub extern "C" fn NebulaHostDestroy(h: *mut c_void) {
    if !h.is_null() {
        unsafe { drop(Box::from_raw(h as *mut HostSession)) };
    }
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
    // 先取出闭包要带走的三个值，避免在 `classes` 的可变借用期间再读 session。
    let kinds = session
        .arg_kinds
        .get(&(class.clone(), name.clone()))
        .cloned()
        .unwrap_or_default();
    let funcs = session.funcs.clone();
    let specs = session.specs.clone();
    let out_cap = session.out_cap;
    // 留一份签名：宿主方法返回对象时，用它把同一个回调绑到具体实例上。
    if let Ok(mut table) = specs.inner.lock() {
        table.entry(class.clone()).or_default().insert(
            name.clone(),
            MethodSpec {
                cb,
                user: user as usize,
                kinds: kinds.clone(),
            },
        );
    }
    session.classes.entry(class.clone()).or_default().insert(
        name.clone(),
        host_closure(name, cb, user as usize, out_cap, kinds, funcs, specs, None),
    );
    session.publish_class(&class);
    1
}

/// 注册宿主方法，并声明哪些实参位次是「词库函数」。
///
/// `kinds` 是逐字符标记串（`'1'` = 该位次是函数，`'0'` = 普通值），位次从 0 起、不含方法名。
/// 本符号目前只做**登记**：实参转句柄、宿主回点（`NebulaHostCallFunc`）在后续版本接入，
/// 参见 `HostSession.funcs`。没有声明位次时，行为与 `NebulaHostRegisterMethod` 完全一致。
#[no_mangle]
pub extern "C" fn NebulaHostRegisterMethodEx(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
    cb: Option<NebulaHostMethodCallback>,
    user: *mut c_void,
    kinds: *const c_char,
) -> c_int {
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    let flags: Vec<bool> = unsafe { cstr(kinds) }.chars().map(|c| c == '1').collect();
    {
        let Some(session) = host_session(h) else {
            return -1;
        };
        session.arg_kinds.insert((class, name), flags);
    }
    // 先登记位次再注册：`NebulaHostRegisterMethod` 会从 `arg_kinds` 里取这份标记，
    // 交给 `host_closure` 决定哪些实参转句柄。
    NebulaHostRegisterMethod(h, class_name, method_name, cb, user)
}

/// 宿主回点一个函数值句柄。
///
/// 句柄来自 [`NebulaHostRegisterMethodEx`] 声明的函数位次：注册时引擎把实参里的
/// `Value::Func` 存表，把 `\u{1}nebula-func:<句柄>` 交给宿主；宿主在点击等时机用它回调。
///
/// `args_json` 是字符串数组。返回调用结果文本；句柄/词库无效、实参不是数组或调用失败时
/// 返回 `NULL`。输出由 `NebulaFreeString` 释放。
#[no_mangle]
pub extern "C" fn NebulaHostCallFunc(
    h: *mut c_void,
    handle: u64,
    args_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let Some(crate::value::Value::Func(f)) = session.funcs.get(handle) else {
        return std::ptr::null_mut();
    };
    // 作用域与 `NebulaHostDispatch` 保持同一套：宿主变量走 `with_host_vars`，
    // 父帧开一个 call frame。`FuncBox.captured` 会自动还原定义时的局部变量，
    // 但模块 / 实例根沿父帧实时读取——所以这里不能省成空作用域。
    let host_vars = session.runtime_snapshot();
    let raw = unsafe { cstr(args_json) };
    let args: Vec<crate::value::Value> = serde_json::from_str::<Vec<String>>(&raw)
        .map(|list| list.into_iter().map(crate::value::Value::Str).collect())
        .unwrap_or_default();
    let scope = crate::value::DicVal::new();
    scope.scope.set_call_frame(true);
    let result = crate::value::with_host_vars(host_vars, || {
        crate::interp::call_func_value(&dic.data, &scope, &f, args)
    });
    match result {
        Ok(value) => CString::new(crate::util::any_to_string(&value))
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            eprintln!("[nebula] 宿主函数回调失败：{message}");
            std::ptr::null_mut()
        }
    }
}

/// 在**指定插件**的词库里回点一个函数值句柄（宿主 GUI 点击用）。
///
/// `id` 是 `NebulaHostLoadPlugin` 装载进来的插件名；`handle` 来自宿主方法收到的
/// `\u{1}nebula-func:<n>` 实参。作用域与 `NebulaHostDispatchPlugin` 同构：
/// 父帧开 call frame、宿主变量走 `with_host_vars`，`FuncBox.captured` 负责还原闭包局部量。
///
/// 插件或句柄无效返回 `NULL`；成功返回回调结果的文本（`NebulaFreeString` 释放）。
#[no_mangle]
pub extern "C" fn NebulaHostCallFuncPlugin(
    h: *mut c_void,
    id: *const c_char,
    handle: u64,
    args_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    let Some(crate::value::Value::Func(f)) = session.funcs.get(handle) else {
        return std::ptr::null_mut();
    };
    let host_vars = session.runtime_snapshot();
    let raw = unsafe { cstr(args_json) };
    let args: Vec<crate::value::Value> = serde_json::from_str::<Vec<String>>(&raw)
        .map(|list| list.into_iter().map(crate::value::Value::Str).collect())
        .unwrap_or_default();
    let scope = crate::value::DicVal::new();
    scope.scope.set_call_frame(true);
    let result = crate::value::with_host_vars(host_vars, || {
        crate::interp::call_func_value(&plugin.dic.data, &scope, &f, args)
    });
    match result {
        Ok(value) => CString::new(crate::util::any_to_string(&value))
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            eprintln!("[nebula] 插件 {} 的函数回调失败：{message}", id);
            std::ptr::null_mut()
        }
    }
}

/// 注销一个方法；类空了就整类回收（注入表 + 系统变量）。
/// 返回 1 成功，-1 表示句柄/名字无效或该方法不存在。
#[no_mangle]
pub extern "C" fn NebulaHostUnregisterMethod(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
) -> c_int {
    let Some(session) = host_session(h) else { return -1 };
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    if class.is_empty() || name.is_empty() {
        return -1;
    }

    let remaining = match session.classes.get_mut(&class) {
        Some(methods) => {
            if methods.remove(&name).is_none() {
                return -1;
            }
            methods.clone()
        }
        None => return -1,
    };

    if remaining.is_empty() {
        session.drop_class(&class);
    } else {
        session.publish_class(&class);
    }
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
    // 会话作用域：解析期能看见本会话的类（加上全局内置类），结束后自动恢复。
    let classes = Arc::new(session.classes.clone());
    let dic = crate::imports::with_scoped_classes(classes, || {
        Arc::new(NebulaDic::from_text(&path, &text))
    });
    session.dic = Some(dic);
    1
}

/// 把编译诊断转成 JSON 数组文本；主词库与插件共用。
fn warnings_json(warnings: &[crate::model::BuildWarning]) -> String {
    let items: Vec<serde_json::Value> = warnings
        .iter()
        .map(|w| {
            serde_json::json!({
                "code": w.code,
                "level": w.level,
                "file": w.file,
                "line": w.line,
                "column": w.column,
                "text": w.text,
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// 最近一次 `Compile` 留下的诊断（JSON 数组，用 `NebulaFreeString` 释放）。
/// 每项形如 `{"code","level","file","line","column","text"}`；未编译时返回 `[]`。
///
/// 存在的理由：`Compile` 只返回 1/-1，编译错误不会在那里冒出来。
/// 宿主应当在 Compile 之后立刻取一次诊断并决定是否继续。
#[no_mangle]
pub extern "C" fn NebulaHostDiagnostics(h: *mut c_void) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let out = match session.dic.as_ref() {
        Some(dic) => warnings_json(&dic.data.warnings),
        None => "[]".to_string(),
    };
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 某个插件装载时的诊断（JSON 数组，结构同 [`NebulaHostDiagnostics`]）。
/// 插件不存在时返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostPluginDiagnostics(
    h: *mut c_void,
    id: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let Some(plugin) = session.plugins.get(&id) else {
        return std::ptr::null_mut();
    };
    let out = warnings_json(&plugin.dic.data.warnings);
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 某个插件声明的事件名（JSON 字符串数组，已排序去重）。
/// 宿主用它做分发过滤：不订这个事件的插件就别 `DispatchPlugin` 了。插件不存在返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostPluginEventTriggers(
    h: *mut c_void,
    id: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let Some(plugin) = session.plugins.get(&id) else {
        return std::ptr::null_mut();
    };
    let out = serde_json::to_string(&event_names(&plugin.dic)).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// Run one trigger against the compiled dictionary. Free with NebulaFreeString.
#[no_mangle]
pub extern "C" fn NebulaHostRun(h: *mut c_void, trigger: *const c_char) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let trigger = unsafe { cstr(trigger) };
    // 运行期作用域：`$类.方法$` 按名字查变量时，先命中本会话的实例。
    // 快照按需缓存，事件热路径上不再克隆这张表。
    let vars = session.runtime_snapshot();
    let out = crate::value::with_host_vars(vars, || dic_run(dic.as_ref(), &trigger));
    CString::new(out).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

/// 把 `payload_json` 解析成「变量名 → 字符串」。空串当作空对象；
/// 非对象或坏 JSON 返回 None（由调用方决定报错方式）。
fn parse_event_payload(payload: &str) -> Option<Vec<(String, String)>> {
    if payload.trim().is_empty() {
        return Some(Vec::new());
    }
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    let obj = v.as_object()?;
    Some(
        obj.iter()
            .map(|(k, v)| {
                let text = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), text)
            })
            .collect(),
    )
}

/// 在给定词库上跑一次事件；事件名为空或 payload 不是对象时返回 None。
fn dispatch_on(
    dic: &NebulaDic,
    event: &str,
    payload: &str,
    host_vars: Arc<HashMap<String, crate::value::Value>>,
) -> Option<String> {
    if event.is_empty() {
        return None;
    }
    let vars = parse_event_payload(payload)?;
    let scope = crate::value::Val::arc();
    scope.set_call_frame(true);
    for (k, v) in vars {
        scope.set(&k, crate::value::Value::Str(v));
    }
    Some(crate::value::with_host_vars(host_vars, || {
        crate::runner::dic_run_event_with_p(dic, "事件", event, scope)
    }))
}

/// 分发一个事件到**主词库**：执行 `[事件]<名字>` 的处理体。
///
/// `payload_json` 是对象，键值作为字符串变量注入事件帧（`%名字%` 可直接用）。
/// 返回事件输出（可能为空串）；句柄/词库无效、事件名为空、payload 不是 JSON 对象时
/// 返回 `NULL`。输出由 `NebulaFreeString` 释放。
///
/// 已装载插件的事件用 [`NebulaHostDispatchPlugin`]；按 JNI 语义「遍历所有插件并收集动作」
/// 的聚合分发要等动作队列（P1.3）。
#[no_mangle]
pub extern "C" fn NebulaHostDispatch(
    h: *mut c_void,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let event = unsafe { cstr(event) };
    let payload = unsafe { cstr(payload_json) };
    let host_vars = session.runtime_snapshot();
    match dispatch_on(&dic, &event, &payload, host_vars) {
        Some(out) => CString::new(out)
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

/// 词库里声明的事件名（排序去重）。主词库与插件共用。
fn event_names(dic: &NebulaDic) -> Vec<String> {
    let mut names: Vec<String> = dic
        .data
        .dic_funcs
        .get("事件")
        .map(|list| {
            list.iter()
                .map(|e| e.trigger.clone())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.dedup();
    names
}

/// 插件的规模指标：`(自有词条数, 自有事件数)`。
///
/// 必须按 `source_path` 过滤：`dic_funcs` 里混着自动并入的内置库公开函数（几十条），
/// 直接求和会把“21 个内置函数”算成插件的词条。只统计本插件文件里声明的条目。
fn plugin_stats(dic: &NebulaDic) -> (usize, usize) {
    let own = |e: &Arc<crate::model::BuildDic>| e.source_path.as_ref() == dic.path.as_str();
    let entries = dic.data.dic.iter().filter(|e| own(e)).count()
        + dic
            .data
            .dic_funcs
            .values()
            .flatten()
            .filter(|e| own(e))
            .count();
    // 事件数与 `PluginEventTriggers` 必须同源：那边给的是“能分发到的全部事件”（含引入库），
    // 所以计数也用 event_names，别另算一套。
    (entries, event_names(dic).len())
}

/// 本会话词库里声明的事件名（JSON 字符串数组，`NebulaFreeString` 释放）。
/// 未编译时返回 `NULL`；没有 `[事件]` 词条时返回 `[]`。
#[no_mangle]
pub extern "C" fn NebulaHostEventTriggers(h: *mut c_void) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let out = serde_json::to_string(&event_names(&dic)).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 在会话作用域里编译一段词库（宿主注入的类对它可见，且不会流到别的会话）。
fn compile_in_session(session: &HostSession, path: &str, text: &str) -> Arc<NebulaDic> {
    let classes = Arc::new(session.classes.clone());
    crate::imports::with_scoped_classes(classes, || Arc::new(NebulaDic::from_text(path, text)))
}

/// 装载（或替换）一个插件。`id` 由宿主指定（同名覆盖，便于热重载）；
/// `path` 用于相对引入与报错定位；`text` 是词库源码 —— **目录扫描与文件读取留在宿主侧**，
/// 引擎不猜布局，也不碰沙箱外的东西。
///
/// 返回 `1` 成功，`-1` 表示句柄/`id`/`path` 为空。返回 `1` 只代表**编译完成**，
/// 语法与语义问题在 [`NebulaHostPluginDiagnostics`] 里 —— 装载后应当立刻查一次，
/// 否则会以为插件是好的。
#[no_mangle]
pub extern "C" fn NebulaHostLoadPlugin(
    h: *mut c_void,
    id: *const c_char,
    path: *const c_char,
    text: *const c_char,
) -> c_int {
    let Some(session) = host_session(h) else { return -1 };
    let id = unsafe { cstr(id) };
    let path = unsafe { cstr(path) };
    let text = unsafe { cstr(text) };
    if id.is_empty() || path.is_empty() {
        return -1;
    }
    // 数据根：插件目录的父目录 + `_data`。globaldb 的 data.db 由此和词库其他运行数据
    // 收在一处，不再落到进程工作目录下的 database/。
    crate::globaldb::set_data_root(&path);
    // 与主词库同样走会话作用域：插件里也能用宿主注入的类，且不会被别的会话看见。
    let dic = compile_in_session(session, &path, &text);
    session.plugins.insert(id, HostPlugin { path, dic });
    session.epoch += 1;
    1
}

/// 重载一个已存在的插件：沿用原来的 `id` 与 `path`，重新编译新源码，代次 +1。
/// 返回 `1` 成功；`-1` 表示句柄/`id` 为空或插件不存在（要先 `LoadPlugin`）。
///
/// 这是热重载的原语：宿主自己监听文件变化并读出新源码，再调用这里；
/// 引擎不猜文件时间戳，也不替宿主做目录监视。
#[no_mangle]
pub extern "C" fn NebulaHostReloadPlugin(
    h: *mut c_void,
    id: *const c_char,
    text: *const c_char,
) -> c_int {
    let Some(session) = host_session(h) else { return -1 };
    let id = unsafe { cstr(id) };
    let text = unsafe { cstr(text) };
    if id.is_empty() {
        return -1;
    }
    let Some(path) = session.plugins.get(&id).map(|p| p.path.clone()) else {
        return -1;
    };
    let dic = compile_in_session(session, &path, &text);
    session.plugins.insert(id, HostPlugin { path, dic });
    session.epoch += 1;
    1
}

/// 插件注册表的代次（装载/卸载/重载各 +1）。坏句柄返回 `-1`。
#[no_mangle]
pub extern "C" fn NebulaHostEpoch(h: *mut c_void) -> c_longlong {
    match host_session(h) {
        Some(session) => session.epoch,
        None => -1,
    }
}

/// 卸载一个插件。返回 `1` 成功，`-1` 表示句柄/`id` 为空或插件不存在。
#[no_mangle]
pub extern "C" fn NebulaHostUnloadPlugin(h: *mut c_void, id: *const c_char) -> c_int {
    let Some(session) = host_session(h) else { return -1 };
    let id = unsafe { cstr(id) };
    if id.is_empty() {
        return -1;
    }
    if session.plugins.remove(&id).is_some() {
        session.epoch += 1;
        1
    } else {
        -1
    }
}

/// 已装载插件列表（JSON 数组，`NebulaFreeString` 释放）：
/// `[{"id","path","entries","events"}]`，按 id 排序。
/// `entries` 是总词条数（正文 + 各类函数/事件），`events` 是 `[事件]` 条目数。
#[no_mangle]
pub extern "C" fn NebulaHostListPlugins(h: *mut c_void) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let mut items: Vec<(String, String, usize, usize)> = session
        .plugins
        .iter()
        .map(|(id, p)| {
            let (entries, events) = plugin_stats(&p.dic);
            (id.clone(), p.path.clone(), entries, events)
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let json: Vec<serde_json::Value> = items
        .into_iter()
        .map(|(id, path, entries, events)| {
            serde_json::json!({
                "id": id,
                "path": path,
                "entries": entries,
                "events": events,
            })
        })
        .collect();
    let out = serde_json::to_string(&json).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 运行指定插件的触发词。返回输出；插件不存在或尚未装载时返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostRunPlugin(
    h: *mut c_void,
    id: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let trigger = unsafe { cstr(trigger) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    let host_vars = session.runtime_snapshot();
    let out = crate::value::with_host_vars(host_vars, || dic_run(plugin.dic.as_ref(), &trigger));
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 运行插件里**指定段**的某个触发器（`[指令]商店|shop` 这类）。
///
/// `NebulaHostRunPlugin` 按触发器名在全部段里找，遇到 `[函数]商店` 与 `[指令]商店`
/// 同名就会歧义；指令分发必须点名 `section`，否则跑错段。语义与 `NebulaHostDispatchPlugin`
/// 一致：payload 是对象，键值注入帧变量；空串/NULL 当空对象。
#[no_mangle]
pub extern "C" fn NebulaHostRunSection(
    h: *mut c_void,
    id: *const c_char,
    section: *const c_char,
    trigger: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let section = unsafe { cstr(section) };
    let trigger = unsafe { cstr(trigger) };
    let payload = unsafe { cstr(payload_json) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    if section.is_empty() || trigger.is_empty() {
        return std::ptr::null_mut();
    }
    let host_vars = session.runtime_snapshot();
    // 空 payload 也允许：指令可以不带参数。
    let vars = parse_event_payload(&payload).unwrap_or_default();
    let scope = crate::value::Val::arc();
    scope.set_call_frame(true);
    for (k, v) in vars {
        scope.set(&k, crate::value::Value::Str(v));
    }
    let out = crate::value::with_host_vars(host_vars, || {
        crate::runner::dic_run_event_with_p(&plugin.dic, &section, &trigger, scope)
    });
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 向指定插件分发事件（语义同 [`NebulaHostDispatch`]，只是作用在注册表里的某个插件上）。
#[no_mangle]
pub extern "C" fn NebulaHostDispatchPlugin(
    h: *mut c_void,
    id: *const c_char,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let event = unsafe { cstr(event) };
    let payload = unsafe { cstr(payload_json) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    let host_vars = session.runtime_snapshot();
    match dispatch_on(&plugin.dic, &event, &payload, host_vars) {
        Some(out) => CString::new(out)
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

/// 向**所有**声明了该事件的插件分发，返回聚合结果（JSON，`NebulaFreeString` 释放）：
/// `{"outputs":[{"id","text"}],"epoch":N}`，按 id 排序，空输出不收录。
///
/// 这就是 JNI `dispatch` 里「遍历插件 + 收集文本」的那一半；另一半（动作队列、取消标记）
/// 在 FFM 模型里属于宿主 —— 宿主方法本身就是 Java 回调，什么时候执行由宿主决定。
/// 坏句柄 / 空事件名 / 非对象 payload 返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostDispatchAll(
    h: *mut c_void,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let event = unsafe { cstr(event) };
    if event.is_empty() {
        return std::ptr::null_mut();
    }
    let payload = unsafe { cstr(payload_json) };
    if parse_event_payload(&payload).is_none() {
        return std::ptr::null_mut();
    }

    let mut ids: Vec<String> = session.plugins.keys().cloned().collect();
    ids.sort();
    let host_vars = session.runtime_snapshot();
    let mut outputs: Vec<serde_json::Value> = Vec::new();
    for id in ids {
        let Some(plugin) = session.plugins.get(&id).cloned() else { continue };
        // 订了才跑：不然每个事件都要在所有插件上建一次执行帧。
        if !event_names(&plugin.dic).iter().any(|n| n == &event) {
            continue;
        }
        match dispatch_on(&plugin.dic, &event, &payload, host_vars.clone()) {
            Some(text) if !text.is_empty() => {
                outputs.push(serde_json::json!({ "id": id, "text": text }));
            }
            Some(_) => {}
            None => return std::ptr::null_mut(),
        }
    }

    let out = serde_json::json!({
        "outputs": outputs,
        "epoch": session.epoch,
    })
    .to_string();
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[cfg(test)]
mod host_abi_tests {
    use super::*;
    use crate::inputs::Args;
    use crate::model::{BuildValue, SingleValue};
    use crate::value::DicVal;
    use std::sync::Mutex;

    /// 注入类表与系统变量都是进程级的，测试必须串行，否则互删。
    static HOST_SERIAL: Mutex<()> = Mutex::new(());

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
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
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
        let f = session.classes.get("世界").unwrap().get("回声").unwrap();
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

    /// 回调结果缓冲可由 `cfg_json.outCap` 配置，超出末位截断而不是写越界。
    #[test]
    fn out_cap_comes_from_cfg_and_truncates() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(host_out_cap("{}"), HOST_OUT_CAP);
        assert_eq!(host_out_cap("{\"outCap\":100}"), HOST_OUT_CAP_MIN, "低于下限应夹到 1 KiB");
        assert_eq!(host_out_cap("not json"), HOST_OUT_CAP, "坏 JSON 回退缺省");

        let cfg = CString::new("{\"outCap\":1024}").unwrap();
        let h = NebulaHostCreate(cfg.as_ptr());
        assert!(!h.is_null());
        let cls = CString::new("小缓冲").unwrap();
        let name = CString::new("大").unwrap();
        assert_eq!(
            NebulaHostRegisterMethod(h, cls.as_ptr(), name.as_ptr(), Some(echo), std::ptr::null_mut()),
            1
        );

        let session = unsafe { &*(h as *const HostSession) };
        let f = session.classes.get("小缓冲").unwrap().get("大").unwrap();
        let mut d = crate::inputs::DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(vec!["大".to_string(), "x".repeat(2000)]),
            Arc::new(SingleValue::new()),
        );
        let out = f(&mut d).unwrap();
        let s = crate::util::any_to_string(&out);
        assert_eq!(s.len(), 1023, "1024 字节缓冲应最多放 1023 字节结果");
        NebulaHostDestroy(h);
    }

    /// `Compile` 只给 1/-1；编译错误必须能从 `Diagnostics` 取到。
    #[test]
    fn diagnostics_are_queryable_after_compile() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        let path = CString::new("bad.n").unwrap();
        let text = CString::new("\n[f]main\n$未闭合\n").unwrap();
        assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

        let raw = NebulaHostDiagnostics(h);
        assert!(!raw.is_null(), "Diagnostics 不应返回空指针");
        let json = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        crate::ffi::NebulaFreeString(raw);
        assert!(json.starts_with('['), "{json}");
        assert!(json.len() > 2, "未闭合的 $...$ 应产生诊断：{json}");
        assert!(json.contains("\"level\""), "{json}");
        NebulaHostDestroy(h);
    }

    /// 带标记的回调：把 `user` 当成编号写进结果，用来区分两个会话。
    unsafe extern "C" fn tagged(
        user: *mut c_void,
        args: *const c_char,
        out: *mut c_char,
        cap: c_longlong,
    ) -> c_longlong {
        let tag = user as usize;
        let text = CStr::from_ptr(args).to_string_lossy();
        let reply = format!("{tag}:{text}");
        let b = reply.as_bytes();
        let n = b.len().min(cap as usize - 1);
        std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
        *out.add(n) = 0;
        n as c_longlong
    }

    fn run_of(h: *mut c_void) -> String {
        let trigger = CString::new("main").unwrap();
        let raw = NebulaHostRun(h, trigger.as_ptr());
        assert!(!raw.is_null(), "Run 返回空指针");
        let s = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        crate::ffi::NebulaFreeString(raw);
        s
    }

    /// **P2.1 的核心用例**：两个会话注册同名类，各查各的实现，互不覆盖。
    #[test]
    fn two_sessions_with_same_class_are_isolated() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h1 = NebulaHostCreate(std::ptr::null());
        let h2 = NebulaHostCreate(std::ptr::null());
        let cls = CString::new("世界").unwrap();
        let method = CString::new("回声").unwrap();
        assert_eq!(
            NebulaHostRegisterMethod(h1, cls.as_ptr(), method.as_ptr(), Some(tagged), 1usize as *mut c_void),
            1
        );
        assert_eq!(
            NebulaHostRegisterMethod(h2, cls.as_ptr(), method.as_ptr(), Some(tagged), 2usize as *mut c_void),
            1
        );

        let path = CString::new("iso.n").unwrap();
        let text = CString::new("\n[f]main\n$世界.回声 你好$\n").unwrap();
        assert_eq!(NebulaHostCompile(h1, path.as_ptr(), text.as_ptr()), 1);
        assert_eq!(NebulaHostCompile(h2, path.as_ptr(), text.as_ptr()), 1);

        assert_eq!(run_of(h1), "1:[\"你好\"]");
        assert_eq!(run_of(h2), "2:[\"你好\"]");
        // 交错再跑一次，确认不是“最后一次注册赢”
        assert_eq!(run_of(h1), "1:[\"你好\"]");

        NebulaHostDestroy(h1);
        NebulaHostDestroy(h2);
    }

    /// 会话的类不写全局表：注册期间全局变量表与注入类表都不该出现它。
    #[test]
    fn session_classes_never_touch_global_tables() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        let world = CString::new("隔离世界").unwrap();
        let bag = CString::new("隔离背包").unwrap();
        let echo_name = CString::new("回声").unwrap();
        let count_name = CString::new("数量").unwrap();
        assert_eq!(
            NebulaHostRegisterMethod(h, world.as_ptr(), echo_name.as_ptr(), Some(echo), std::ptr::null_mut()),
            1
        );
        assert_eq!(
            NebulaHostRegisterMethod(h, bag.as_ptr(), count_name.as_ptr(), Some(echo), std::ptr::null_mut()),
            1
        );

        assert!(crate::value::get_system_var("隔离世界").is_none(), "会话类不应进全局系统变量");
        assert!(crate::value::get_system_var("隔离背包").is_none(), "会话类不应进全局系统变量");
        let names: Vec<String> = crate::imports::injected_classes()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert!(!names.iter().any(|n| n == "隔离世界" || n == "隔离背包"), "{names:?}");

        // 但会话作用域内必须能看见并调用
        let path = CString::new("scope.n").unwrap();
        let text = CString::new("\n[f]main\n$隔离世界.回声 你好$\n").unwrap();
        assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);
        assert!(run_of(h).contains("ECHO"), "会话作用域内应能调到注入方法");

        NebulaHostDestroy(h);
    }

    /// 缓冲复用后，短结果不能带出上一次的长结果尾巴。
    #[test]
    fn callback_buffer_reuse_does_not_leak_stale_bytes() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        let cls = CString::new("复用世界").unwrap();
        let name = CString::new("回声").unwrap();
        assert_eq!(
            NebulaHostRegisterMethod(h, cls.as_ptr(), name.as_ptr(), Some(echo), std::ptr::null_mut()),
            1
        );
        let session = unsafe { &*(h as *const HostSession) };
        let f = session.classes.get("复用世界").unwrap().get("回声").unwrap();

        let call = |arg: &str| {
            let mut d = crate::inputs::DicInputs::new(
                Arc::new(BuildValue::new()),
                DicVal::new(),
                Args::from_strings(vec!["回声".to_string(), arg.to_string()]),
                Arc::new(SingleValue::new()),
            );
            crate::util::any_to_string(&f(&mut d).unwrap())
        };

        let long = call(&"x".repeat(4000));
        assert!(long.len() > 4000, "第一次应是长结果");
        let short = call("短");
        assert_eq!(short, "ECHO:[\"短\"]", "复用缓冲不能带出上一次的残留");
        // 交错跑，确保缓冲是复用的而不是每次新分配（新分配也不会错，但这条守住语义）
        let long_again = call(&"y".repeat(4000));
        assert!(long_again.starts_with("ECHO:[\"yyy"), "长结果仍完整");
        NebulaHostDestroy(h);
    }

    /// 手工测量用（默认不跑）：
    /// `cargo test -p nebula --release --lib host_callback_alloc_overhead -- --ignored --nocapture`
    ///
    /// 只隔离“结果缓冲”这一项：新旧两条路径喂同一个回调、同一份参数，
    /// 差别仅在于每次都 `vec![0u8; cap]` 还是复用线程缓冲。
    #[test]
    #[ignore = "手工性能测量，不进常规回归"]
    fn host_callback_alloc_overhead() {
        use std::hint::black_box;
        use std::time::Instant;

        const CAP: usize = 64 * 1024;
        const N: usize = 20_000;
        let cargs = CString::new("[\"你好\"]").unwrap();
        let user = 7usize;

        // 预热，避免第一次 TLS 初始化算进来
        for _ in 0..100 {
            black_box(invoke_host(echo, user, cargs.as_c_str(), CAP));
        }

        let t0 = Instant::now();
        for _ in 0..N {
            black_box(invoke_host(echo, user, cargs.as_c_str(), CAP));
        }
        let reused = t0.elapsed();

        let t1 = Instant::now();
        for _ in 0..N {
            let mut out = vec![0u8; CAP];
            let written = unsafe {
                echo(
                    user as *mut c_void,
                    cargs.as_ptr(),
                    out.as_mut_ptr() as *mut c_char,
                    CAP as c_longlong,
                )
            };
            black_box(take_reply(&out, written, CAP));
        }
        let fresh = t1.elapsed();

        println!(
            "callback x{N}: reuse {:?} ({:.0} ns/call), fresh {:?} ({:.0} ns/call), saved {:.0} ns/call",
            reused,
            reused.as_nanos() as f64 / N as f64,
            fresh,
            fresh.as_nanos() as f64 / N as f64,
            (fresh.as_nanos() as f64 - reused.as_nanos() as f64) / N as f64
        );
    }

    /// 注销单个方法后类仍在；注销最后一个方法后整类从会话里消失。
    #[test]
    fn unregister_drops_method_then_empty_class() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        let cls = CString::new("注销世界").unwrap();
        let a = CString::new("甲").unwrap();
        let b = CString::new("乙").unwrap();
        assert_eq!(
            NebulaHostRegisterMethod(h, cls.as_ptr(), a.as_ptr(), Some(echo), std::ptr::null_mut()),
            1
        );
        assert_eq!(
            NebulaHostRegisterMethod(h, cls.as_ptr(), b.as_ptr(), Some(echo), std::ptr::null_mut()),
            1
        );

        assert_eq!(NebulaHostUnregisterMethod(h, cls.as_ptr(), a.as_ptr()), 1);
        {
            let s = unsafe { &*(h as *const HostSession) };
            let methods = s.classes.get("注销世界").expect("类应仍在");
            assert!(methods.contains_key("乙") && !methods.contains_key("甲"));
            assert!(s.runtime.contains_key("注销世界"), "运行期实例应同步更新");
        }

        assert_eq!(NebulaHostUnregisterMethod(h, cls.as_ptr(), b.as_ptr()), 1);
        {
            let s = unsafe { &*(h as *const HostSession) };
            assert!(!s.classes.contains_key("注销世界"));
            assert!(!s.runtime.contains_key("注销世界"));
        }
        assert_eq!(
            NebulaHostUnregisterMethod(h, cls.as_ptr(), a.as_ptr()),
            -1,
            "不存在的类应返回 -1"
        );
        NebulaHostDestroy(h);
    }

    fn take(raw: *mut c_char) -> String {
        assert!(!raw.is_null(), "返回空指针");
        let s = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        crate::ffi::NebulaFreeString(raw);
        s
    }

    /// 事件分发：payload 注入事件帧；未知事件返回空串；坏 payload 返回 NULL。
    #[test]
    fn dispatch_runs_event_with_payload_and_lists_triggers() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        let path = CString::new("evt.n").unwrap();
        let text = CString::new("\n[事件]自定义\n你好%名字%\n\n[事件]无参\nOK\n").unwrap();
        assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

        let triggers = take(NebulaHostEventTriggers(h));
        assert_eq!(triggers, "[\"无参\",\"自定义\"]", "事件名应按字典序去重");

        let event = CString::new("自定义").unwrap();
        let payload = CString::new("{\"名字\":\"小明\"}").unwrap();
        assert_eq!(take(NebulaHostDispatch(h, event.as_ptr(), payload.as_ptr())), "你好小明");

        // 未知事件：仍是合法调用，返回空串
        let unknown = CString::new("不存在").unwrap();
        assert_eq!(take(NebulaHostDispatch(h, unknown.as_ptr(), payload.as_ptr())), "");

        // 坏 payload（数组不是对象）：返回 NULL，让宿主能区分“没输出”和“调用失败”
        let bad = CString::new("[1,2]").unwrap();
        assert!(
            NebulaHostDispatch(h, event.as_ptr(), bad.as_ptr()).is_null(),
            "非对象 payload 应返回 NULL"
        );

        NebulaHostDestroy(h);
    }

    /// 注册表：装载/列出/运行/单插件分发/卸载/诊断。
    #[test]
    fn plugin_registry_roundtrip() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());

        let alpha = CString::new("alpha").unwrap();
        let beta = CString::new("beta").unwrap();
        let alpha_path = CString::new("pkg/alpha/main.n").unwrap();
        let beta_path = CString::new("pkg/beta/main.n").unwrap();
        let alpha_text =
            CString::new("\n[f]主\n插件甲\n\n[事件]自定义\n甲收到%名字%\n").unwrap();
        let beta_text = CString::new("\n[f]主\n插件乙\n").unwrap();
        assert_eq!(
            NebulaHostLoadPlugin(h, alpha.as_ptr(), alpha_path.as_ptr(), alpha_text.as_ptr()),
            1
        );
        assert_eq!(
            NebulaHostLoadPlugin(h, beta.as_ptr(), beta_path.as_ptr(), beta_text.as_ptr()),
            1
        );

        // 列表按 id 排序，并带规模指标（解析 JSON，别比字符串 —— 键序不是契约）
        let listed_json: serde_json::Value =
            serde_json::from_str(&take(NebulaHostListPlugins(h))).unwrap();
        let arr = listed_json.as_array().expect("列表应是数组");
        assert_eq!(arr.len(), 2, "{listed_json}");
        assert_eq!(arr[0]["id"], "alpha");
        assert_eq!(arr[0]["entries"], 2, "alpha 有一个函数词条 + 一个事件词条");
        assert_eq!(arr[0]["events"], 1, "alpha 声明了一个事件");
        assert_eq!(arr[1]["id"], "beta");
        assert_eq!(arr[1]["entries"], 1);
        assert_eq!(arr[1]["events"], 0);

        let main = CString::new("主").unwrap();
        assert_eq!(take(NebulaHostRunPlugin(h, alpha.as_ptr(), main.as_ptr())), "插件甲");
        assert_eq!(take(NebulaHostRunPlugin(h, beta.as_ptr(), main.as_ptr())), "插件乙");

        let event = CString::new("自定义").unwrap();
        let payload = CString::new("{\"名字\":\"小明\"}").unwrap();
        assert_eq!(
            take(NebulaHostDispatchPlugin(h, alpha.as_ptr(), event.as_ptr(), payload.as_ptr())),
            "甲收到小明"
        );
        // 每插件事件表：宿主用它做分发过滤
        assert_eq!(
            take(NebulaHostPluginEventTriggers(h, alpha.as_ptr())),
            "[\"自定义\"]"
        );
        assert_eq!(
            take(NebulaHostPluginEventTriggers(h, beta.as_ptr())),
            "[]",
            "没声明事件的插件应返回空数组"
        );

        // 插件诊断：坏词库要能查到
        let broken = CString::new("broken").unwrap();
        let broken_path = CString::new("pkg/broken/main.n").unwrap();
        let broken_text = CString::new("\n[f]主\n$未闭合\n").unwrap();
        assert_eq!(
            NebulaHostLoadPlugin(h, broken.as_ptr(), broken_path.as_ptr(), broken_text.as_ptr()),
            1
        );
        let diags = take(NebulaHostPluginDiagnostics(h, broken.as_ptr()));
        assert!(diags.len() > 2, "坏插件应有诊断：{diags}");

        // 卸载
        assert_eq!(NebulaHostUnloadPlugin(h, beta.as_ptr()), 1);
        assert_eq!(NebulaHostUnloadPlugin(h, beta.as_ptr()), -1, "重复卸载应返回 -1");
        assert!(
            NebulaHostRunPlugin(h, beta.as_ptr(), main.as_ptr()).is_null(),
            "已卸载插件的运行应返回 NULL"
        );
        let listed = take(NebulaHostListPlugins(h));
        assert!(listed.contains("alpha") && !listed.contains("beta"), "{listed}");

        NebulaHostDestroy(h);
    }

    /// 热重载：沿用 id/path 重编新源码，事件与触发词立刻用新版本，代次递增。
    #[test]
    fn reload_plugin_swaps_code_and_bumps_epoch() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        let id = CString::new("alpha").unwrap();
        let path = CString::new("pkg/alpha/main.n").unwrap();
        let v1 = CString::new("\n[f]主\n一号\n\n[事件]自定义\n旧版%名字%\n").unwrap();
        let main = CString::new("主").unwrap();
        let event = CString::new("自定义").unwrap();
        let payload = CString::new("{\"名字\":\"小明\"}").unwrap();

        assert_eq!(NebulaHostLoadPlugin(h, id.as_ptr(), path.as_ptr(), v1.as_ptr()), 1);
        assert_eq!(NebulaHostEpoch(h), 1);
        assert_eq!(take(NebulaHostRunPlugin(h, id.as_ptr(), main.as_ptr())), "一号");
        assert_eq!(
            take(NebulaHostDispatchPlugin(h, id.as_ptr(), event.as_ptr(), payload.as_ptr())),
            "旧版小明"
        );

        let v2 = CString::new("\n[f]主\n二号\n\n[事件]自定义\n新版%名字%\n").unwrap();
        assert_eq!(NebulaHostReloadPlugin(h, id.as_ptr(), v2.as_ptr()), 1);
        assert_eq!(NebulaHostEpoch(h), 2, "重载应让代次 +1");
        assert_eq!(take(NebulaHostRunPlugin(h, id.as_ptr(), main.as_ptr())), "二号");
        assert_eq!(
            take(NebulaHostDispatchPlugin(h, id.as_ptr(), event.as_ptr(), payload.as_ptr())),
            "新版小明"
        );

        // 重载不存在的插件：失败且不动代次
        let missing = CString::new("nope").unwrap();
        assert_eq!(NebulaHostReloadPlugin(h, missing.as_ptr(), v2.as_ptr()), -1);
        assert_eq!(NebulaHostEpoch(h), 2);

        NebulaHostDestroy(h);
        assert_eq!(NebulaHostEpoch(std::ptr::null_mut()), -1, "坏句柄返回 -1");
    }

    /// 两个会话可以装载同名插件，各跑各的。
    #[test]
    fn plugin_registries_are_session_scoped() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h1 = NebulaHostCreate(std::ptr::null());
        let h2 = NebulaHostCreate(std::ptr::null());
        let id = CString::new("same").unwrap();
        let path = CString::new("pkg/same/main.n").unwrap();
        let text1 = CString::new("\n[f]主\n一号\n").unwrap();
        let text2 = CString::new("\n[f]主\n二号\n").unwrap();
        assert_eq!(NebulaHostLoadPlugin(h1, id.as_ptr(), path.as_ptr(), text1.as_ptr()), 1);
        assert_eq!(NebulaHostLoadPlugin(h2, id.as_ptr(), path.as_ptr(), text2.as_ptr()), 1);

        let main = CString::new("主").unwrap();
        assert_eq!(take(NebulaHostRunPlugin(h1, id.as_ptr(), main.as_ptr())), "一号");
        assert_eq!(take(NebulaHostRunPlugin(h2, id.as_ptr(), main.as_ptr())), "二号");
        NebulaHostDestroy(h1);
        NebulaHostDestroy(h2);
    }

    /// 跨插件聚合分发：只跑订了该事件的插件，输出按 id 排序。
    #[test]
    fn dispatch_all_filters_by_event_and_aggregates() {
        let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = NebulaHostCreate(std::ptr::null());
        // 两个插件订阅自定义事件，一个不订阅
        let alpha = CString::new("alpha").unwrap();
        let gamma = CString::new("gamma").unwrap();
        let beta = CString::new("beta").unwrap();
        let ap = CString::new("pkg/alpha/main.n").unwrap();
        let gp = CString::new("pkg/gamma/main.n").unwrap();
        let bp = CString::new("pkg/beta/main.n").unwrap();
        let at = CString::new("\n[f]主\n甲\n\n[事件]自定义\n甲收到%名字%\n").unwrap();
        let gt = CString::new("\n[f]主\n丙\n\n[事件]自定义\n丙收到%名字%\n").unwrap();
        let bt = CString::new("\n[f]主\n乙\n").unwrap();
        assert_eq!(NebulaHostLoadPlugin(h, alpha.as_ptr(), ap.as_ptr(), at.as_ptr()), 1);
        assert_eq!(NebulaHostLoadPlugin(h, beta.as_ptr(), bp.as_ptr(), bt.as_ptr()), 1);
        assert_eq!(NebulaHostLoadPlugin(h, gamma.as_ptr(), gp.as_ptr(), gt.as_ptr()), 1);

        let event = CString::new("自定义").unwrap();
        let payload = CString::new("{\"名字\":\"小明\"}").unwrap();
        let raw = take(NebulaHostDispatchAll(h, event.as_ptr(), payload.as_ptr()));
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let outs = v["outputs"].as_array().expect("outputs 应是数组");
        assert_eq!(outs.len(), 2, "beta 没订这个事件，不该出现：{raw}");
        assert_eq!(outs[0]["id"], "alpha");
        assert_eq!(outs[0]["text"], "甲收到小明");
        assert_eq!(outs[1]["id"], "gamma");
        assert_eq!(outs[1]["text"], "丙收到小明");
        assert_eq!(v["epoch"], 3);

        // 坏 payload：整体失败，不返回半截结果
        let bad = CString::new("[1,2]").unwrap();
        assert!(NebulaHostDispatchAll(h, event.as_ptr(), bad.as_ptr()).is_null());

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
