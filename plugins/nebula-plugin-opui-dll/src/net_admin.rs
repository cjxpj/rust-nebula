//! 服务器管理面板 API 的外置实现（ABI v6）。
//!
//! 从 opui 内置 `net.rs` 迁移的第一批接口：
//!   - `get_websocket` / `close_websocket`
//!   - `get_func_servers` / `save_func_server` / `close_func_server`
//!
//! 迁移方式：内置 opui 在 `external-net-admin` 特性下不再注册这些 type，由本外壳在
//! `start` 阶段通过 `register_opui_api` 接管。服务器数据全部来自 httpd ABI，
//! 不再依赖 `nebula-engine`。

use std::ffi::{c_char, c_void, CStr};

use serde_json::{json, Value};

use nebula_plugin_abi as abi;

const TYPES: &[&str] = &[
    "get_websocket",
    "close_websocket",
    "get_func_servers",
    "save_func_server",
    "close_func_server",
];

/// 在引擎启动后注册（覆盖/补齐内置 opui 的服务器管理 API）。
pub fn register() -> bool {
    let ok = abi::register_opui_api(TYPES, handler, 0);
    if ok {
        abi::log(0, "opui net_admin：服务器管理 API 已由外置插件接管");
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
        "get_websocket" => get_websocket(),
        "close_websocket" => close_websocket(&data),
        "get_func_servers" => get_func_servers(),
        "save_func_server" => save_func_server(&data),
        "close_func_server" => close_func_server(&data),
        _ => err_body("未知的服务器管理类型"),
    };
    let payload = json!({ "status": 200, "body": body }).to_string();
    abi::alloc_bytes(payload.as_bytes())
}

// ===================== 数据来源 =====================

fn servers() -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(&abi::httpd_servers_json()).unwrap_or_default()
}

fn core_addr() -> String {
    abi::httpd_core_json()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("addr").and_then(|x| x.as_str()).map(str::to_string))
        .unwrap_or_default()
}

fn field_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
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

// ===================== WebSocket 管理 =====================

fn get_websocket() -> Value {
    let core = core_addr();
    let cors = abi::httpd_cors_enabled();
    let list: Vec<Value> = servers()
        .into_iter()
        .map(|s| {
            let addr = field_str(&s, "addr");
            let server_addr = if core.is_empty() {
                addr.clone()
            } else {
                core.clone()
            };
            json!({
                "addr": addr,
                "cors": cors,
                "open": field_bool(&s, "running"),
                "closable": !field_bool(&s, "core"),
                "server_addr": server_addr,
            })
        })
        .collect();
    ok_body(json!({ "list": list }))
}

fn close_websocket(data: &Value) -> Value {
    let addr = field_str(data, "addr");
    if addr.is_empty() {
        return err_body("addr is empty");
    }
    match abi::httpd_close(&addr) {
        0 => ok_body(json!({})),
        2 => err_body("核心服务器不可关闭"),
        _ => err_body("服务器不存在"),
    }
}

// ===================== 函数服务器 =====================

fn get_func_servers() -> Value {
    let frp_server = crate::config::get_str("FRP", "服务器").unwrap_or_default();
    let frp_token = crate::config::get_str("FRP", "密钥").unwrap_or_default();
    let frp_debug = crate::config::get_bool("FRP", "调试").unwrap_or(false);
    let cors = abi::httpd_cors_enabled();
    let servers: Vec<Value> = servers()
        .into_iter()
        .map(|s| {
            json!({
                "addr": field_str(&s, "addr"),
                "cors": cors,
                "dic_data": s.get("routerDic").and_then(|v| v.as_str()).unwrap_or(""),
                "core": field_bool(&s, "core"),
                "tls": false,
                "cert_file": "",
                "key_file": "",
                "frp_open": false,
                "frp_server_addr": frp_server,
                "frp_token": frp_token,
                "frp_debug": frp_debug,
            })
        })
        .collect();
    ok_body(json!({ "servers": servers }))
}

fn save_func_server(data: &Value) -> Value {
    let addr = field_str(data, "addr");
    if addr.is_empty() {
        return err_body("addr is empty");
    }
    if abi::httpd_get_json(&addr).is_none() {
        return err_body("服务器不存在");
    }
    abi::httpd_apply_frp(
        &addr,
        field_bool(data, "frp_open"),
        &field_str(data, "frp_server_addr"),
        &field_str(data, "frp_token"),
        field_bool(data, "frp_debug"),
    );
    ok_body(json!({}))
}

fn close_func_server(data: &Value) -> Value {
    let addr = field_str(data, "addr");
    match abi::httpd_close(&addr) {
        0 => {
            abi::httpd_apply_frp(&addr, false, "", "", false);
            ok_body(json!({}))
        }
        2 => err_body("核心服务器不可关闭"),
        _ => err_body("服务器不存在"),
    }
}
