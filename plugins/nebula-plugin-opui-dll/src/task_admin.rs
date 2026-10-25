//! 定时任务面板 API 的外置实现（ABI v7）。
//!
//! 从 opui 内置 `dic.rs` 迁移：
//!   - `get_dic_tasks` / `add_dic_task` / `del_dic_task`
//!
//! 任务表由引擎 `runtime_bus` 持有，本模块只负责参数校验与前端字段映射。

use std::ffi::{c_char, c_void, CStr};

use serde_json::{json, Value};

use nebula_plugin_abi as abi;

const TYPES: &[&str] = &["get_dic_tasks", "add_dic_task", "del_dic_task"];

/// 在引擎启动后注册（内置 opui 在 `external-dic-tasks` 下不再注册这些 type）。
pub fn register() -> bool {
    let ok = abi::register_opui_api(TYPES, handler, 0);
    if ok {
        abi::log(0, "opui task_admin：定时任务 API 已由外置插件接管");
    }
    ok
}

unsafe extern "C" fn handler(_user: *mut c_void, req_json: *const c_char) -> abi::NebulaBuf {
    let text = if req_json.is_null() {
        String::new()
    } else {
        CStr::from_ptr(req_json).to_string_lossy().into_owned()
    };
    let req: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let data = req.get("data").cloned().unwrap_or(Value::Null);

    let body = match kind {
        "get_dic_tasks" => get_dic_tasks(&data),
        "add_dic_task" => add_dic_task(&data),
        "del_dic_task" => del_dic_task(&data),
        _ => err_body("未知的词库任务类型"),
    };
    let payload = json!({ "status": 200, "body": body }).to_string();
    abi::alloc_bytes(payload.as_bytes())
}

// ===================== 辅助 =====================

fn field_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn field_i64(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(|x| x.as_i64()).unwrap_or(0)
}

fn field_bool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

fn ok_body(data: Value) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("status".to_string(), json!("ok"));
    if let Value::Object(m) = data {
        for (k, v) in m {
            obj.insert(k, v);
        }
    } else if !data.is_null() {
        obj.insert("data".to_string(), data);
    }
    Value::Object(obj)
}

fn err_body(msg: impl Into<String>) -> Value {
    json!({ "status": "error", "error": msg.into() })
}

/// ABI 返回的 `{"ok":true,"data":...}` / `{"ok":false,"error":"..."}` → 面板 body。
fn from_envelope(env: &str) -> Value {
    let v: Value = serde_json::from_str(env).unwrap_or(Value::Null);
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        ok_body(v.get("data").cloned().unwrap_or(Value::Null))
    } else {
        err_body(
            v.get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("定时任务操作失败"),
        )
    }
}

// ===================== 定时任务 =====================

fn get_dic_tasks(data: &Value) -> Value {
    let mut limit = field_i64(data, "limit");
    if limit <= 0 {
        limit = 50;
    }
    let mut skip = field_i64(data, "skip");
    if skip < 0 {
        skip = 0;
    }

    let raw: Vec<Value> = serde_json::from_str(&abi::runtime_bus_tasks_json()).unwrap_or_default();
    let items: Vec<Value> = raw.iter().map(task_info_json).collect();
    let total = items.len() as i64;
    let start = skip.min(total) as usize;
    let end = (skip + limit).min(total) as usize;
    ok_body(json!({
        "list": items[start..end].to_vec(),
        "total": total,
        "hasMore": (end as i64) < total,
    }))
}

/// 运行时任务 → 前端字段（`dic_path`/`interval`/`run_at_start`/`async`）。
fn task_info_json(t: &Value) -> Value {
    json!({
        "id": t.get("id").and_then(|v| v.as_str()).unwrap_or(""),
        "dic_path": t.get("dic").and_then(|v| v.as_str()).unwrap_or(""),
        "trigger": t.get("trigger").and_then(|v| v.as_str()).unwrap_or(""),
        "interval": rule_to_interval_display(t.get("rule").and_then(|v| v.as_str()).unwrap_or("")),
        "once": t.get("once").and_then(|v| v.as_bool()).unwrap_or(false),
        "run_at_start": t.get("run_at_start").and_then(|v| v.as_bool()).unwrap_or(false),
        "async": t.get("async").and_then(|v| v.as_bool()).unwrap_or(true),
    })
}

/// 运行时触发规则 → 间隔写法（展示用）。
fn rule_to_interval_display(rule: &str) -> String {
    if let Some(rest) = rule.strip_prefix("interval:") {
        return match rest {
            "1" => "s".to_string(),
            "60" => "m".to_string(),
            "3600" => "h".to_string(),
            "86400" => "d".to_string(),
            other => other.to_string(),
        };
    }
    if let Some(rest) = rule.strip_prefix("cron:") {
        return match rest {
            "0 * * * *" => "整点".to_string(),
            "* * * * *" => "整分".to_string(),
            _ => rule.to_string(),
        };
    }
    rule.to_string()
}

fn add_dic_task(data: &Value) -> Value {
    let mut dic = field_str(data, "dic_path");
    if dic.trim().is_empty() {
        dic = default_debug_dic();
    }
    if !check_dic_path(&dic) {
        return err_body("词库路径不合法");
    }
    let trigger = field_str(data, "trigger");
    let interval = field_str(data, "interval");
    let once = field_bool(data, "once");
    let run_at_start = field_bool(data, "run_at_start");
    // 未传 async 时默认异步执行。
    let async_exec = data.get("async").and_then(|v| v.as_bool()).unwrap_or(true);

    match abi::runtime_bus_add_task(&dic, &trigger, &interval, once, run_at_start, async_exec) {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

fn del_dic_task(data: &Value) -> Value {
    let id = field_str(data, "id");
    if id.is_empty() {
        return err_body("定时任务：编号不能为空");
    }
    match abi::runtime_bus_remove_task(&id) {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

// ===================== 配置 / 路径 =====================

/// 词库调试默认词库：读合并配置 `[词库调试] 默认词库`，未配置时回退 `private/debug.n`。
fn default_debug_dic() -> String {
    crate::config::get_str("词库调试", "默认词库")
        .map(|v| v.trim().replace('\\', "/"))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "private/debug.n".to_string())
}

/// 校验词库调试路径：应用目录内相对路径的 `.n` 文件。
fn check_dic_path(path: &str) -> bool {
    let p = path.replace('\\', "/");
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains(':')
        && !p.split('/').any(|x| x.is_empty() || x == "." || x == "..")
        && p.to_ascii_lowercase().ends_with(".n")
}
