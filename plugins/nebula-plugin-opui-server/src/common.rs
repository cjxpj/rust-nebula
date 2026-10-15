//! 控制面板业务 API 的公共工具。
//!
//! 控制面板 API 约定：请求 `{"id","type","data"}`，响应 `ApiResponse { status, body }`，
//! 通常 body 形如 `{"status":"ok", ...}` 或 `{"status":"error","error":"..."}`。

use std::path::PathBuf;
use std::sync::Arc;

use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

/// 注册一组控制面板 API 类型（多个别名共用一个处理函数）。
pub fn reg(
    ctx: &PluginContext,
    types: &[&str],
    f: impl Fn(&ApiRequest) -> ApiResponse + Send + Sync + 'static,
) {
    ctx.register_opui_api(types, Arc::new(f));
}

/// 成功响应（`{"status":"ok", ...}`）。
pub fn ok(data: serde_json::Value) -> ApiResponse {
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
pub fn err(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::ok(serde_json::json!({ "status": "error", "error": msg.into() }))
}

// ---------- 请求参数取值 ----------

pub fn s(req: &ApiRequest, key: &str) -> String {
    req.data
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn s_or(req: &ApiRequest, key: &str, def: &str) -> String {
    let v = s(req, key);
    if v.is_empty() {
        def.to_string()
    } else {
        v
    }
}

pub fn i(req: &ApiRequest, key: &str) -> i64 {
    req.data.get(key).and_then(|v| v.as_i64()).unwrap_or(0)
}

pub fn b(req: &ApiRequest, key: &str) -> bool {
    req.data.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

pub fn arr(req: &ApiRequest, key: &str) -> Vec<serde_json::Value> {
    req.data
        .get(key)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

// ---------- 目录 ----------

/// 应用数据目录（`NebulaData`）：环境变量 `NEBULA_DATA` 优先，否则 `<cwd>/NebulaData`。
pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_DATA") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("NebulaData")
}

/// 应用主目录：环境变量 `NEBULA_APP_DIR` 优先，否则当前工作目录。
pub fn app_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_APP_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 静态资源根目录：等同运行时应用/数据目录。
///
/// 各插件的内嵌资源（`dic/`、`docs/`、`skills/` 等）在启动时释放到该目录，故此处不再有独立的
/// `assets` 目录；`NEBULA_APP_DIR` 优先（固定绝对路径），否则为进程当前工作目录（`$设置工作目录$` 后即数据目录）。
pub fn static_root() -> PathBuf {
    app_dir()
}

/// 词库根目录（`<数据目录>/dic`）：用户词库所在（控制面板「词库管理」的根）。
pub fn dic_dir() -> PathBuf {
    static_root().join("dic")
}

/// 解析「应用目录相对路径」：控制面板的文件管理器根是**数据目录**（`NebulaData`，
/// 由启动词库 `$设置工作目录$` 确定），统一按应用目录拼接。
pub fn resolve_app_path(rel: &str) -> PathBuf {
    let r = rel.replace('\\', "/");
    let r = r.trim_start_matches('/');
    app_dir().join(r)
}
