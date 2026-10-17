//! QQ 开放平台 HTTP 客户端。

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use nebula_engine::value::Value as EValue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};

use crate::qq::runtime::Sandbox;
use crate::qq::types::*;

/// 开放平台 API 基址。
pub const API_BASE: &str = "https://api.sgroup.qq.com";
/// 获取 access_token 的地址。
pub const TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
/// WebSocket 网关（探测失败时的默认值）。
pub const WS_FALLBACK: &str = "wss://api.sgroup.qq.com/websocket/";

/// QQ 机器人客户端。
pub struct QqBot {
    pub app_id: String,
    pub secret: String,
    pub debug: bool,
    pub bot_id: Mutex<String>,
    pub bot_username: Mutex<String>,
    pub bot_avatar: Mutex<String>,
    pub bot_union_openid: Mutex<String>,
    token: Mutex<Option<(String, Instant)>>,
    seq: AtomicI64,
    /// 沙箱模式：非空时发送动作被捕获，不真正发往 QQ。
    pub sandbox: Option<Arc<Sandbox>>,
}

impl QqBot {
    pub fn new(
        app_id: impl Into<String>,
        secret: impl Into<String>,
        debug: bool,
        sandbox: Option<Arc<Sandbox>>,
    ) -> Arc<QqBot> {
        Arc::new(QqBot {
            app_id: app_id.into(),
            secret: secret.into(),
            debug,
            bot_id: Mutex::new(String::new()),
            bot_username: Mutex::new(String::new()),
            bot_avatar: Mutex::new(String::new()),
            bot_union_openid: Mutex::new(String::new()),
            token: Mutex::new(None),
            seq: AtomicI64::new(0),
            sandbox,
        })
    }

