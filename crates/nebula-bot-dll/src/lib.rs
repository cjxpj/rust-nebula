//! # nebula-bot-dll
//!
//! Nebula **机器人插件的 C ABI 动态库**。机器人能力已全部改为**纯词库实现**（库资产在库加载器中），
//! 本库单独出一个 DLL，向托管平台（nightwatch 等）暴露机器人 C ABI，
//! 使宿主调用层无需改动即可在「单 DLL」与「引擎 DLL + 机器人 DLL」两份动态库间切换。
//!
//! 导出符号：
//!   - `NebulaInit` / `NebulaVersion` / `NebulaSetDebug`（与引擎 DLL 同签名，供宿主一并初始化）；
//!   - `NebulaBotStart` / `NebulaBotStop` / `NebulaBotStopAll` / `NebulaBotOnline` /
//!     `NebulaBotRunning` / `NebulaBotRemove` / `NebulaBotSetExtraDics` / `NebulaRecall` /
//!     `NebulaReply`；
//!   - `NebulaPollEvent`（宿主轮询收/发/发送结果事件）；
//!   - `NebulaFreeString`（与 legacy 别名 `FreeString`）。
//!
//! 约定：
//!   - 字符串入参一律 `const char*`，返回值由本库分配，调用方必须用 [`NebulaFreeString`] 释放；
//!   - 除 [`NebulaPollEvent`]（返回原始事件 JSON 字符串）外，其余统一返回 JSON 信封
//!     `{"ok":true,"data":...}` / `{"ok":false,"error":"..."}`；
//!   - 每个导出都用 `guard` 捕获 panic，panic 不跨越 FFI 边界；
//!   - 机器人以宿主给定的**数字 ID** 为标识（`section`），词库目录取宿主的 `filePath`
//!     （其下 `dic/` 为词库目录），凭据由 `appID`/`secret` 直接下发，无需 `config.yaml`。

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_longlong};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use nebula_bot_common::qq::{self, client::QqBot, config::QqCfg, runtime};

/// 引擎版本（与引擎 DLL 保持一致）。
const VERSION: &str = nebula_engine::VERSION;

// ===================== 信封 / FFI 辅助 =====================

