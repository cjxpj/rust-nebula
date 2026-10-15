//! NapCat（OneBot11）HTTP API 客户端与消息段构造。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value as Json};

use crate::runtime::Sandbox;

/// NapCat 客户端（HTTP API + 正向 WS 基址）。
pub struct NapCatBot {
    /// HTTP API 基址（如 `http://127.0.0.1:3000`）。
    pub api_addr: String,
    pub secret: String,
    /// 调试打印。
    pub debug: bool,
    pub sandbox: Option<Arc<Sandbox>>,
}

impl NapCatBot {
    pub fn new(
        api_addr: impl Into<String>,
        secret: impl Into<String>,
        debug: bool,
        sandbox: Option<Arc<Sandbox>>,
    ) -> Arc<NapCatBot> {
        Arc::new(NapCatBot {
            api_addr: api_addr.into(),
            secret: secret.into(),
            debug,
            sandbox,
        })
    }

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build()
    }

    /// 「调试打印」输出（关闭时为空操作）。
    fn dbg(&self, msg: &str) {
        if self.debug {
            crate::runtime::log(&format!("NapCat {}", msg));
        }
    }

    /// 调用一个 OneBot11 action；请求体带唯一 `echo` 并校验响应 echo 一致。
    ///
    /// 失败统一返回可读错误（含 HTTP 状态码 / OneBot retcode / wording），
    /// 便于面板与日志定位；绝不 panic。
    pub fn action(&self, action: &str, params: Json) -> Result<Json, String> {
        let echo = uuid::Uuid::new_v4().simple().to_string();
        let body = json!({ "action": action, "params": params, "echo": echo });
        self.dbg(&format!(">>> {}", body));
        let url = format!("{}/{}", self.api_addr.trim_end_matches('/'), action);
        let mut req = Self::agent().post(&url).set("Content-Type", "application/json");
        if !self.secret.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.secret));
        }
        let resp = match req.send_json(body) {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                let msg = format!("NapCat 调用 {} 失败: HTTP {} {}", action, code, onebot_err_text(&text, code));
                self.dbg(&msg);
                return Err(msg);
            }
            Err(e) => {
                let msg = format!("NapCat 调用 {} 失败: {}", action, e);
                self.dbg(&msg);
                return Err(msg);
            }
        };
        let v: Json = resp.into_json().map_err(|e| {
            let msg = format!("NapCat 调用 {} 响应解析失败: {}", action, e);
            self.dbg(&msg);
            msg
        })?;
        if let Some(e) = v.get("echo").and_then(|x| x.as_str()) {
            if e != echo {
                let msg = format!("NapCat 调用 {} 失败: echo 不匹配", action);
                self.dbg(&msg);
                return Err(msg);
            }
        }
        if v.get("status").and_then(|x| x.as_str()) == Some("failed") {
            let retcode = v.get("retcode").and_then(|x| x.as_i64()).unwrap_or(-1);
            let wording = v
                .get("wording")
                .or_else(|| v.get("message"))
                .and_then(|x| x.as_str())
                .unwrap_or("");
            let msg = format!("NapCat 调用 {} 失败: retcode={} {}", action, retcode, wording);
            self.dbg(&msg);
            return Err(msg);
        }
        self.dbg(&format!("<<< {} 返回: {}", action, v));
        Ok(v)
    }

    /// 发送群消息（消息段数组）。
    pub fn send_group_msg(&self, group_id: i64, message: Json) -> Result<Json, String> {
        if let Some(sb) = &self.sandbox {
            capture_segments(sb, &message);
            return Ok(json!({ "status": "ok", "data": { "message_id": 0 } }));
        }
        self.action("send_group_msg", json!({ "group_id": group_id, "message": message }))
    }

    /// 发送私聊消息（消息段数组）。
    pub fn send_private_msg(&self, user_id: i64, message: Json) -> Result<Json, String> {
        if let Some(sb) = &self.sandbox {
            capture_segments(sb, &message);
            return Ok(json!({ "status": "ok", "data": { "message_id": 0 } }));
        }
        self.action("send_private_msg", json!({ "user_id": user_id, "message": message }))
    }

    pub fn get_group_list(&self) -> Result<Json, String> {
        self.action("get_group_list", json!({}))
    }
    pub fn get_friend_list(&self) -> Result<Json, String> {
        self.action("get_friend_list", json!({}))
    }
    pub fn get_login_info(&self) -> Result<Json, String> {
        self.action("get_login_info", json!({}))
    }
    pub fn get_group_info(&self, group_id: i64) -> Result<Json, String> {
        self.action("get_group_info", json!({ "group_id": group_id }))
    }
    pub fn get_group_member_info(&self, group_id: i64, user_id: i64) -> Result<Json, String> {
        self.action("get_group_member_info", json!({ "group_id": group_id, "user_id": user_id }))
    }
    pub fn get_group_member_list(&self, group_id: i64, no_cache: bool) -> Result<Json, String> {
        self.action("get_group_member_list", json!({ "group_id": group_id, "no_cache": no_cache }))
    }
    pub fn get_msg(&self, message_id: i64) -> Result<Json, String> {
        self.action("get_msg", json!({ "message_id": message_id }))
    }
    pub fn delete_msg(&self, message_id: i64) -> Result<Json, String> {
        self.action("delete_msg", json!({ "message_id": message_id }))
    }
    pub fn set_group_ban(&self, group_id: i64, user_id: i64, duration: i64) -> Result<Json, String> {
        self.action("set_group_ban", json!({ "group_id": group_id, "user_id": user_id, "duration": duration }))
    }
    pub fn set_group_whole_ban(&self, group_id: i64, enable: bool) -> Result<Json, String> {
        self.action("set_group_whole_ban", json!({ "group_id": group_id, "enable": enable }))
    }
    pub fn set_group_kick(&self, group_id: i64, user_id: i64, reject_add_request: bool) -> Result<Json, String> {
        self.action("set_group_kick", json!({ "group_id": group_id, "user_id": user_id, "reject_add_request": reject_add_request }))
    }
    pub fn set_group_admin(&self, group_id: i64, user_id: i64, enable: bool) -> Result<Json, String> {
        self.action("set_group_admin", json!({ "group_id": group_id, "user_id": user_id, "enable": enable }))
    }
    pub fn set_group_card(&self, group_id: i64, user_id: i64, card: &str) -> Result<Json, String> {
        self.action("set_group_card", json!({ "group_id": group_id, "user_id": user_id, "card": card }))
    }
    pub fn set_group_name(&self, group_id: i64, name: &str) -> Result<Json, String> {
        self.action("set_group_name", json!({ "group_id": group_id, "group_name": name }))
    }
    pub fn set_group_special_title(&self, group_id: i64, user_id: i64, title: &str) -> Result<Json, String> {
        self.action("set_group_special_title", json!({ "group_id": group_id, "user_id": user_id, "special_title": title }))
    }
    pub fn send_like(&self, user_id: i64, times: i64) -> Result<Json, String> {
        self.action("send_like", json!({ "user_id": user_id, "times": times }))
    }
    pub fn send_poke(&self, group_id: i64, user_id: i64) -> Result<Json, String> {
        self.action("send_poke", json!({ "group_id": group_id, "user_id": user_id }))
    }
    pub fn send_forward_msg(&self, group_id: i64, messages: Json) -> Result<Json, String> {
        self.action("send_forward_msg", json!({ "group_id": group_id, "messages": messages }))
    }
}

