//! 云湖机器人协议实现。
//!
//! - 回调：解析 payload、按 `eventType` 分派。
//! - 发送：发送文本 + 公共 POST。
//! - 触发：注入全局变量、以消息文本为触发词执行单文件词库、把结果回发群。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebula_engine::value::DicVal;
use nebula_engine::{dic_run_timeout, util, HttpResponse, NebulaDic, Value};
use serde::Deserialize;

/// 云湖开放接口基址。
pub const API_URL: &str = "https://chat-go.jwzhd.com/open-apis/v1";

/// 词库执行超时（毫秒）。这里给出 60s 上限避免回调线程长期挂起。
const DIC_TIMEOUT_MS: u64 = 60_000;

// ===================== 回调 payload =====================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Payload {
    #[allow(dead_code)]
    version: String,
    header: Header,
    event: Event,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Header {
    #[serde(rename = "eventId")]
    #[allow(dead_code)]
    event_id: String,
    #[serde(rename = "eventType")]
    event_type: String,
    #[serde(rename = "eventTime")]
    #[allow(dead_code)]
    event_time: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Event {
    sender: Sender,
    chat: Chat,
    message: Message,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Sender {
    #[serde(rename = "senderId")]
    sender_id: String,
    #[serde(rename = "senderNickname")]
    sender_nickname: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Chat {
    #[serde(rename = "chatId")]
    chat_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Message {
    content: Content,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Content {
    text: String,
}

// ===================== 发送 =====================

/// 公共 POST：`{API_URL}/{urlpath}?token={secret}`，JSON body。
fn post_json(urlpath: &str, payload: &serde_json::Value, secret: &str) -> Result<(), String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let url = format!("{}/{}?token={}", API_URL, urlpath, secret);
    let resp = ureq::post(&url)
        .set("Content-Type", "application/json")
        .timeout(Duration::from_secs(30))
        .send_string(&body)
        .map_err(|e| format!("jwzhd: {}", e))?;
    let status = resp.status();
    if status != 200 {
        let body = resp.into_string().unwrap_or_default();
        return Err(format!("jwzhd: status={} body={}", status, body));
    }
    Ok(())
}

/// 发送文本消息：`recvType` 支持 `"user"` 或 `"group"`。
pub fn send_text(recv_id: &str, recv_type: &str, text: &str, secret: &str) -> Result<(), String> {
    let body = build_send_body(recv_id, recv_type, text);
    post_json("bot/send", &body, secret)
}

/// 构造发送文本的请求体。抽出便于单测。
pub(crate) fn build_send_body(recv_id: &str, recv_type: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "recvId": recv_id,
        "recvType": recv_type,
        "contentType": "text",
        "content": { "text": text },
    })
}

// ===================== 触发 =====================

/// 构造注入词库的全局变量。
pub(crate) fn build_vars(group_id: &str, nick: &str, user_id: &str) -> Vec<(String, Value)> {
    vec![
        ("来源".to_string(), Value::Str("群聊".to_string())),
        ("昵称".to_string(), Value::Str(nick.to_string())),
        ("群号".to_string(), Value::Str(group_id.to_string())),
        ("QQ".to_string(), Value::Str(user_id.to_string())),
    ]
}

/// 以消息文本为触发词执行单文件词库，返回词库输出。
fn run_dic(file_path: &str, content: &str, group_id: &str, nick: &str, user_id: &str) -> String {
    if file_path.is_empty() {
        return String::new();
    }
    let bytes = match std::fs::read(file_path) {
        Ok(b) => b,
        Err(_) => return String::new(),
    };
    let text = String::from_utf8_lossy(&bytes).to_string();
    let lines = util::split_lines(text.as_bytes());
    let data = nebula_engine::parser::build_dic(file_path, &lines);
    let dic = NebulaDic {
        data: Arc::new(data),
        path: file_path.to_string(),
        val: DicVal::new(),
    };
    // 注入全局变量
    for (k, v) in build_vars(group_id, nick, user_id) {
        dic.val.g.set(&k, v);
    }

    let arc = Arc::new(dic);
    let out = dic_run_timeout(&arc, content, DIC_TIMEOUT_MS);
    out.output.replace("\\r", "\n")
}

/// 处理一次云湖回调整体流程：解析 → 执行词库 → 回发群消息。
/// 返回应写回的响应体。
///
/// 词库执行与回发放在独立线程执行，HTTP 回调立即返回，避免云湖 5 秒超时重推。
pub fn bot_message(body: &[u8]) -> HttpResponse {
    let payload: Payload = match serde_json::from_slice(body) {
        Ok(p) => p,
        Err(_) => return HttpResponse::text("Bot ErrorData"),
    };
    let cfg = crate::config::load();
    if !cfg.open {
        return HttpResponse::text("");
    }
    crate::dbg(
        cfg.debug,
        &format!(
            "收到事件: {} raw={}",
            payload.header.event_type,
            String::from_utf8_lossy(body)
        ),
    );
    match payload.header.event_type.as_str() {
        "message.receive.normal" => {
            record_event("message.receive.normal");
            let ev = payload.event;
            std::thread::spawn(move || {
                let cfg = crate::config::load();
                let rmsg = run_dic(
                    &cfg.dic,
                    &ev.message.content.text,
                    &ev.chat.chat_id,
                    &ev.sender.sender_nickname,
                    &ev.sender.sender_id,
                );
                if !rmsg.is_empty() {
                    match send_text(&ev.chat.chat_id, "group", &rmsg, &cfg.secret) {
                        Ok(_) => crate::dbg(
                            cfg.debug,
                            &format!("<<< 已回复到群 {}: {}", ev.chat.chat_id, rmsg),
                        ),
                        Err(e) => {
                            record_error(&format!("发送失败: {}", e));
                            crate::dbg(cfg.debug, &format!("<<< 发送失败: {}", e));
                        }
                    }
                }
            });
            HttpResponse::text("Bot Message")
        }
        other => {
            record_event(other);
            HttpResponse::text("")
        }
    }
}

// ===================== 运行期统计 =====================

#[derive(Default)]
struct Stats {
    last_event: String,
    last_event_at: String,
    last_error: String,
    event_count: u64,
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    last_event: String::new(),
    last_event_at: String::new(),
    last_error: String::new(),
    event_count: 0,
});

fn now_secs_string() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

/// 最近一次回调事件的类型（供面板状态展示），同时记录时间与计数。
pub fn record_event(event_type: &str) {
    if let Ok(mut g) = STATS.lock() {
        g.last_event = event_type.to_string();
        g.last_event_at = now_secs_string();
        g.event_count = g.event_count.saturating_add(1);
    }
    // 收到回调即视为在线（面板运行期注册表可见）。
    nebula_engine::runtime_bus::set_bot_status("yunhu", crate::SECTION, true, "", "", "");
}

/// 记录一次错误（最近一条）。
pub fn record_error(msg: &str) {
    if let Ok(mut g) = STATS.lock() {
        g.last_error = msg.to_string();
    }
    nebula_engine::runtime_bus::set_bot_status("yunhu", crate::SECTION, false, "", "", msg);
}

pub fn last_event() -> String {
    STATS.lock().map(|g| g.last_event.clone()).unwrap_or_default()
}

pub fn last_event_at() -> String {
    STATS.lock().map(|g| g.last_event_at.clone()).unwrap_or_default()
}

pub fn last_error() -> String {
    STATS.lock().map(|g| g.last_error.clone()).unwrap_or_default()
}

pub fn event_count() -> u64 {
    STATS.lock().map(|g| g.event_count).unwrap_or(0)
}

// ===================== 单元测试（不依赖网络） =====================

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "version": "1.0",
        "header": { "eventId": "e1", "eventType": "message.receive.normal", "eventTime": 1700000000000 },
        "event": {
            "sender": { "senderId": "u100", "senderNickname": "小明" },
            "chat": { "chatId": "g200" },
            "message": { "content": { "text": "你好" } }
        }
    }"#;

    #[test]
    fn parse_normal_message() {
        let p: Payload = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(p.header.event_type, "message.receive.normal");
        assert_eq!(p.event.chat.chat_id, "g200");
        assert_eq!(p.event.sender.sender_id, "u100");
        assert_eq!(p.event.sender.sender_nickname, "小明");
        assert_eq!(p.event.message.content.text, "你好");
    }

    #[test]
    fn build_vars_matches_go_sets() {
        let vars = build_vars("g200", "小明", "u100");
        let get = |k: &str| {
            vars.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| match v {
                    Value::Str(s) => s.clone(),
                    _ => String::new(),
                })
        };
        assert_eq!(get("来源").as_deref(), Some("群聊"));
        assert_eq!(get("昵称").as_deref(), Some("小明"));
        assert_eq!(get("群号").as_deref(), Some("g200"));
        assert_eq!(get("QQ").as_deref(), Some("u100"));
    }

    #[test]
    fn build_send_body_matches_go() {
        let body = build_send_body("g200", "group", "hi");
        assert_eq!(body["recvId"], "g200");
        assert_eq!(body["recvType"], "group");
        assert_eq!(body["contentType"], "text");
        assert_eq!(body["content"]["text"], "hi");
    }
}