fn ok_env(data: Value) -> String {
    serde_json::to_string(&json!({ "ok": true, "data": data }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

fn err_env(msg: impl Into<String>) -> String {
    serde_json::to_string(&json!({ "ok": false, "error": msg.into() }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// # Safety
/// `p` 若非空，必须是有效的、以 NUL 结尾的 C 字符串指针。
unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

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

fn guard<F: FnOnce() -> String>(f: F) -> *mut c_char {
    let out = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(s) => s,
        Err(_) => err_env("内部异常：panic 已被捕获"),
    };
    to_cstring(out)
}

fn debug_flag() -> &'static AtomicBool {
    static DEBUG: AtomicBool = AtomicBool::new(false);
    &DEBUG
}

// ===================== 事件队列 =====================

const EV_QUEUE_MAX: usize = 20000;

fn ev_queue() -> &'static Mutex<VecDeque<String>> {
    static Q: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// 入队一个事件（超过上限时丢弃最旧事件）。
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

fn sval(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

/// 安装插件事件钩子（幂等）：把插件发出的规范化事件转成宿主事件 JSON 入队。
/// 插件的 `section` 即宿主下发的机器人数字 ID。
fn install_hook() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        runtime::set_event_hook(Arc::new(|v: Value| {
            let bot_id: i64 = sval(&v["section"]).parse().unwrap_or(0);
            let out = json!({
                "kind": sval(&v["kind"]),
                "botId": bot_id,
                "msgKind": sval(&v["msgKind"]),
                "content": sval(&v["content"]),
                "msgId": sval(&v["msgId"]),
                "group": sval(&v["group"]),
                "user": sval(&v["user"]),
                "scene": sval(&v["scene"]),
                "target": sval(&v["target"]),
            });
            push_event(out.to_string());
        }));
    });
}

// ===================== 机器人账号表 =====================

struct BotEntry {
    cfg: QqCfg,
    app_id: String,
    secret: String,
    running: bool,
}

fn bots() -> &'static Mutex<HashMap<i64, BotEntry>> {
    static BOTS: OnceLock<Mutex<HashMap<i64, BotEntry>>> = OnceLock::new();
    BOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 取运行中的机器人客户端；不在运行则按传入凭据临时构造（供离线发送/撤回）。
fn bot_handle(id: i64, app_id: &str, secret: &str) -> Arc<QqBot> {
    if let Some(b) = qq::rt().bot_of(&id.to_string()) {
        return b;
    }
    QqBot::new(app_id, secret, false, None)
}

/// 按「场景」把内容发送到目标（对齐 nightwatch 的 group/c2c/channel/dm 语义）。
fn send_by_scene(
    qq: &QqBot,
    scene: &str,
    target: &str,
    msg_id: &str,
    content: &str,
) -> Result<Value, String> {
    match scene {
        "channel" => qq.reply_channel_message(target, content, msg_id),
        "dm" => qq.reply_dm_message(target, content, msg_id),
        "c2c" | "private" | "user" => qq.reply_private_message(target, content, msg_id),
        _ => qq.reply_group_message(target, content, msg_id, ""),
    }
}

fn recall_by_scene(qq: &QqBot, scene: &str, target: &str, msg_id: &str) -> Result<Value, String> {
    match scene {
        "c2c" | "private" | "user" => qq.recall_private_message(target, msg_id),
        _ => qq.recall_group_message(target, msg_id),
    }
}

// ===================== 初始化 / 版本 / 调试 =====================

/// 初始化：注册内置函数、安装事件钩子、记录调试开关与数据目录。
///
/// cfgJSON 与引擎 DLL 同构：`{"botsRoot":"...","logDir":"...","debug":true,...}`。
#[no_mangle]
pub extern "C" fn NebulaInit(cfg_json: *const c_char) -> *mut c_char {
    guard(|| {
        install_hook();
        nebula_engine::init();
        // 机器人库全部用词库实现：其资产（`package/<库名>/**` 库资产 + 顶层 `lib/*.n` 插件库）
        // 内嵌于库加载器，这里统一登记（DLL 模式无 dic-loader 插件，故直接调用其登记入口）。
        nebula_plugin_dic_loader::register_packages();
        // 宿主 DLL 模式默认开启词库编译缓存。
        nebula_engine::runner::set_dic_cache(Some(true));
        let raw = unsafe { cstr(cfg_json) };
        if !raw.trim().is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(debug) = v.get("debug").and_then(|x| x.as_bool()) {
                    debug_flag().store(debug, Ordering::Relaxed);
                }
                if let Some(dir) = v.get("botsRoot").and_then(|x| x.as_str()) {
                    if !dir.is_empty() {
                        nebula_engine::layout::set_app_dir(dir);
                        if std::env::var("NEBULA_DATA")
                            .map(|s| s.is_empty())
                            .unwrap_or(true)
                        {
                            std::env::set_var("NEBULA_DATA", dir);
                        }
                    }
                }
                if let Some(al) = v.get("accountLayout") {
                    let gs = |k: &str| al.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                    nebula_engine::layout::set_account_layout(
                        nebula_engine::layout::AccountLayout {
                            my_dic_dir: gs("myDicDir"),
                            my_store_dir: gs("myStoreDir"),
                            my_cloud_dir: gs("myCloudDir"),
                            database_dir: gs("databaseDir"),
                            bot_dic_dir: gs("botDicDir"),
                            private_dir: gs("privateDir"),
                            site_prefix: gs("sitePrefix"),
                        },
                    );
                }
            }
        }
        ok_env(json!({ "version": VERSION }))
    })
}

/// 返回版本号（JSON 信封）。
#[no_mangle]
pub extern "C" fn NebulaVersion() -> *mut c_char {
    guard(|| ok_env(json!(VERSION)))
}

/// 设置调试开关（on=0 关闭，非 0 打开）。
#[no_mangle]
pub extern "C" fn NebulaSetDebug(on: c_int) -> *mut c_char {
    guard(|| {
        debug_flag().store(on != 0, Ordering::Relaxed);
        ok_env(Value::Null)
    })
}

// ===================== 机器人生命周期 =====================