/// 取消息段中的文本（沙箱展示用）。
fn first_text(message: &Json) -> String {
    if let Some(arr) = message.as_array() {
        for seg in arr {
            if seg.get("type").and_then(|x| x.as_str()) == Some("text") {
                if let Some(t) = seg.get("data").and_then(|d| d.get("text")).and_then(|x| x.as_str()) {
                    return t.to_string();
                }
            }
        }
    }
    String::new()
}

/// 读取 OneBot 段数据里的字符串字段（兼容数字/字符串）。
fn seg_str(data: &Json, key: &str) -> String {
    match data.get(key) {
        Some(Json::String(s)) => s.clone(),
        Some(Json::Number(n)) => n.to_string(),
        Some(other) => other.to_string().trim_matches('"').to_string(),
        None => String::new(),
    }
}

/// 把一条待发送消息段数组捕获进沙箱（逐段记录类型与内容）。
pub(crate) fn capture_segments(sb: &Arc<Sandbox>, message: &Json) {
    let Some(arr) = message.as_array() else {
        sb.add("text", first_text(message), "");
        return;
    };
    for seg in arr {
        let ty = seg.get("type").and_then(|x| x.as_str()).unwrap_or("text");
        let data = seg.get("data").cloned().unwrap_or(Json::Null);
        let content = match ty {
            "text" => seg_str(&data, "text"),
            "image" | "record" | "video" | "file" => seg_str(&data, "file"),
            "at" => format!("@{}", seg_str(&data, "qq")),
            "reply" => format!("引用:{}", seg_str(&data, "id")),
            _ => data.to_string(),
        };
        sb.add(ty, content, "");
    }
}

