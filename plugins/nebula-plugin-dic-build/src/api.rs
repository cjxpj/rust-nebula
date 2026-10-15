//! 「编译词库」控制面板 API（由 opui-server `dic` 域迁移而来，含
//! `get_compile_env` / `dic_build` / `dic_build_status`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

use crate::compiler;

/// 注册本插件提供的控制面板 API 类型。
pub fn register(ctx: &PluginContext) {
    let handler: nebula_engine::ApiHandler = Arc::new(handle);
    ctx.register_opui_api(&["get_compile_env", "dic_build", "dic_build_status"], handler);
}

/// 按 `type` 分派编译相关请求。
fn handle(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_compile_env" => get_compile_env(req),
        "dic_build" => dic_build(req),
        "dic_build_status" => dic_build_status(req),
        _ => err("未知的编译词库类型"),
    }
}

// ===================== 响应 / 参数 / 路径辅助 =====================

/// 成功响应（`{"status":"ok", ...}`）。
fn ok(data: serde_json::Value) -> ApiResponse {
    let mut obj = serde_json::Map::new();
    obj.insert("status".to_string(), serde_json::json!("ok"));
    if let serde_json::Value::Object(m) = data {
        for (k, v) in m {
            obj.insert(k, v);
        }
    } else if !data.is_null() {
        obj.insert("data".to_string(), data);
    }
    ApiResponse::ok(serde_json::Value::Object(obj))
}

/// 失败响应（`{"status":"error","error":"..."}`）。
fn err(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::ok(serde_json::json!({ "status": "error", "error": msg.into() }))
}

fn s(req: &ApiRequest, key: &str) -> String {
    req.data
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// 应用主目录：`NEBULA_APP_DIR` 优先，否则当前工作目录。
fn app_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_APP_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 解析应用目录内相对路径为绝对路径。
fn app_join(rel: &str) -> PathBuf {
    let r = rel.replace('\\', "/");
    app_dir().join(r.trim_start_matches('/'))
}

/// 校验词库调试路径：应用目录内相对路径的 `.n` 文件。
fn check_dic_path(path: &str) -> bool {
    if path.is_empty() || Path::new(path).is_absolute() {
        return false;
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    if path.contains("..") {
        return false;
    }
    let clean = path.replace('\\', "/");
    clean != "."
        && clean != ".."
        && !clean.starts_with("../")
        && path.to_ascii_lowercase().ends_with(".n")
}

// ===================== 编译环境探测 =====================

/// 检测词库打包能力（前端据此显隐「编译词库」入口与目标平台）。
fn get_compile_env(_req: &ApiRequest) -> ApiResponse {
    let caps = compiler::caps();
    let host = std::env::consts::OS;
    ok(serde_json::json!({
        "host": host,
        "windows": caps.windows,
        "runner": caps.runner,
        "linux": caps.linux,
        "apk": caps.android,
    }))
}

// ===================== 编译打包（异步任务） =====================

/// 一次词库打包任务的运行状态（异步执行，前端按 taskId 轮询）。
#[derive(Clone, Default)]
struct BuildTask {
    done: bool,
    output: String,
    log: String,
    error: String,
}

/// 打包任务表（taskId → 状态）。
fn build_tasks() -> &'static Mutex<HashMap<String, BuildTask>> {
    static T: OnceLock<Mutex<HashMap<String, BuildTask>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 打包任务 id 自增序号（与毫秒时间戳组合，进程内唯一）。
static BUILD_SEQ: AtomicU64 = AtomicU64::new(0);

/// 词库打包：exe/linux/apk 共用同一份词库文件，异步交给编译器打包并返回 taskId。
fn dic_build(req: &ApiRequest) -> ApiResponse {
    let target = {
        let t = s(req, "target");
        if t.is_empty() {
            "exe".to_string()
        } else {
            t
        }
    };
    let path = s(req, "path");
    let start_path = s(req, "start_path");

    let kind = match target.as_str() {
        "exe" => "windows",
        "linux" => "linux",
        "apk" | "android" => "android",
        "dll" | "so" => "dll",
        other => return err(format!("未知 target，仅支持 exe / linux / apk（{}）", other)),
    };

    // exe/linux/apk 共用同一份词库文件；apk 兼容旧版 start_path 字段。
    // 打包前解析为**绝对路径**（进程工作目录可能已被 `$设置工作目录$` 切换）。
    let mut dic_abs = String::new();
    if matches!(target.as_str(), "exe" | "linux" | "apk" | "android") {
        let mut dp = path.clone();
        if dp.is_empty() && matches!(target.as_str(), "apk" | "android") {
            dp = start_path.clone();
        }
        if dp.is_empty() {
            return err("词库路径不能为空");
        }
        if !check_dic_path(&dp) {
            return err("词库路径不合法");
        }
        dic_abs = app_join(&dp).to_string_lossy().to_string();
    }

    let out_dir = app_dir()
        .join("private/build/dist")
        .to_string_lossy()
        .to_string();
    let task_id = format!(
        "b{}-{}",
        chrono::Local::now().timestamp_millis(),
        BUILD_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    build_tasks()
        .lock()
        .unwrap()
        .insert(task_id.clone(), BuildTask::default());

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
        let mut table = build_tasks().lock().unwrap();
        let entry = table.entry(tid).or_default();
        entry.done = true;
        entry.log = log_hint;
        match result {
            Ok(out) => entry.output = out,
            Err(e) => entry.error = e,
        }
    });

    ok(serde_json::json!({ "taskId": task_id }))
}

/// 查询词库打包任务进度（`dic_build` 异步任务）。
fn dic_build_status(req: &ApiRequest) -> ApiResponse {
    let task_id = s(req, "task_id");
    if task_id.is_empty() {
        return err("任务 id 不能为空");
    }
    let table = build_tasks().lock().unwrap();
    let Some(t) = table.get(&task_id) else {
        return err("任务不存在或已过期");
    };
    ok(serde_json::json!({
        "done": t.done,
        "output": t.output,
        "log": t.log,
        "error": t.error,
        "runOutput": "",
        "runErr": "",
    }))
}