/// 机器人上线（幂等）：以给定 AppID/密钥建立 QQ 网关长连接，事件走 `filePath/dic` 词库。
///
/// `cfg_json`：`{"atCompat":bool,"filterSlash":bool,"debug":bool,"robot":"...","wsIntents":int}`。
#[no_mangle]
pub extern "C" fn NebulaBotStart(
    id: c_longlong,
    app_id: *const c_char,
    secret: *const c_char,
    name: *const c_char,
    file_path: *const c_char,
    cfg_json: *const c_char,
) -> *mut c_char {
    guard(|| {
        install_hook();
        nebula_engine::init();
        let (app_id, secret) = unsafe { (cstr(app_id), cstr(secret)) };
        let name = unsafe { cstr(name) };
        let file_path = unsafe { cstr(file_path) };
        let raw = unsafe { cstr(cfg_json) };
        if app_id.trim().is_empty() || secret.trim().is_empty() {
            return err_env("机器人 AppID 或密钥为空");
        }
        let opts: Value = if raw.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&raw).unwrap_or(Value::Null)
        };
        let gb = |k: &str, d: bool| opts.get(k).and_then(|x| x.as_bool()).unwrap_or(d);
        let gs = |k: &str| {
            opts.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        let gi = |k: &str| opts.get(k).and_then(|x| x.as_i64()).unwrap_or(0);

        let mut cfg = QqCfg::default();
        cfg.section = id.to_string();
        cfg.open = true;
        // 宿主 filePath 即机器人根目录，其下 `dic/` 为词库目录（与 AccountLayout.BotDicDir 一致）。
        cfg.dic = file_path.clone();
        cfg.appid = app_id.clone();
        cfg.secret = secret.clone();
        cfg.at_compat = gb("atCompat", true);
        cfg.filter_slash = gb("filterSlash", true);
        cfg.debug = gb("debug", false);
        cfg.robot = gs("robot");
        cfg.ws_intents = gi("wsIntents");
        cfg.ws = true;

        {
            let mut m = bots().lock().unwrap();
            match m.get_mut(&id) {
                Some(e) => {
                    e.cfg = cfg.clone();
                    e.app_id = app_id.clone();
                    e.secret = secret.clone();
                    e.running = true;
                }
                None => {
                    m.insert(
                        id,
                        BotEntry {
                            cfg: cfg.clone(),
                            app_id: app_id.clone(),
                            secret: secret.clone(),
                            running: true,
                        },
                    );
                }
            }
        }
        if !name.is_empty() {
            runtime::log(&format!("[bot-dll] 机器人 #{}（{}）上线", id, name));
        }
        // 托管平台自管词库目录：默认词库由词库库 `bot-qq` 的 `[f]_初始化` 生成。
        qq::rt().start_one(cfg, false);
        ok_env(Value::Null)
    })
}

/// 机器人下线。
#[no_mangle]
pub extern "C" fn NebulaBotStop(id: c_longlong) -> *mut c_char {
    guard(|| {
        qq::rt().stop_account(&id.to_string());
        if let Some(e) = bots().lock().unwrap().get_mut(&id) {
            e.running = false;
            // 清除外部词库注册，避免机器人 ID 复用时残留。
            nebula_engine::runtime_bus::set_extra_dics(&e.cfg.dic, Vec::new());
        }
        ok_env(Value::Null)
    })
}

/// 停止全部机器人。
#[no_mangle]
pub extern "C" fn NebulaBotStopAll() -> *mut c_char {
    guard(|| {
        qq::rt().stop();
        for e in bots().lock().unwrap().values_mut() {
            e.running = false;
            nebula_engine::runtime_bus::set_extra_dics(&e.cfg.dic, Vec::new());
        }
        ok_env(Value::Null)
    })
}

/// 机器人是否已与网关完成鉴权。
#[no_mangle]
pub extern "C" fn NebulaBotOnline(id: c_longlong) -> *mut c_char {
    guard(|| ok_env(json!(runtime::status_connected(&id.to_string()))))
}

/// 机器人是否已下发上线任务。
#[no_mangle]
pub extern "C" fn NebulaBotRunning(id: c_longlong) -> *mut c_char {
    guard(|| {
        let running = bots()
            .lock()
            .unwrap()
            .get(&id)
            .map(|e| e.running)
            .unwrap_or(false)
            && qq::rt().bot_of(&id.to_string()).is_some();
        ok_env(json!(running))
    })
}

/// 下线机器人并移除其登记（删除机器人时调用，`filePath` 用于清除外部词库注册）。
#[no_mangle]
pub extern "C" fn NebulaBotRemove(id: c_longlong, file_path: *const c_char) -> *mut c_char {
    guard(|| {
        let file_path = unsafe { cstr(file_path) };
        qq::rt().stop_account(&id.to_string());
        let removed = bots().lock().unwrap().remove(&id);
        // 优先用宿主传入的 filePath，否则用被移除机器人记录的路径。
        let key = if !file_path.is_empty() {
            file_path
        } else {
            removed.map(|e| e.cfg.dic).unwrap_or_default()
        };
        if !key.is_empty() {
            nebula_engine::runtime_bus::set_extra_dics(&key, Vec::new());
        }
        ok_env(Value::Null)
    })
}

