//! 词库编译缓存面板 API 的外置实现（ABI v8）。
//!
//! 从 opui 内置 `dic.rs` 迁移：
//!   - `list_dic_cache` / `remove_dic_cache` / `clear_dic_cache`

use std::ffi::{c_char, c_void, CStr};

use serde_json::{json, Value};

use nebula_plugin_abi as abi;

const TYPES: &[&str] = &["list_dic_cache", "remove_dic_cache", "clear_dic_cache"];

pub fn register() -> bool {
    let ok = abi::register_opui_api(TYPES, handler, 0);
    if ok {
        abi::log(0, "opui cache_admin：词库缓存 API 已由外置插件接管");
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
        "list_dic_cache" => list_dic_cache(),
        "remove_dic_cache" => remove_dic_cache(&data),
        "clear_dic_cache" => clear_dic_cache(),
        _ => err_body("未知的词库文档类型"),
    };
    let payload = json!({ "status": 200, "body": body }).to_string();
    abi::alloc_bytes(payload.as_bytes())
}

fn list_dic_cache() -> Value {
    let items: Vec<Value> =
        serde_json::from_str(&abi::imports_dic_cache_json()).unwrap_or_default();
    ok_body(json!({ "items": items }))
}

fn remove_dic_cache(data: &Value) -> Value {
    let name = data.get("name").and_then(|v| v.as_str()).unwrap_or("");
    match abi::imports_remove_dic_cache(name) {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

fn clear_dic_cache() -> Value {
    match abi::imports_clear_dic_cache() {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

// ===================== 辅助 =====================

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

fn from_envelope(env: &str) -> Value {
    let v: Value = serde_json::from_str(env).unwrap_or(Value::Null);
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        ok_body(v.get("data").cloned().unwrap_or(Value::Null))
    } else {
        err_body(
            v.get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("缓存操作失败"),
        )
    }
}
