//! 飞书开放平台 HTTP API 客户端。
//!
//! 直接使用飞书开放平台 REST 接口（`https://open.feishu.cn/open-apis`），
//! 自行维护 `tenant_access_token` 缓存。

use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use once_cell::sync::Lazy;
use serde_json::{json, Value as Json};

use crate::config::FeishuConfig;

/// 开放平台根地址。
const BASE: &str = "https://open.feishu.cn/open-apis";

/// tenant_access_token 缓存：app_id -> (token, 过期时间戳秒)。
static TOKEN_CACHE: Lazy<Mutex<HashMap<String, (String, u64)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ===================== HTTP 基础 =====================

/// 归一化 ureq 结果：HTTP 4xx/5xx 也返回响应体（飞书错误体为 JSON，含 code/msg）。
fn normalize(r: std::result::Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, String> {
    match r {
        Ok(resp) => Ok(resp),
        Err(ureq::Error::Status(_, resp)) => Ok(resp),
        Err(e) => Err(e.to_string()),
    }
}

fn post_json(url: &str, token: Option<&str>, body: &Json) -> Result<Json, String> {
    let mut req = ureq::post(url).timeout(std::time::Duration::from_secs(30));
    if let Some(t) = token {
        req = req.set("Authorization", &format!("Bearer {}", t));
    }
    let resp = normalize(req.send_json(body.clone()))?;
    resp.into_json::<Json>().map_err(|e| e.to_string())
}

/// 校验业务返回码；成功返回 `data` 字段（可能为 Null）。
fn check(resp: &Json) -> Result<Json, String> {
    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = resp.get("msg").and_then(|v| v.as_str()).unwrap_or("");
        return Err(format!("lark api error: code={} msg={}", code, msg));
    }
    Ok(resp.get("data").cloned().unwrap_or(Json::Null))
}

// ===================== 令牌 =====================

/// 获取 `tenant_access_token`（带进程内缓存）。
pub fn tenant_token(cfg: &FeishuConfig) -> Result<String, String> {
    let cache_key = cfg.app_id.clone();
    if let Some((tok, exp)) = lock(&TOKEN_CACHE).get(&cache_key).cloned() {
        if exp > now_secs() + 30 {
            return Ok(tok);
        }
    }
    let url = format!("{}/auth/v3/tenant_access_token/internal", BASE);
    let body = json!({ "app_id": cfg.app_id, "app_secret": cfg.app_secret });
    let resp = post_json(&url, None, &body)?;
    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 {
        let msg = resp.get("msg").and_then(|v| v.as_str()).unwrap_or("");
        return Err(format!(
            "获取 tenant_access_token 失败: code={} msg={}",
            code, msg
        ));
    }
    let token = resp
        .get("tenant_access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if token.is_empty() {
        return Err("获取 tenant_access_token 失败：返回为空".to_string());
    }
    let expire = resp.get("expire").and_then(|v| v.as_i64()).unwrap_or(7200) as u64;
    lock(&TOKEN_CACHE).insert(cache_key, (token.clone(), now_secs() + expire));
    Ok(token)
}

// ===================== 消息 =====================

/// 发送消息（群 / 私聊通用），返回消息 ID。
pub fn send_message(
    cfg: &FeishuConfig,
    receive_id_type: &str,
    receive_id: &str,
    msg_type: &str,
    content: &str,
) -> Result<String, String> {
    let token = tenant_token(cfg)?;
    let url = format!("{}/im/v1/messages?receive_id_type={}", BASE, receive_id_type);
    let body = json!({
        "receive_id": receive_id,
        "msg_type": msg_type,
        "content": content,
    });
    crate::dbg(
        cfg.debug,
        &format!(">>> 发送 {} 到 {}（{}）", msg_type, receive_id, content),
    );
    let result = post_json(&url, Some(&token), &body).and_then(|r| check(&r));
    match &result {
        Ok(d) => crate::dbg(cfg.debug, &format!("<<< 发送成功: {}", d)),
        Err(e) => crate::dbg(cfg.debug, &format!("<<< 发送失败: {}", e)),
    }
    let data = result?;
    Ok(data
        .get("message_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

fn text_content(text: &str) -> String {
    json!({ "text": text }).to_string()
}

fn image_content(image_key: &str) -> String {
    json!({ "image_key": image_key }).to_string()
}

/// 群文本消息。
pub fn send_group_text(cfg: &FeishuConfig, chat_id: &str, text: &str) -> Result<String, String> {
    send_message(cfg, "chat_id", chat_id, "text", &text_content(text))
}

/// 私聊文本消息。
pub fn send_private_text(cfg: &FeishuConfig, open_id: &str, text: &str) -> Result<String, String> {
    send_message(cfg, "open_id", open_id, "text", &text_content(text))
}

/// 群图片消息。
pub fn send_group_image(
    cfg: &FeishuConfig,
    chat_id: &str,
    image_key: &str,
) -> Result<String, String> {
    send_message(cfg, "chat_id", chat_id, "image", &image_content(image_key))
}

/// 私聊图片消息。
pub fn send_private_image(
    cfg: &FeishuConfig,
    open_id: &str,
    image_key: &str,
) -> Result<String, String> {
    send_message(cfg, "open_id", open_id, "image", &image_content(image_key))
}