/// 为已启动的机器人下发外部词库（商城 / 云词库等，执行不落盘到账号目录）。
///
/// `req_json` 为 `[{"virtual":"...","real":"..."}]`；空串或 `[]` 表示清除。
/// 机器人重启（下线 / 再上线）后需由宿主重新下发，与本库「以数字 ID 为标识」的约定一致。
#[no_mangle]
pub extern "C" fn NebulaBotSetExtraDics(id: c_longlong, req_json: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(req_json) };
        let file_path = bots()
            .lock()
            .unwrap()
            .get(&id)
            .map(|e| e.cfg.dic.clone())
            .unwrap_or_default();
        if file_path.is_empty() {
            return err_env("机器人未启动");
        }
        let list: Vec<(String, String)> = if raw.trim().is_empty() {
            Vec::new()
        } else {
            match serde_json::from_str::<Vec<Value>>(&raw) {
                Ok(items) => items
                    .into_iter()
                    .filter_map(|v| {
                        let virtual_path = sval(&v["virtual"]);
                        let real = sval(&v["real"]);
                        if virtual_path.is_empty() || real.is_empty() {
                            None
                        } else {
                            Some((virtual_path, real))
                        }
                    })
                    .collect(),
                Err(e) => return err_env(format!("外部词库配置解析失败: {}", e)),
            }
        };
        let n = list.len();
        nebula_engine::runtime_bus::set_extra_dics(&file_path, list);
        ok_env(Value::from(n))
    })
}

/// 撤回消息（机器人需为发送者或群管理员）。
#[no_mangle]
pub extern "C" fn NebulaRecall(
    id: c_longlong,
    app_id: *const c_char,
    secret: *const c_char,
    scene: *const c_char,
    target: *const c_char,
    msg_id: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (app_id, secret) = unsafe { (cstr(app_id), cstr(secret)) };
        let (scene, target, msg_id) = unsafe { (cstr(scene), cstr(target), cstr(msg_id)) };
        let qq = bot_handle(id, &app_id, &secret);
        match recall_by_scene(&qq, &scene, &target, &msg_id) {
            Ok(_) => ok_env(Value::Null),
            Err(e) => err_env(e),
        }
    })
}

/// 回复 / 发送消息；`msg_id` 为空即主动发送（不带被动回复 msg_id）。
///
/// 会先乐观上报 `send` 事件、发送成功后上报 `sendResult`（含平台消息 ID），
/// 与宿主「在途发送登记 → 真实结果回填」的流程对齐。
#[no_mangle]
pub extern "C" fn NebulaReply(
    id: c_longlong,
    app_id: *const c_char,
    secret: *const c_char,
    scene: *const c_char,
    target: *const c_char,
    msg_id: *const c_char,
    content: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (app_id, secret) = unsafe { (cstr(app_id), cstr(secret)) };
        let (scene, target, msg_id, content) =
            unsafe { (cstr(scene), cstr(target), cstr(msg_id), cstr(content)) };
        let qq = bot_handle(id, &app_id, &secret);
        push_event(
            json!({
                "kind": "send",
                "botId": id,
                "msgKind": "text",
                "content": content,
                "scene": scene,
                "target": target,
            })
            .to_string(),
        );
        match send_by_scene(&qq, &scene, &target, &msg_id, &content) {
            Ok(v) => {
                if let Some(mid) = v.get("id").and_then(|x| x.as_str()) {
                    if !mid.is_empty() {
                        push_event(
                            json!({ "kind": "sendResult", "botId": id, "msgId": mid }).to_string(),
                        );
                    }
                }
                ok_env(Value::Null)
            }
            Err(e) => err_env(e),
        }
    })
}

// ===================== 事件轮询 =====================

/// 取出一个事件（空串表示暂无事件）。返回字段：
/// `{"kind":"recv|send|sendResult","botId":..,"msgKind":..,"content":..,"msgId":..,
///   "group":..,"user":..,"scene":..,"target":..}`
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

/// legacy 别名：释放本库返回的 C 字符串。
///
/// # Safety
/// 同 [`NebulaFreeString`]。
#[no_mangle]
pub extern "C" fn FreeString(s: *mut c_char) {
    NebulaFreeString(s);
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
    fn bot_start_requires_credentials() {
        let id = 1;
        let name = CString::new("").unwrap();
        let path = CString::new("").unwrap();
        let cfg = CString::new("{}").unwrap();
        let empty = CString::new("").unwrap();
        let out = to_str(NebulaBotStart(
            id,
            empty.as_ptr(),
            empty.as_ptr(),
            name.as_ptr(),
            path.as_ptr(),
            cfg.as_ptr(),
        ));
        assert!(out.contains("\"ok\":false"), "{out}");
    }

    #[test]
    fn poll_event_empty_is_safe() {
        assert_eq!(to_str(NebulaPollEvent()), "");
    }
}