    /// 下一个消息序号（`msg_seq`，供词库侧 `$QQ序列$` 原语使用）。
    pub fn next_seq(&self) -> i64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(10))
            .build()
    }

    /// 确保 token 有效（自动刷新）。
    pub fn ensure_token(&self) -> Result<String, String> {
        let mut guard = self.token.lock().unwrap();
        if let Some((t, at)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(3000) && !t.is_empty() {
                return Ok(t.clone());
            }
        }
        let body = json!({ "appId": self.app_id, "clientSecret": self.secret });
        let resp = Self::agent()
            .post(TOKEN_URL)
            .send_json(body)
            .map_err(|e| format!("获取 token 失败: {}", e))?;
        let text = resp.into_string().unwrap_or_default();
        let parsed: AccessTokenResponse =
            serde_json::from_str(&text).map_err(|e| format!("解析 token 响应失败: {}", e))?;
        if parsed.access_token.is_empty() {
            return Err(format!("token 为空: {}", text));
        }
        *guard = Some((parsed.access_token.clone(), Instant::now()));
        Ok(parsed.access_token)
    }

    /// 强制刷新 token（清空缓存后重新获取）。
    pub fn refresh_token(&self) -> Result<String, String> {
        *self.token.lock().unwrap() = None;
        self.ensure_token()
    }

    /// 通用 JSON 请求，返回解析后的 JSON。
    ///
    /// 遇到 401（token 过期）时自动刷新一次 token 重试，仍失败则返回错误。
    pub fn http(&self, method: &str, path: &str, body: Option<Json>) -> Result<Json, String> {
        match self.http_once(method, path, &body) {
            Err(e) if e.starts_with("状态码 401") => {
                let _ = self.refresh_token();
                self.http_once(method, path, &body)
            }
            other => other,
        }
    }

    fn http_once(&self, method: &str, path: &str, body: &Option<Json>) -> Result<Json, String> {
        let token = self.ensure_token()?;
        let url = format!("{}{}", API_BASE, path);
        let req = Self::agent()
            .request(method, &url)
            .set("Authorization", &format!("QQBot {}", token));
        let resp = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        match resp {
            Ok(r) => {
                let text = r.into_string().unwrap_or_default();
                crate::qq::runtime::dbg(
                    &self.app_id,
                    self.debug,
                    &format!(">>> {} {} 返回: {}", method, path, text),
                );
                if text.trim().is_empty() {
                    Ok(json!({}))
                } else {
                    serde_json::from_str(&text).or(Ok(json!({})))
                }
            }
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                crate::qq::runtime::dbg(
                    &self.app_id,
                    self.debug,
                    &format!(">>> {} {} 错误: 状态码 {} {}", method, path, code, body),
                );
                Err(format!("状态码 {}: {}", code, body))
            }
            Err(e) => {
                crate::qq::runtime::dbg(
                    &self.app_id,
                    self.debug,
                    &format!(">>> {} {} 请求失败: {}", method, path, e),
                );
                Err(format!("请求失败: {}", e))
            }
        }
    }

    pub fn get(&self, path: &str) -> Result<Json, String> {
        self.http("GET", path, None)
    }
    pub fn post(&self, path: &str, body: Json) -> Result<Json, String> {
        self.http("POST", path, Some(body))
    }
    pub fn put(&self, path: &str, body: Json) -> Result<Json, String> {
        self.http("PUT", path, Some(body))
    }
    pub fn patch(&self, path: &str, body: Json) -> Result<Json, String> {
        self.http("PATCH", path, Some(body))
    }
    pub fn delete(&self, path: &str) -> Result<Json, String> {
        self.http("DELETE", path, None)
    }

    /// 通用 JSON 请求并返回**响应体文本**（供词库侧 `$QQ请求$` 原语使用）。
    ///
    /// `body` 为 JSON 文本（空串表示无请求体）；具体接口语义（报文拼装、响应解析）在插件库
    /// `bot-qq` 库内子库 `QQ官方/main.n` 里用词库实现。
    pub fn request_raw(&self, method: &str, path: &str, body: &str) -> Result<String, String> {
        let json: Option<Json> = if body.trim().is_empty() {
            None
        } else {
            Some(serde_json::from_str(body).map_err(|e| format!("请求体不是合法 JSON: {}", e))?)
        };
        Ok(self.http(method, path, json)?.to_string())
    }

    /// 频道/频道私信图文（multipart 上传）并返回**响应体文本**（供 `$QQ表单图片$` 原语使用）。
    pub fn post_image_form_raw(
        &self,
        path: &str,
        data: &[u8],
        content: &str,
        msg_id: &str,
    ) -> Result<String, String> {
        Ok(self
            .post_image_form(path, data, content, msg_id)?
            .to_string())
    }

    /// 获取机器人自身信息（`GET /users/@me`）。
    pub fn fetch_bot_user(&self) -> Result<BotUser, String> {
        let v = self.get("/users/@me")?;
        let u: BotUser = serde_json::from_value(v).map_err(|e| e.to_string())?;
        if !u.id.is_empty() {
            *self.bot_id.lock().unwrap() = u.id.clone();
            *self.bot_username.lock().unwrap() = u.username.clone();
            *self.bot_avatar.lock().unwrap() = u.avatar.clone();
            *self.bot_union_openid.lock().unwrap() = u.union_openid.clone();
        }
        Ok(u)
    }

    fn sandbox_capture(&self, kind: &str, content: &str, msg_id: &str) -> bool {
        if let Some(sb) = &self.sandbox {
            sb.add(kind, content, msg_id);
            return true;
        }
        false
    }

    /// 沙箱拦截图片发送：记录图片（data URL），并单独记录附带文字（
    /// msg_type=7 的正文会被捕获为一条 text 消息）。
    fn sandbox_capture_image(&self, data: &[u8], content: &str, msg_id: &str) -> bool {
        if let Some(sb) = &self.sandbox {
            sb.add("image", &data_url(data), msg_id);
            let caption = content.trim_start_matches(['\n', '\r']);
            if !caption.is_empty() {
                sb.add("text", caption, msg_id);
            }
            return true;
        }
        false
    }

    // ===================== 群聊 =====================

    /// 发送群聊文本。
    pub fn reply_group_message(
        &self,
        group: &str,
        content: &str,
        msg_id: &str,
        event_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture("text", content.trim_start_matches(['\n', '\r']), msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        if group.is_empty() || content.is_empty() {
            return Err("群号或内容为空".into());
        }
        let mut body = json!({ "content": content, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        if !event_id.is_empty() {
            body["event_id"] = json!(event_id);
        }
        self.post(&format!("/v2/groups/{}/messages", group), body)
    }

    /// 发送群聊图文（图片字节 + 文本）。
    pub fn reply_group_image(
        &self,
        group: &str,
        data: &[u8],
        content: &str,
        msg_id: &str,
        ref_id: &str,
        event_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture_image(data, content, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        let media = self.upload_file(group, 1, data, false)?;
        let mut body = json!({ "msg_type": 7, "media": media, "content": content, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        if !event_id.is_empty() {
            body["event_id"] = json!(event_id);
        }
        if !ref_id.is_empty() {
            body["message_reference"] = json!({ "message_id": ref_id });
        }
        self.post(&format!("/v2/groups/{}/messages", group), body)
    }

    /// 沙箱拦截视频/语音发送：视频记录为
    /// `data:video/mp4;base64,<b64>`，语音记录为空内容。
    fn sandbox_capture_media(&self, media_type: i64, data: &[u8], msg_id: &str) -> bool {
        if let Some(sb) = &self.sandbox {
            if media_type == 2 {
                let content = format!(
                    "data:video/mp4;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(data)
                );
                sb.add("video", content, msg_id);
            } else {
                sb.add("voice", "", msg_id);
            }
            return true;
        }
        false
    }

    /// 发送群聊视频/语音（type: 2 视频 / 3 语音）。
    pub fn reply_group_media(
        &self,
        group: &str,
        media_type: i64,
        data: &[u8],
        msg_id: &str,
        event_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture_media(media_type, data, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        let media = self.upload_file(group, media_type, data, false)?;
        let mut body = json!({ "msg_type": 7, "media": media, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        if !event_id.is_empty() {
            body["event_id"] = json!(event_id);
        }
        self.post(&format!("/v2/groups/{}/messages", group), body)
    }

    /// 发送群聊 Markdown（简单文本或模板）。
    pub fn reply_group_markdown(
        &self,
        group: &str,
        text: &str,
        template_id: &str,
        params: Json,
        keyboard: Option<Json>,
        msg_id: &str,
        ref_id: &str,
        event_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture("markdown", text, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        let md = if template_id.is_empty() {
            json!({ "content": text })
        } else {
            json!({ "custom_template_id": template_id, "params": params })
        };
        let mut body = json!({ "msg_type": 2, "markdown": md, "msg_seq": self.next_seq() });
        if let Some(kb) = keyboard {
            body["keyboard"] = kb;
        }
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        if !event_id.is_empty() {
            body["event_id"] = json!(event_id);
        }
        if !ref_id.is_empty() {
            body["message_reference"] = json!({ "message_id": ref_id });
        }
        self.post(&format!("/v2/groups/{}/messages", group), body)
    }

    // ===================== 单聊 / C2C =====================

    pub fn reply_private_message(
        &self,
        user: &str,
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture("text", content.trim_start_matches(['\n', '\r']), msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        if user.is_empty() || content.is_empty() {
            return Err("用户或内容为空".into());
        }
        let mut body = json!({ "content": content, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        self.post(&format!("/v2/users/{}/messages", user), body)
    }

    pub fn reply_private_image(
        &self,
        user: &str,
        data: &[u8],
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture_image(data, content, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        let media = self.upload_file(user, 1, data, true)?;
        let mut body = json!({ "msg_type": 7, "media": media, "content": content, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        self.post(&format!("/v2/users/{}/messages", user), body)
    }

    pub fn reply_private_media(
        &self,
        user: &str,
        media_type: i64,
        data: &[u8],
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture_media(media_type, data, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        let media = self.upload_file(user, media_type, data, true)?;
        let mut body = json!({ "msg_type": 7, "media": media, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        self.post(&format!("/v2/users/{}/messages", user), body)
    }

    pub fn reply_private_markdown(
        &self,
        user: &str,
        text: &str,
        template_id: &str,
        params: Json,
        keyboard: Option<Json>,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture("markdown", text, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        let md = if template_id.is_empty() {
            json!({ "content": text })
        } else {
            json!({ "custom_template_id": template_id, "params": params })
        };
        let mut body = json!({ "msg_type": 2, "markdown": md, "msg_seq": self.next_seq() });
        if let Some(kb) = keyboard {
            body["keyboard"] = kb;
        }
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        self.post(&format!("/v2/users/{}/messages", user), body)
    }

    /// 流式发送单聊消息。
    pub fn send_stream(&self, user: &str, req: Json) -> Result<Json, String> {
        self.post(&format!("/v2/users/{}/stream_messages", user), req)
    }

    // ===================== 富媒体上传 =====================

    /// 上传富媒体（图片 1 / 视频 2 / 语音 3）。`private` 决定走用户还是群上传接口。
    fn upload_file(
        &self,
        target: &str,
        file_type: i64,
        data: &[u8],
        private: bool,
    ) -> Result<Json, String> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        let body = json!({ "file_type": file_type, "srv_send_msg": false, "file_data": b64 });
        let path = if private {
            format!("/v2/users/{}/files", target)
        } else {
            format!("/v2/groups/{}/files", target)
        };
        self.post(&path, body)
    }

    // ===================== 频道 =====================

    pub fn reply_channel_message(
        &self,
        channel: &str,
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture("text", content.trim_start_matches(['\n', '\r']), msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        self.channel_text(&format!("/channels/{}/messages", channel), content, msg_id)
    }

    /// 频道私信文本（`POST /dms/{guild_id}/messages`）。
    pub fn reply_dm_message(
        &self,
        dm_id: &str,
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture("text", content.trim_start_matches(['\n', '\r']), msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        self.channel_text(&format!("/dms/{}/messages", dm_id), content, msg_id)
    }

    /// 频道/频道私信文本共用的 JSON 发送体（含 msg_seq）。
    fn channel_text(&self, path: &str, content: &str, msg_id: &str) -> Result<Json, String> {
        let mut body = json!({ "content": content, "msg_seq": self.next_seq() });
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        self.post(path, body)
    }

    /// 频道图文：以 multipart 上传图片并以 JSON 表单字段携带参数。
    pub fn reply_channel_image(
        &self,
        channel: &str,
        data: &[u8],
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture_image(data, content, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        self.post_image_form(
            &format!("/channels/{}/messages", channel),
            data,
            content,
            msg_id,
        )
    }

    /// 频道私信图文（`POST /dms/{guild_id}/messages`）。
    pub fn reply_dm_image(
        &self,
        dm_id: &str,
        data: &[u8],
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        if self.sandbox_capture_image(data, content, msg_id) {
            return Ok(json!({"id": "sandbox"}));
        }
        self.post_image_form(&format!("/dms/{}/messages", dm_id), data, content, msg_id)
    }

    /// multipart 上传图片 + JSON 表单字段（频道/频道私信共用）。
    fn post_image_form(
        &self,
        path: &str,
        data: &[u8],
        content: &str,
        msg_id: &str,
    ) -> Result<Json, String> {
        let token = self.ensure_token()?;
        let boundary = format!("----NebulaBoundary{}", uuid::Uuid::new_v4().simple());
        let mut body: Vec<u8> = Vec::new();
        // 文件字段
        body.extend_from_slice(format!("--{}\r\nContent-Disposition: form-data; name=\"file_image\"; filename=\"NebulaImage\"\r\nContent-Type: application/octet-stream\r\n\r\n", boundary).as_bytes());
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
        // 普通字段
        let mut fields = vec![("content".to_string(), content.to_string())];
        if !msg_id.is_empty() {
            fields.push(("msg_id".to_string(), msg_id.to_string()));
        }
        for (k, v) in fields {
            body.extend_from_slice(
                format!(
                    "--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n",
                    boundary, k, v
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{}--\r\n", boundary).as_bytes());

        let url = format!("{}{}", API_BASE, path);
        let resp = Self::agent()
            .post(&url)
            .set("Authorization", &format!("QQBot {}", token))
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .send_bytes(&body);
        match resp {
            Ok(r) => serde_json::from_str(&r.into_string().unwrap_or_default()).or(Ok(json!({}))),
            Err(ureq::Error::Status(c, r)) => Err(format!(
                "状态码 {}: {}",
                c,
                r.into_string().unwrap_or_default()
            )),
            Err(e) => Err(format!("请求失败: {}", e)),
        }
    }

    // ===================== 群管理 =====================

    pub fn get_group_info(&self, group: &str) -> Result<Json, String> {
        self.get(&format!("/v2/groups/{}/info", group))
    }

    pub fn get_bot_state(&self, group: &str) -> Result<Json, String> {
        self.get(&format!("/v2/groups/{}/bot_state", group))
    }

    pub fn set_member_mute(
        &self,
        group: &str,
        member: &str,
        seconds: &str,
    ) -> Result<Json, String> {
        let op = if seconds == "0" { "del" } else { "add" };
        let expire_at = if op == "del" {
            String::new()
        } else {
            let sec: i64 = seconds
                .parse()
                .map_err(|_| "禁言秒数格式错误".to_string())?;
            (chrono::Local::now() + chrono::Duration::seconds(sec)).to_rfc3339()
        };
        let body = json!({ "members": [{ "op": op, "member_openid": member, "mute_expire_at": expire_at }] });
        self.put(&format!("/v2/groups/{}/restrict_chat_setting", group), body)
    }

    pub fn batch_remove_members(
        &self,
        group: &str,
        members: &[String],
        blacklist: bool,
    ) -> Result<Json, String> {
        let body = json!({ "member_openids": members, "add_to_member_blacklist": blacklist });
        self.post(&format!("/v2/groups/{}/batch_remove_members", group), body)
    }

    pub fn approve_join_request(
        &self,
        group: &str,
        member: &str,
        op: &str,
        join_id: &str,
        reason: &str,
    ) -> Result<Json, String> {
        let (op, blacklist) = match op {
            "同意" | "通过" | "approve" => ("approve", false),
            "拉黑拒绝" | "拒绝并拉黑" => ("decline", true),
            _ => ("decline", false),
        };
        let body = json!({ "op": op, "join_request_id": join_id, "reject_reason": reason, "add_to_member_blacklist": blacklist });
        self.post(
            &format!("/v2/groups/{}/approval_join_request/{}", group, member),
            body,
        )
    }

    pub fn recall_group_message(&self, group: &str, msg_id: &str) -> Result<Json, String> {
        self.delete(&format!("/v2/groups/{}/messages/{}", group, msg_id))
    }

    pub fn recall_private_message(&self, user: &str, msg_id: &str) -> Result<Json, String> {
        self.delete(&format!("/v2/users/{}/messages/{}", user, msg_id))
    }

    /// 回应交互事件（`PUT /interactions/{id}`）。
    pub fn reply_interaction(&self, interaction_id: &str, code: i64) -> Result<Json, String> {
        self.put(
            &format!("/interactions/{}", interaction_id),
            json!({ "code": code }),
        )
    }

    pub fn get_menu(&self) -> Result<Json, String> {
        self.get("/v2/menu")
    }
    pub fn set_menu(&self, menu: Json) -> Result<Json, String> {
        self.put("/v2/menu", json!({ "menu": menu }))
    }
    pub fn get_panels(&self, scope: &str, cursor: &str, limit: i64) -> Result<Json, String> {
        let mut path = format!("/v2/panels?scope={}", scope);
        if !cursor.is_empty() {
            path.push_str(&format!("&cursor={}", cursor));
        }
        if limit > 0 {
            path.push_str(&format!("&limit={}", limit));
        }
        self.get(&path)
    }
    pub fn create_panel(&self, req: Json) -> Result<Json, String> {
        self.post("/v2/panels", req)
    }
    pub fn get_panel(&self, id: &str) -> Result<Json, String> {
        self.get(&format!("/v2/panels/{}", id))
    }
    pub fn update_panel(&self, id: &str, req: Json) -> Result<Json, String> {
        self.put(&format!("/v2/panels/{}", id), req)
    }
    pub fn delete_panel(&self, id: &str) -> Result<Json, String> {
        self.delete(&format!("/v2/panels/{}", id))
    }
    pub fn update_panel_target(&self, id: &str, req: Json) -> Result<Json, String> {
        self.put(&format!("/v2/panels/{}/target", id), req)
    }
}

/// 机器人自身信息缓存（`botinfo.json`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BotInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub avatar: String,
    #[serde(default)]
    pub union_openid: String,
}

/// 应用数据目录：统一走引擎的 [`nebula_engine::layout::app_dir`]（宿主下发 / `$设置工作目录$` 冻结，
/// 规范化绝对路径），不随工作目录漂移。
fn app_dir() -> std::path::PathBuf {
    nebula_engine::layout::app_dir_path()
}

/// `botinfo.json` 落盘路径：词库目录为绝对路径时直接使用，否则拼到应用主目录下
/// （与 opui-server `load_qq_bot_info_cache` 一致）。
fn bot_info_path(dic: &str) -> Option<std::path::PathBuf> {
    let dic = dic.trim();
    if dic.is_empty() {
        return None;
    }
    let p = std::path::Path::new(dic);
    Some(if p.is_absolute() {
        p.join("botinfo.json")
    } else {
        app_dir().join(dic).join("botinfo.json")
    })
}

/// 保存机器人自身信息到 `<词库目录>/botinfo.json`，重启 / `GET /users/@me` 失败时用于恢复。
pub fn save_bot_info(dic: &str, u: &BotUser) {
    let Some(p) = bot_info_path(dic) else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let info = BotInfo {
        id: u.id.clone(),
        username: u.username.clone(),
        avatar: u.avatar.clone(),
        union_openid: u.union_openid.clone(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&info) {
        let _ = std::fs::write(p, text);
    }
}

/// 从 `<词库目录>/botinfo.json` 读取缓存的机器人自身信息。
pub fn load_bot_info(dic: &str) -> Option<BotInfo> {
    let p = bot_info_path(dic)?;
    let text = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&text).ok()
}

/// 由图片字节生成 data URL（沙箱展示用）。
pub fn data_url(data: &[u8]) -> String {
    let mime = if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if data.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if data.starts_with(b"GIF8") {
        "image/gif"
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    };
    format!(
        "data:{};base64,{}",
        mime,
        base64::engine::general_purpose::STANDARD.encode(data)
    )
}

/// 将词库值转字符串（供函数返回值）。
pub fn value_str(s: String) -> EValue {
    EValue::Str(s)
}