/// 从 OneBot 错误响应体提取可读信息（retcode / wording），失败则回退原文。
fn onebot_err_text(text: &str, code: u16) -> String {
    if let Ok(v) = serde_json::from_str::<Json>(text) {
        let retcode = v.get("retcode").and_then(|x| x.as_i64());
        let wording = v
            .get("wording")
            .or_else(|| v.get("message"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if retcode.is_some() || !wording.is_empty() {
            return format!("retcode={} {}", retcode.unwrap_or(-1), wording);
        }
    }
    let t = text.trim();
    if t.is_empty() {
        format!("(HTTP {})", code)
    } else {
        t.chars().take(200).collect()
    }
}

/// 把一段带 `±at=qq±` / `±img=url±` / `±atMsg=id±` 的混合文本解析为 OneBot11 消息段数组。
pub fn parse_mixed_text(input: &str) -> Json {
    let re = regex::Regex::new(r"±(at|img|atMsg)=([^±]+)±|([^±]+)").unwrap();
    let mut segs: Vec<Json> = Vec::new();
    for cap in re.captures_iter(input) {
        if let Some(kind) = cap.get(1) {
            let val = cap.get(2).map(|m| m.as_str()).unwrap_or("");
            match kind.as_str() {
                "at" => segs.push(json!({ "type": "at", "data": { "qq": val } })),
                "img" => segs.push(json!({ "type": "image", "data": { "file": val } })),
                "atMsg" => segs.push(json!({ "type": "reply", "data": { "id": val } })),
                _ => {}
            }
        } else if let Some(t) = cap.get(3) {
            if !t.as_str().is_empty() {
                segs.push(json!({ "type": "text", "data": { "text": t.as_str() } }));
            }
        }
    }
    Json::Array(segs)
}

/// CQ 码解码（`&amp;` → `&`）。
pub fn de_msg(msg: &str) -> String {
    msg.replace("&amp;", "&")
}

/// 替换 `[CQ:at,qq=数字]` 为 `@数字`，替换图片 CQ 码为 `[img=url]`。
pub fn normalize_raw_message(raw: &str) -> String {
    let re_at = regex::Regex::new(r"\[CQ:at,qq=([0-9]+)\]").unwrap();
    let s = re_at.replace_all(raw, "@$1").to_string();
    let re_img = regex::Regex::new(
        r"\[CQ:image,summary=(.*?),file=([0-9a-zA-Z]+)\.(jpg|png|gif|jpeg|webp),sub_type=([0-9]+),url=(https?://.+),file_size=([0-9]+)\]",
    )
    .unwrap();
    de_msg(&re_img.replace_all(&s, "[img=$5]"))
}
