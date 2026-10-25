//! 「编译词库」控制面板 API（由 opui-server `dic` 域迁移而来，含
//! `get_compile_env` / `dic_build` / `dic_build_status`）。

use std::path::PathBuf;
use std::sync::Arc;

use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

use crate::common;
use crate::compiler;

/// 注册本插件提供的控制面板 API 类型。
pub fn register(ctx: &PluginContext) {
    let handler: nebula_engine::ApiHandler = Arc::new(handle);
    ctx.register_opui_api(
        &["get_compile_env", "dic_build", "dic_build_status"],
        handler,
    );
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
    ApiResponse::ok(common::ok_body(data))
}

/// 失败响应（`{"status":"error","error":"..."}`）。
fn err(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::ok(common::err_body(msg))
}

fn s(req: &ApiRequest, key: &str) -> String {
    req.data
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// 应用数据目录：统一走引擎的 [`nebula_engine::layout::app_dir`]（宿主下发 / `$set_cwd$` 冻结，
/// 规范化绝对路径），不随工作目录漂移。
fn app_dir() -> PathBuf {
    nebula_engine::layout::app_dir_path()
}

/// 解析应用目录内相对路径为绝对路径。
fn app_join(rel: &str) -> PathBuf {
    let r = rel.replace('\\', "/");
    app_dir().join(r.trim_start_matches('/'))
}

/// 校验词库调试路径：应用目录内相对路径的 `.n` 文件。
fn check_dic_path(path: &str) -> bool {
    common::check_dic_path(path)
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
        other => {
            return err(format!(
                "未知 target，仅支持 exe / linux / apk（{}）",
                other
            ))
        }
    };

    // exe/linux/apk 共用同一份词库文件；apk 兼容旧版 start_path 字段。
    // 打包前解析为**绝对路径**（进程工作目录可能已被 `$set_cwd$` 切换）。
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

    ok(serde_json::json!({ "taskId": task_id }))
}

/// 查询词库打包任务进度（`dic_build` 异步任务）。
fn dic_build_status(req: &ApiRequest) -> ApiResponse {
    let task_id = s(req, "task_id");
    if task_id.is_empty() {
        return err("任务 id 不能为空");
    }
    let table = common::tasks().lock().unwrap();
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
