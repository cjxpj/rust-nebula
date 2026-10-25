//! 动态插件导出（`--features dynamic`）。
//!
//! 本模块**不引用 `nebula-engine`**：路径、编译、面板 API 注册全部走宿主 ABI，
//! 因此产出的 cdylib 不会各自持有一份引擎全局状态。

use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::OnceLock;

use nebula_plugin_abi as abi;
use serde_json::{json, Value};

use crate::common;
use crate::compiler;

/// 插件元信息（同时用于 `nebula_plugin_info` 与宿主登记菜单）。
const INFO_JSON: &str = r#"{
  "name": "dic-build",
  "version": "0.1.0",
  "description": "词库编译器（打包为静态链接引擎的单文件运行器）",
  "abi": 9,
  "deps": ["opui"],
  "menus": {
    "groups": [],
    "items": [
      {"id": "compile", "title": "编译词库", "icon": "Box", "group": "", "order": 90, "when": "compile_ready"}
    ]
  }
}"#;

/// 插件信息：静态驻留的 UTF-8 C 字符串。
#[no_mangle]
pub extern "C" fn nebula_plugin_info() -> *const c_char {
    static C: OnceLock<std::ffi::CString> = OnceLock::new();
    C.get_or_init(|| std::ffi::CString::new(INFO_JSON).unwrap_or_default())
        .as_ptr()
}

/// 初始化：校验 ABI 版本、保存宿主能力表、注册面板 API 与菜单。
#[no_mangle]
pub extern "C" fn nebula_plugin_init(host: *const abi::NebulaHostApi) -> c_int {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| init_inner(host))).unwrap_or(5)
}

fn init_inner(host: *const abi::NebulaHostApi) -> c_int {
    if host.is_null() {
        return 1;
    }
    if unsafe { (*host).abi_version } != abi::HOST_ABI_VERSION {
        return 2;
    }
    abi::set_host(host);
    if !abi::register_opui_api(
        &["get_compile_env", "dic_build", "dic_build_status"],
        opui_cb,
        0,
    ) {
        return 3;
    }
    if !abi::register_plugin(INFO_JSON) {
        return 4;
    }
    0
}

#[no_mangle]
pub extern "C" fn nebula_plugin_start() -> c_int {
    0
}

#[no_mangle]
pub extern "C" fn nebula_plugin_stop() -> c_int {
    0
}

// ===================== 面板 API =====================

/// 面板回调：JSON 进、`{"status":200,"body":...}` 出；panic 转成 500。
unsafe extern "C" fn opui_cb(_user: *mut c_void, req_json: *const c_char) -> abi::NebulaBuf {
    let result = std::panic::catch_unwind(|| {
        let raw = if req_json.is_null() {
            String::new()
        } else {
            CStr::from_ptr(req_json).to_string_lossy().into_owned()
        };
        let req: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let body = handle(&req);
        json!({ "status": 200, "body": body }).to_string()
    });
    let text = result.unwrap_or_else(|_| {
        json!({
            "status": 500,
            "body": common::err_body("插件回调异常")
        })
        .to_string()
    });
    abi::alloc_bytes(text.as_bytes())
}

fn handle(req: &Value) -> Value {
    let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let data = req.get("data").cloned().unwrap_or(Value::Null);
    match kind {
        "get_compile_env" => get_compile_env(),
        "dic_build" => dic_build(&data),
        "dic_build_status" => dic_build_status(&data),
        _ => common::err_body("未知的编译词库类型"),
    }
}

/// 检测打包能力（前端据此显隐「编译词库」入口与目标平台）。
fn get_compile_env() -> Value {
    let caps = compiler::caps();
    common::ok_body(json!({
        "host": std::env::consts::OS,
        "windows": caps.windows,
        "runner": caps.runner,
        "linux": caps.linux,
        "apk": caps.android,
    }))
}

/// 词库打包：异步执行，返回 taskId。
fn dic_build(data: &Value) -> Value {
    let target = data
        .get("target")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("exe")
        .to_string();
    let path = data
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let start_path = data
        .get("start_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let kind = match target.as_str() {
        "exe" => "windows",
        "linux" => "linux",
        "apk" | "android" => "android",
        "dll" | "so" => "dll",
        other => {
            return common::err_body(format!("未知 target，仅支持 exe / linux / apk（{other}）"))
        }
    };

    let mut dic_abs = String::new();
    if matches!(target.as_str(), "exe" | "linux" | "apk" | "android") {
        let mut dp = path.clone();
        if dp.is_empty() && matches!(target.as_str(), "apk" | "android") {
            dp = start_path.clone();
        }
        if dp.is_empty() {
            return common::err_body("词库路径不能为空");
        }
        if !common::check_dic_path(&dp) {
            return common::err_body("词库路径不合法");
        }
        dic_abs = app_join(&dp).to_string_lossy().to_string();
    }

    let out_dir = app_join("private/build/dist").to_string_lossy().to_string();
    let task_id = common::next_task_id();
    common::tasks()
        .lock()
        .unwrap()
        .insert(task_id.clone(), common::BuildTask::default());

    let tid = task_id.clone();
    let kind = kind.to_string();
    let log_hint = match kind.as_str() {
        "windows" | "linux" => format!(
            "目标 {}：编译为只静态链接引擎的单文件运行器（nebula-dic）",
            target
        ),
        _ => format!("目标 {} → 编译器打包类型 {}", target, kind),
    };
    std::thread::spawn(move || {
        let result = compiler::build(&kind, &out_dir, &dic_abs);
        let mut table = common::tasks().lock().unwrap();
        let entry = table.entry(tid).or_default();
        entry.done = true;
        entry.log = log_hint;
        match result {
            Ok(out) => entry.output = out,
            Err(e) => entry.error = e,
        }
    });

    common::ok_body(json!({ "taskId": task_id }))
}

/// 查询打包任务进度。
fn dic_build_status(data: &Value) -> Value {
    let task_id = data.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
    if task_id.is_empty() {
        return common::err_body("任务 id 不能为空");
    }
    let table = common::tasks().lock().unwrap();
    let Some(t) = table.get(task_id) else {
        return common::err_body("任务不存在或已过期");
    };
    common::ok_body(json!({
        "done": t.done,
        "output": t.output,
        "log": t.log,
        "error": t.error,
        "runOutput": "",
        "runErr": "",
    }))
}

/// 应用目录内相对路径 → 绝对路径。
fn app_join(rel: &str) -> std::path::PathBuf {
    let dir = abi::app_dir();
    std::path::PathBuf::from(dir).join(rel.replace('\\', "/").trim_start_matches('/'))
}
