//! 编译插件共用部分（静态插件与动态插件都用）：任务表、路径校验、响应体构造。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 一次词库打包任务的运行状态（异步执行，前端按 taskId 轮询）。
#[derive(Clone, Default)]
pub struct BuildTask {
    pub done: bool,
    pub output: String,
    pub log: String,
    pub error: String,
}

/// 打包任务表（taskId → 状态）。
pub fn tasks() -> &'static Mutex<HashMap<String, BuildTask>> {
    static T: OnceLock<Mutex<HashMap<String, BuildTask>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 打包任务 id 自增序号（与毫秒时间戳组合，进程内唯一）。
static BUILD_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn next_task_id() -> String {
    format!(
        "b{}-{}",
        chrono::Local::now().timestamp_millis(),
        BUILD_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

/// 校验词库调试路径：应用目录内相对路径的 `.n` 文件。
pub fn check_dic_path(path: &str) -> bool {
    if path.is_empty() || std::path::Path::new(path).is_absolute() {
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

/// 成功响应体：`{"status":"ok", ...}`。
pub fn ok_body(data: serde_json::Value) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("status".to_string(), serde_json::json!("ok"));
    if let serde_json::Value::Object(m) = data {
        for (k, v) in m {
            obj.insert(k, v);
        }
    } else if !data.is_null() {
        obj.insert("data".to_string(), data);
    }
    serde_json::Value::Object(obj)
}

/// 失败响应体：`{"status":"error","error":"..."}`。
pub fn err_body(msg: impl Into<String>) -> serde_json::Value {
    serde_json::json!({ "status": "error", "error": msg.into() })
}
