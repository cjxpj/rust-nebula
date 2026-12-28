//! C ABI 引擎 SDK：生命周期、词库执行、沙箱、云渲染与宿主函数注入。

use std::collections::{HashMap, VecDeque};

use std::ffi::{CStr, CString};

use std::os::raw::{c_char, c_int, c_longlong};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use crate::api::ffi::{cstr, err_env, guard, ok_env};

use crate::runtime::dict::runner::{dic_run_event, dic_run_private};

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
            crate::builtins::unregister(&n);
        }
        injected_caps().lock().unwrap().clear();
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
            crate::base::paths::set_app_dir(&d);
            crate::base::paths::set_program_dir(&d);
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
        ok_env(serde_json::json!(crate::security::sandbox::scan(&content)))
    })
}

// 回调结果缓冲按线程复用：默认 64 KiB，一次事件分发几百次回调时，
// 每次 new/free 一块 64 KiB 是纯浪费。重入时（回调内又调回引擎触发同一线程的
// 另一个宿主方法）借用会失败，退回一次临时分配，行为不变。
thread_local! {
    static CALLBACK_BUF: std::cell::RefCell<Vec<u8>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

mod account;
mod web;
mod bridge;
mod host_abi;
mod events;
mod abi;
mod result;
#[allow(unused_imports)]
use account::DEFAULT_ACCOUNT_CORES;
#[allow(unused_imports)]
use account::MAX_ACCOUNT_CORES;
#[allow(unused_imports)]
use account::AcctState;
#[allow(unused_imports)]
use account::accts;
#[allow(unused_imports)]
use account::set_user_cores;
#[allow(unused_imports)]
use account::set_user_vip;
#[allow(unused_imports)]
use account::account_stats;
#[allow(unused_imports)]
use account::EV_QUEUE_MAX;
#[allow(unused_imports)]
use account::ev_queue;
#[allow(unused_imports)]
use account::push_event;
#[allow(unused_imports)]
use account::poll_event;
pub use account::NebulaSetUserCores;
pub use account::NebulaSetUserVip;
pub use account::NebulaAccountStats;
pub use account::NebulaPollEvent;
#[allow(unused_imports)]
use web::WEB_TMP_SEQ;
#[allow(unused_imports)]
use web::run_web;
#[allow(unused_imports)]
use web::apply_engine_config;
pub use web::NebulaDicRunWeb;
pub use web::NebulaCloudServe;
#[allow(unused_imports)]
use web::build_http_request;
pub use bridge::NebulaHostFunc;
#[allow(unused_imports)]
use bridge::injected;
#[allow(unused_imports)]
use bridge::injected_caps;
pub use bridge::NebulaInjectFunc;
pub use bridge::NebulaRemoveFunc;
pub use bridge::NebulaSetInjectFuncCaps;
pub use bridge::NebulaGetInjectFuncCaps;
#[allow(unused_imports)]
use bridge::sdk_discovery;
#[allow(unused_imports)]
use bridge::ws_read_response;
#[allow(unused_imports)]
use bridge::call_running;
pub use bridge::NebulaCallRunning;
pub use bridge::NebulaPanelCall;
#[allow(unused_imports)]
use bridge::take_host_string;
#[allow(unused_imports)]
use bridge::host_result;
pub use host_abi::NebulaHostMethodCallback;
#[allow(unused_imports)]
use host_abi::HOST_OUT_CAP;
#[allow(unused_imports)]
use host_abi::HOST_OUT_CAP_MIN;
#[allow(unused_imports)]
use host_abi::HOST_OUT_CAP_MAX;
#[allow(unused_imports)]
use host_abi::HOST_CB_OVERFLOW;
#[allow(unused_imports)]
use host_abi::host_out_cap;
#[allow(unused_imports)]
use host_abi::HostPlugin;
#[allow(unused_imports)]
use host_abi::HostSession;
#[allow(unused_imports)]
use host_abi::FuncTable;
#[allow(unused_imports)]
use host_abi::MethodSpec;
#[allow(unused_imports)]
use host_abi::ClassSpecs;
#[allow(unused_imports)]
use host_abi::OBJ_HANDLE_PREFIX;
#[allow(unused_imports)]
use host_abi::host_session;
#[allow(unused_imports)]
use host_abi::host_session_exclusive;
#[allow(unused_imports)]
use host_abi::invoke_host;
#[allow(unused_imports)]
use host_abi::take_reply;
#[allow(unused_imports)]
use host_abi::HostReply;
#[allow(unused_imports)]
use host_abi::FUNC_HANDLE_PREFIX;
#[allow(unused_imports)]
use host_abi::host_closure;
#[allow(unused_imports)]
use host_abi::host_object;
pub use host_abi::NebulaHostCreate;
pub use host_abi::NebulaHostDestroy;
pub use host_abi::NebulaHostRegisterMethod;
pub use host_abi::NebulaHostRegisterMethodEx;
pub use host_abi::NebulaHostCallFunc;
pub use host_abi::NebulaHostCallFuncPlugin;
pub use host_abi::NebulaHostUnregisterMethod;
pub use host_abi::NebulaHostSetMethodCaps;
pub use host_abi::NebulaHostGetMethodCaps;
pub use events::NebulaHostCompile;
#[allow(unused_imports)]
use events::warnings_json;
pub use events::NebulaHostDiagnostics;
pub use events::NebulaHostPluginDiagnostics;
pub use events::NebulaHostPluginEventTriggers;
pub use events::NebulaHostRun;
#[allow(unused_imports)]
use events::parse_event_payload;
#[allow(unused_imports)]
use events::dispatch_on;
pub use events::NebulaHostDispatch;
#[allow(unused_imports)]
use events::event_names;
#[allow(unused_imports)]
use events::plugin_stats;
pub use events::NebulaHostEventTriggers;
#[allow(unused_imports)]
use events::compile_in_session;
pub use events::NebulaHostLoadPlugin;
pub use events::NebulaHostReloadPlugin;
pub use events::NebulaHostEpoch;
pub use events::NebulaHostUnloadPlugin;
pub use events::NebulaHostListPlugins;
pub use events::NebulaHostRunPlugin;
pub use events::NebulaHostRunSection;
pub use events::NebulaHostDispatchPlugin;
pub use events::NebulaHostDispatchAll;
pub use abi::NebulaAbiInfo;
#[allow(unused_imports)]
use abi::{NEBULA_ABI_VERSION, NEBULA_HOST_ABI_VERSION, SYMBOL_GENERATIONS};
pub use result::NebulaHostRunResult;
pub use result::NebulaHostDispatchResult;
pub use result::NebulaHostRunPluginResult;
pub use result::NebulaHostDispatchPluginResult;
#[cfg(test)]
mod host_abi_tests;
#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod tests;
