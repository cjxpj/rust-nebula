//! 飞书机器人面板（live）控制 API。
//!
//! 说明：飞书机器人仅有配置型 API `get_feishu` / `save_feishu`（已由
//! `nebula-plugin-opui-server` 的 `misc.rs` 注册，本插件不重复注册），**没有**连接 / 调试类
//! live API（飞书为 Webhook 长连接之外的推送式回调，无长连接可管理）。这里补充两个
//! 只读状态与调试发送接口，命名与 `get_feishu` / `save_feishu` 区分，避免覆盖。

use serde_json::json;

use nebula_engine::{ApiRequest, ApiResponse};

use crate::config;
use crate::handler;
use crate::lark;

pub fn handle(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "feishu_status" | "feishu_bot_status" => status(req),
        "feishu_bot_send" => send(req),
        _ => err("未知的飞书机器人类型"),
    }
}

/// 实时状态：是否启用、回调路径、词库路径、是否已配置凭据 / 加密 / 验证令牌，
/// 以及最近事件时间 / 类型、最近错误、累计事件数。
/// 传入 `{"test": true}` 时额外探测 `tenant_access_token` 连通性。
fn status(req: &ApiRequest) -> ApiResponse {
    let cfg = config::load();
    let problems = cfg.validate();
    let mut body = json!({
        "open": cfg.open,
        "path": cfg.route_path(),
        "dic": cfg.dic_root(),
        "appid": cfg.app_id,
        "credentials": cfg.has_credentials(),
        "encrypt": !cfg.encrypt_key.is_empty(),
        "verifyToken": !cfg.verify_token.is_empty(),
        "connected": cfg.open && cfg.has_credentials(),
        "lastEventAt": handler::last_event_at(),
        "lastEventType": handler::last_event_type(),
        "lastError": handler::last_error(),
        "eventCount": handler::event_count(),
        "problems": problems,
    });
    if req.data.get("test").and_then(|v| v.as_bool()).unwrap_or(false) {
        match lark::tenant_token(&cfg) {
            Ok(_) => body["tokenOk"] = json!(true),
            Err(e) => {
                body["tokenOk"] = json!(false);
                body["tokenError"] = json!(e);
            }
        }
    }
    ok(body)
}

/// 调试发送：`{"kind":"group|private","id":"...","text":"...","image_key":"..."}`。
/// 提供 `image_key` 时发送图片，否则发送文本。
fn send(req: &ApiRequest) -> ApiResponse {
    let kind = req.data.get("kind").and_then(|v| v.as_str()).unwrap_or("group");
    let id = s(req, "id");
    let image_key = s(req, "image_key");
    let text = s(req, "text");

    if id.is_empty() {
        return err("缺少目标 id（群 chat_id 或用户 open_id）");
    }
    let cfg = config::load();
    if !cfg.has_credentials() {
        return err("未配置 APPID / 密钥");
    }

    let result = if !image_key.is_empty() {
        if kind == "group" {
            lark::send_group_image(&cfg, &id, &image_key)
        } else {
            lark::send_private_image(&cfg, &id, &image_key)
        }
    } else {
        if text.is_empty() {
            return err("text 与 image_key 至少提供一项");
        }
        if kind == "group" {
            lark::send_group_text(&cfg, &id, &text)
        } else {
            lark::send_private_text(&cfg, &id, &text)
        }
    };

    match result {
        Ok(message_id) => ok(json!({ "messageId": message_id })),
        Err(e) => err(e),
    }
}

fn s(req: &ApiRequest, key: &str) -> String {
    req.data
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn ok(data: serde_json::Value) -> ApiResponse {
    let mut obj = serde_json::Map::new();
    obj.insert("status".to_string(), json!("ok"));
    if let serde_json::Value::Object(m) = data {
        for (k, v) in m {
            obj.insert(k, v);
        }
    }
    ApiResponse::ok(serde_json::Value::Object(obj))
}

fn err(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::ok(json!({ "status": "error", "error": msg.into() }))
}
