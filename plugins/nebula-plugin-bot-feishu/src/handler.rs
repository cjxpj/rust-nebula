//! 飞书事件回调处理。
//!
//! 流程：签名校验 → Encrypt Key 解密 → URL 验证（challenge 回显）→ 验证令牌校验 →
//! 事件解析（`im.message.receive_v1`）→ 去重 → 构造全局变量并按触发词执行词库 → 动作回传。

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

use aes::cipher::block_padding::NoPadding;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use aes::Aes256;
use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use nebula_engine::{HttpRequest, HttpResponse};

use crate::config::{self, FeishuConfig};
use crate::dicrun::{self, ReplyTarget};

type Aes256CbcDec = cbc::Decryptor<Aes256>;

// ===================== 事件结构 =====================

/// 回调根结构：兼容 URL 验证与事件两种形态。
#[derive(Debug, Default, Clone, Deserialize)]
struct Callback {
    #[serde(default, rename = "type")]
    type_: String,
    #[serde(default)]
    challenge: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    header: Header,
    #[serde(default)]
    event: EventBody,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct Header {
    #[serde(default)]
    event_id: String,
    #[serde(default)]
    event_type: String,
    #[serde(default)]
    token: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct EventBody {
    #[serde(default)]
    message: Message,
    #[serde(default)]
    sender: Sender,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct Message {
    #[serde(default)]
    chat_id: String,
    #[serde(default)]
    chat_type: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    message_id: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct Sender {
    #[serde(default)]
    sender_id: SenderId,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct SenderId {
    #[serde(default)]
    open_id: String,
}

// ===================== 消息去重 =====================

/// 已处理事件键（event_id / message_id）环形集合，容量 2000。
static SEEN: Lazy<Mutex<(HashSet<String>, VecDeque<String>)>> =
    Lazy::new(|| Mutex::new((HashSet::new(), VecDeque::new())));

/// 运行期统计（面板 `feishu_status` 展示用）：最近事件时间/类型、最近错误、累计事件数。
#[derive(Default)]
struct Stats {
    last_event_at: String,
    last_event_type: String,
    last_error: String,
    event_count: u64,
}

static STATS: Lazy<Mutex<Stats>> = Lazy::new(|| Mutex::new(Stats::default()));

fn now_secs_string() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

/// 记录一次进入的事件（时间/类型）。
pub fn record_event(event_type: &str) {
    {
        let mut g = STATS.lock().unwrap_or_else(|e| e.into_inner());
        g.last_event_at = now_secs_string();
        g.last_event_type = event_type.to_string();
        g.event_count = g.event_count.saturating_add(1);
    }
    // 收到回调即视为在线（面板运行期注册表可见）。
    nebula_engine::runtime_bus::set_bot_status("feishu", config::SECTION, true, "", "", "");
}

/// 记录一次错误（最近一条）。
pub fn record_error(msg: &str) {
    STATS.lock().unwrap_or_else(|e| e.into_inner()).last_error = msg.to_string();
    nebula_engine::runtime_bus::set_bot_status("feishu", config::SECTION, false, "", "", msg);
}

/// 最近事件时间（unix 秒字符串）。
pub fn last_event_at() -> String {
    STATS.lock().unwrap_or_else(|e| e.into_inner()).last_event_at.clone()
}

/// 最近事件类型。
pub fn last_event_type() -> String {
    STATS.lock().unwrap_or_else(|e| e.into_inner()).last_event_type.clone()
}

/// 最近错误。
pub fn last_error() -> String {
    STATS.lock().unwrap_or_else(|e| e.into_inner()).last_error.clone()
}

/// 累计事件数。
pub fn event_count() -> u64 {
    STATS.lock().unwrap_or_else(|e| e.into_inner()).event_count
}

/// 返回 `true` 表示该事件已处理过（重复推送）。
fn seen_before(key: &str) -> bool {
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if g.0.contains(key) {
        return true;
    }
    g.0.insert(key.to_string());
    g.1.push_back(key.to_string());
    while g.1.len() > 2000 {
        if let Some(old) = g.1.pop_front() {
            g.0.remove(&old);
        }
    }
    false
}

// ===================== 入口 =====================

/// 处理一次 HTTP 回调。
pub fn handle(req: &HttpRequest) -> HttpResponse {
    let cfg = config::load();
    if !cfg.open {
        return text_response(403, "feishu bot disabled");
    }

    let raw = String::from_utf8_lossy(&req.body).into_owned();

    if let Err(e) = verify_signature(&cfg, req, &raw) {
        record_error(&format!("签名校验失败: {}", e));
        return text_response(401, e);
    }

    let plain = match decrypt_if_needed(&cfg, &raw) {
        Ok(p) => p,
        Err(e) => {
            record_error(&format!("解密失败: {}", e));
            return text_response(400, format!("decrypt failed: {}", e));
        }
    };

    let cb: Callback = match serde_json::from_slice(&plain) {
        Ok(c) => c,
        Err(e) => {
            record_error(&format!("解析失败: {}", e));
            return text_response(400, format!("parse failed: {}", e));
        }
    };

    // URL 验证：回显 challenge。
    if cb.type_ == "url_verification" {
        if !check_token(&cfg, &cb.token) {
            record_error("URL 验证令牌不匹配");
            return text_response(401, "invalid token");
        }
        record_event("url_verification");
        return HttpResponse::json(json!({ "challenge": cb.challenge }));
    }

    // 事件：校验验证令牌。
    if !check_token(&cfg, &cb.header.token) {
        record_error("事件验证令牌不匹配");
        return text_response(401, "invalid token");
    }

    // 去重：优先 event_id，其次 message_id。
    let dedup_key = if !cb.header.event_id.is_empty() {
        cb.header.event_id.clone()
    } else {
        cb.event.message.message_id.clone()
    };
    if !dedup_key.is_empty() && seen_before(&dedup_key) {
        return HttpResponse::json(json!({ "status": "ok", "dup": true }));
    }

    let ev_type = if cb.header.event_type.is_empty() {
        "im.message.receive_v1".to_string()
    } else {
        cb.header.event_type.clone()
    };
    record_event(&ev_type);
    crate::dbg(
        cfg.debug,
        &format!("收到事件: {} raw={}", ev_type, String::from_utf8_lossy(&plain)),
    );

    // 立即返回，词库执行与回发放到独立线程，避免飞书 3 秒超时重推。
    let cfg2 = cfg.clone();
    let cb2 = cb;
    std::thread::spawn(move || dispatch(&cfg2, &cb2));

    HttpResponse::json(json!({ "status": "ok" }))
}

/// 按群聊 / 单聊分发执行词库。
fn dispatch(cfg: &FeishuConfig, cb: &Callback) {
    let m = &cb.event.message;
    let open_id = cb.event.sender.sender_id.open_id.clone();
    let msg_id = m.message_id.clone();
    let admin = dicrun::is_admin(&cfg.dic_root(), &open_id);
    let trigger = extract_text(&m.content);

    match m.chat_type.as_str() {
        "group" => {
            let chat_id = m.chat_id.clone();
            let vars = build_vars("群聊", &chat_id, &open_id, &msg_id, &admin);
            dicrun::run_bot_dic(cfg, vars, &trigger, ReplyTarget::Group(chat_id));
        }
        "p2p" => {
            let vars = build_vars("私聊", "0", &open_id, &msg_id, &admin);
            dicrun::run_bot_dic(
                cfg,
                vars,
                &trigger,
                ReplyTarget::Private(open_id.clone()),
            );
        }
        _ => {}
    }
}

/// 构造注入词库的全局变量。
pub(crate) fn build_vars(
    source: &str,
    group_id: &str,
    open_id: &str,
    msg_id: &str,
    admin: &str,
) -> Vec<(String, String)> {
    vec![
        ("来源".to_string(), source.to_string()),
        ("群号".to_string(), group_id.to_string()),
        ("QQ".to_string(), open_id.to_string()),
        ("MsgId".to_string(), msg_id.to_string()),
        ("MessageID".to_string(), msg_id.to_string()),
        ("主人".to_string(), admin.to_string()),
    ]
}

// ===================== 解密 / 校验 =====================

/// 若为加密事件（`{"encrypt":"..."}`）则解密，否则原样返回。
fn decrypt_if_needed(cfg: &FeishuConfig, raw: &str) -> Result<Vec<u8>, String> {
    let tmp: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let Some(enc) = tmp.get("encrypt") else {
        return Ok(raw.as_bytes().to_vec());
    };
    let enc = enc.as_str().ok_or_else(|| "encrypt 字段非字符串".to_string())?;
    if cfg.encrypt_key.is_empty() {
        return Err("收到加密事件，但未配置飞书「加密密钥」".to_string());
    }
    decrypt(enc, &cfg.encrypt_key)
}

/// AES-256-CBC 解密（key = sha256(加密密钥)，密文前 16 字节为 IV），
/// 再去掉随机前缀/填充（取首个 `{` 到末个 `}`）。
pub(crate) fn decrypt(encrypt: &str, secret: &str) -> Result<Vec<u8>, String> {
    let buf = nebula_engine::util::base64_decode(encrypt)
        .ok_or_else(|| "base64 decode error".to_string())?;
    if buf.len() < 16 {
        return Err("cipher too short".to_string());
    }
    let key = Sha256::digest(secret.as_bytes());
    let iv = &buf[..16];
    let ct = &buf[16..];
    if ct.len() % 16 != 0 {
        return Err("ciphertext is not a multiple of the block size".to_string());
    }
    let mut data = ct.to_vec();
    let dec = Aes256CbcDec::new_from_slices(key.as_slice(), iv)
        .map_err(|_| "AES new cipher error".to_string())?;
    dec.decrypt_padded_mut::<NoPadding>(&mut data)
        .map_err(|_| "decrypt error".to_string())?;
    let start = data.iter().position(|&b| b == b'{').unwrap_or(0);
    let end = data
        .iter()
        .rposition(|&b| b == b'}')
        .map(|i| i + 1)
        .unwrap_or(data.len());
    if end <= start {
        return Ok(data);
    }
    Ok(data[start..end].to_vec())
}

/// 计算飞书事件来源签名：`sha256(timestamp + nonce + EncryptKey + body)` 的十六进制。
pub(crate) fn sign(timestamp: &str, nonce: &str, encrypt_key: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(timestamp.as_bytes());
    h.update(nonce.as_bytes());
    h.update(encrypt_key.as_bytes());
    h.update(body.as_bytes());
    hex(&h.finalize())
}

/// 校验事件来源签名：`sha256(timestamp + nonce + EncryptKey + body)` 的十六进制
/// 对比 `X-Lark-Signature`。未配置加密密钥或未携带签名头时放行（兼容）。
pub(crate) fn verify_signature(
    cfg: &FeishuConfig,
    req: &HttpRequest,
    body: &str,
) -> Result<(), String> {
    if cfg.encrypt_key.is_empty() {
        return Ok(());
    }
    let Some(sig) = req.headers.get("x-lark-signature") else {
        return Ok(());
    };
    let ts = req
        .headers
        .get("x-lark-request-timestamp")
        .cloned()
        .unwrap_or_default();
    let nonce = req
        .headers
        .get("x-lark-request-nonce")
        .cloned()
        .unwrap_or_default();
    let computed = sign(&ts, &nonce, &cfg.encrypt_key, body);
    if &computed != sig {
        return Err("invalid signature".to_string());
    }
    Ok(())
}

/// 校验验证令牌；未配置（为空）时不校验。
pub(crate) fn check_token(cfg: &FeishuConfig, token: &str) -> bool {
    cfg.verify_token.is_empty() || token == cfg.verify_token
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// ===================== 富文本提取 =====================

#[derive(Debug, Default, Deserialize)]
struct RichContent {
    #[serde(default)]
    content: Vec<Vec<Block>>,
}

#[derive(Debug, Default, Deserialize)]
struct Block {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    user_name: String,
    #[serde(default)]
    image_key: String,
}

/// 从消息 content（JSON 字符串）提取可读文本。
pub(crate) fn extract_text(content: &str) -> String {
    // 纯文本
    if let Ok(simple) = serde_json::from_str::<SimpleText>(content) {
        if !simple.text.is_empty() {
            return simple.text;
        }
    }
    // 纯图片
    if let Ok(img) = serde_json::from_str::<SimpleImage>(content) {
        if !img.image_key.is_empty() {
            return format!("[img={}]", img.image_key);
        }
    }
    // 富文本（post）
    if let Ok(rich) = serde_json::from_str::<RichContent>(content) {
        if !rich.content.is_empty() {
            let mut sb = String::new();
            for line in &rich.content {
                for b in line {
                    match b.tag.as_str() {
                        "text" => sb.push_str(&b.text),
                        "at" => {
                            sb.push('@');
                            sb.push_str(&b.user_name);
                            sb.push(' ');
                        }
                        "img" => sb.push_str(&format!("[img={}]", b.image_key)),
                        "emotion" => sb.push_str("[表情]"),
                        "code_block" => sb.push_str("[code_block=,code=]"),
                        _ => {}
                    }
                }
            }
            return sb;
        }
    }
    content.to_string()
}

#[derive(Debug, Default, Deserialize)]
struct SimpleText {
    #[serde(default)]
    text: String,
}

#[derive(Debug, Default, Deserialize)]
struct SimpleImage {
    #[serde(default)]
    image_key: String,
}

// ===================== HTTP 响应工具 =====================

fn text_response(status: u16, body: impl Into<String>) -> HttpResponse {
    HttpResponse {
        status,
        content_type: "text/plain; charset=utf-8".to_string(),
        body: body.into().into_bytes(),
    }
}

// ===================== 单元测试（不依赖网络） =====================

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;
    use std::collections::HashMap;

    fn req_with(headers: &[(&str, &str)]) -> HttpRequest {
        let mut h = HashMap::new();
        for (k, v) in headers {
            h.insert((*k).to_string(), (*v).to_string());
        }
        HttpRequest {
            method: "POST".to_string(),
            path: "/feishu-bot".to_string(),
            query: HashMap::new(),
            headers: h,
            body: Vec::new(),
            remote_addr: "127.0.0.1".to_string(),
        }
    }

    #[test]
    fn extract_text_plain() {
        assert_eq!(extract_text("{\"text\":\"hi @all\"}"), "hi @all");
    }

    #[test]
    fn extract_text_image() {
        assert_eq!(extract_text("{\"image_key\":\"img_abc\"}"), "[img=img_abc]");
    }

    #[test]
    fn extract_text_rich_post() {
        let content = r#"{"title":"","content":[[
            {"tag":"text","text":"hello "},
            {"tag":"at","user_name":"Bob"},
            {"tag":"img","image_key":"k1"},
            {"tag":"emotion","emoji_type":"SMILE"}
        ]]}"#;
        assert_eq!(extract_text(content), "hello @Bob [img=k1][表情]");
    }

    #[test]
    fn extract_text_fallback() {
        // 非 JSON 内容原样返回
        assert_eq!(extract_text("plain-not-json"), "plain-not-json");
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let mut cfg = FeishuConfig::default();
        cfg.encrypt_key = "encrypt-key-demo".to_string();
        let body = r#"{"encrypt":"xxx"}"#;
        let ts = "1700000000";
        let nonce = "nonce123";
        let sig = sign(ts, nonce, &cfg.encrypt_key, body);
        let req = req_with(&[
            ("x-lark-signature", &sig),
            ("x-lark-request-timestamp", ts),
            ("x-lark-request-nonce", nonce),
        ]);
        assert!(verify_signature(&cfg, &req, body).is_ok());

        // 篡改签名必须失败
        let bad = req_with(&[
            ("x-lark-signature", "deadbeef"),
            ("x-lark-request-timestamp", ts),
            ("x-lark-request-nonce", nonce),
        ]);
        assert!(verify_signature(&cfg, &bad, body).is_err());
    }

    #[test]
    fn verify_signature_skips_when_unconfigured_or_missing_header() {
        let cfg = FeishuConfig::default(); // encrypt_key 为空
        let req = req_with(&[("x-lark-signature", "whatever")]);
        assert!(verify_signature(&cfg, &req, "{}").is_ok());

        let mut cfg2 = FeishuConfig::default();
        cfg2.encrypt_key = "k".to_string();
        let req2 = req_with(&[]); // 未携带签名头 → 放行
        assert!(verify_signature(&cfg2, &req2, "{}").is_ok());
    }

    #[test]
    fn decrypt_roundtrip() {
        let secret = "some-encrypt-key";
        let key = Sha256::digest(secret.as_bytes());
        let iv = [7u8; 16];
        let json = br#"{"challenge":"abc123"}"#;

        // 构造 [随机前缀]+json+[填充]，长度补齐到 16 的倍数
        let mut inner: Vec<u8> = Vec::new();
        inner.extend_from_slice(&[1u8; 5]);
        inner.extend_from_slice(json);
        inner.extend_from_slice(&[2u8; 3]);
        while inner.len() % 16 != 0 {
            inner.push(9);
        }

        let mut buf = inner.clone();
        buf.resize(inner.len() + 16, 0);
        let ct = cbc::Encryptor::<Aes256>::new_from_slices(key.as_slice(), &iv)
            .unwrap()
            .encrypt_padded_mut::<NoPadding>(&mut buf, inner.len())
            .unwrap()
            .to_vec();

        let mut full = iv.to_vec();
        full.extend_from_slice(&ct);
        let enc = nebula_engine::util::base64_encode(&full);

        let out = decrypt(&enc, secret).unwrap();
        assert_eq!(out, json);
    }

    #[test]
    fn check_token_behaviour() {
        let mut cfg = FeishuConfig::default();
        assert!(check_token(&cfg, "anything")); // 未配置 → 放行
        cfg.verify_token = "tok".to_string();
        assert!(check_token(&cfg, "tok"));
        assert!(!check_token(&cfg, "bad"));
    }

    #[test]
    fn build_vars_contains_expected_keys() {
        let vars = build_vars("群聊", "g1", "u1", "m1", "null");
        let get = |k: &str| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("来源").as_deref(), Some("群聊"));
        assert_eq!(get("群号").as_deref(), Some("g1"));
        assert_eq!(get("QQ").as_deref(), Some("u1"));
        assert_eq!(get("MsgId").as_deref(), Some("m1"));
        assert_eq!(get("MessageID").as_deref(), Some("m1"));
        assert_eq!(get("主人").as_deref(), Some("null"));
    }
}
