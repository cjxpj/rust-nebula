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

fn delete_json(url: &str, token: &str) -> Result<Json, String> {
    let resp = normalize(
        ureq::delete(url)
            .timeout(std::time::Duration::from_secs(30))
            .set("Authorization", &format!("Bearer {}", token))
            .call(),
    )?;
    resp.into_json::<Json>().map_err(|e| e.to_string())
}

fn get_raw(url: &str, token: &str) -> Result<String, String> {
    let resp = normalize(
        ureq::get(url)
            .timeout(std::time::Duration::from_secs(30))
            .set("Authorization", &format!("Bearer {}", token))
            .call(),
    )?;
    resp.into_string().map_err(|e| e.to_string())
}

fn get_bytes(url: &str, token: &str) -> Result<Vec<u8>, String> {
    let resp = normalize(
        ureq::get(url)
            .timeout(std::time::Duration::from_secs(60))
            .set("Authorization", &format!("Bearer {}", token))
            .call(),
    )?;
    let mut buf = Vec::new();
    let mut reader = resp.into_reader();
    reader.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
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

/// 回复消息（引用回复），返回消息 ID。
pub fn reply_message(cfg: &FeishuConfig, message_id: &str, text: &str) -> Result<String, String> {
    let token = tenant_token(cfg)?;
    let url = format!("{}/im/v1/messages/{}/reply", BASE, message_id);
    let body = json!({ "msg_type": "text", "content": text_content(text) });
    let resp = post_json(&url, Some(&token), &body)?;
    let data = check(&resp)?;
    Ok(data
        .get("message_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

/// 撤回消息。
pub fn delete_message(cfg: &FeishuConfig, message_id: &str) -> Result<(), String> {
    let token = tenant_token(cfg)?;
    let url = format!("{}/im/v1/messages/{}", BASE, message_id);
    let resp = delete_json(&url, &token)?;
    check(&resp)?;
    Ok(())
}

/// 表情回复，返回 reaction ID。
pub fn add_reaction(
    cfg: &FeishuConfig,
    message_id: &str,
    emoji_type: &str,
) -> Result<String, String> {
    let token = tenant_token(cfg)?;
    let url = format!("{}/im/v1/messages/{}/reactions", BASE, message_id);
    let body = json!({ "reaction_type": { "emoji_type": emoji_type } });
    let resp = post_json(&url, Some(&token), &body)?;
    let data = check(&resp)?;
    Ok(data
        .get("reaction_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

// ===================== 资源 =====================

/// 获取图片消息的原始二进制内容。
pub fn get_message_resource(
    cfg: &FeishuConfig,
    message_id: &str,
    file_key: &str,
) -> Result<Vec<u8>, String> {
    let token = tenant_token(cfg)?;
    let url = format!(
        "{}/im/v1/messages/{}/resources/{}?type=image",
        BASE, message_id, file_key
    );
    get_bytes(&url, &token)
}

/// 上传图片，返回 image_key。
pub fn upload_image(cfg: &FeishuConfig, data: &[u8]) -> Result<String, String> {
    let token = tenant_token(cfg)?;
    let url = format!("{}/im/v1/images", BASE);
    let boundary = format!("----NebulaFeishuBoundary{}", now_secs());
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"image_type\"\r\n\r\n");
    body.extend_from_slice(b"message\r\n");
    body.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"image\"; filename=\"image\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());

    let resp = normalize(
        ureq::post(&url)
            .timeout(std::time::Duration::from_secs(60))
            .set("Authorization", &format!("Bearer {}", token))
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .send_bytes(&body),
    )?;
    let json: Json = resp.into_json().map_err(|e| e.to_string())?;
    let data = check(&json)?;
    data.get("image_key")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "lark api error: image_key is nil".to_string())
}

// ===================== 群 =====================

/// 获取群信息（原始 JSON 字符串）。
pub fn get_chat_info(cfg: &FeishuConfig, chat_id: &str) -> Result<String, String> {
    let token = tenant_token(cfg)?;
    let url = format!("{}/im/v1/chats/{}", BASE, chat_id);
    get_raw(&url, &token)
}

/// 获取群成员列表（原始 JSON 字符串）。
pub fn get_chat_members(cfg: &FeishuConfig, chat_id: &str) -> Result<String, String> {
    let token = tenant_token(cfg)?;
    let url = format!(
        "{}/im/v1/chats/{}/members?member_id_type=open_id&page_size=100",
        BASE, chat_id
    );
    get_raw(&url, &token)
}

// ===================== 图片数据解析 =====================

/// 图片数据解析：支持 http(s) 链接、data URL、纯 base64、本地文件路径。
pub fn parse_image_data(data: &str) -> Result<Vec<u8>, String> {
    let data = data.trim();
    if data.is_empty() {
        return Err("图片数据为空".to_string());
    }
    if data.starts_with("http://") || data.starts_with("https://") {
        let resp = normalize(ureq::get(data).timeout(std::time::Duration::from_secs(30)).call())?;
        if resp.status() != 200 {
            return Err(format!("图片下载失败: {}", resp.status()));
        }
        let mut buf = Vec::new();
        let mut reader = resp.into_reader();
        reader.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        return Ok(buf);
    }
    if let Some(rest) = data.strip_prefix("data:") {
        // data:image/png;base64,xxx
        let raw = rest
            .split_once(',')
            .map(|(_, r)| r)
            .ok_or_else(|| "无效的 data URL".to_string())?;
        return nebula_engine::util::base64_decode(raw)
            .ok_or_else(|| "无效的 base64 数据".to_string());
    }
    if let Some(raw) = data.strip_prefix("base64,") {
        return nebula_engine::util::base64_decode(raw)
            .ok_or_else(|| "无效的 base64 数据".to_string());
    }
    // 本地文件
    if let Ok(bytes) = std::fs::read(data) {
        return Ok(bytes);
    }
    // 兜底按 base64 处理
    nebula_engine::util::base64_decode(data).ok_or_else(|| "图片数据格式不支持".to_string())
}
