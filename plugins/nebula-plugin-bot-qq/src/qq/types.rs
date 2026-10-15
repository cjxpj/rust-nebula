//! QQ 开放平台消息/事件数据模型。

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// WS / 回调 payload 外层。
#[derive(Debug, Clone, Deserialize)]
pub struct Payload {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub op: i64,
    #[serde(default)]
    pub d: Json,
    #[serde(default)]
    pub s: i64,
    #[serde(default, rename = "t")]
    pub t: String,
}

/// 获取 access_token 响应。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AccessTokenResponse {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub expires_in: String,
}

/// 机器人自身信息（`GET /users/@me`）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BotUser {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub avatar: String,
    #[serde(default)]
    pub union_openid: String,
}

/// 发送消息响应。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessageResponse {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub content: String,
}

/// 被提及的用户。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Mention {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
}

/// 频道消息作者。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Author {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub avatar: String,
}

/// 频道成员。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub nick: String,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// 频道消息事件。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GuildMessageEvent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub guild_id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub author: Author,
    #[serde(default)]
    pub member: Member,
    #[serde(default)]
    pub mentions: Vec<Mention>,
    #[serde(default)]
    pub seq: i64,
}

/// 群消息作者。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GroupAuthor {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub member_openid: String,
    #[serde(default)]
    pub member_role: String,
    #[serde(default)]
    pub user_openid: String,
    #[serde(default)]
    pub union_openid: String,
}

/// 群消息场景。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GroupMessageScene {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub ext: Vec<String>,
}

/// 附件。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Attachment {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub content: String,
}

/// 群消息事件（群聊 / C2C 复用）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GroupMessageEvent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub author: GroupAuthor,
    #[serde(default)]
    pub mentions: Vec<Mention>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub group_openid: String,
    #[serde(default)]
    pub message_scene: GroupMessageScene,
    #[serde(default)]
    pub message_type: i64,
}

/// 群成员加入/退出事件。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GroupMemberEvent {
    #[serde(default)]
    pub group_openid: String,
    #[serde(default)]
    pub member_openid: String,
    #[serde(default)]
    pub op_member_openid: String,
    #[serde(default)]
    pub user_openid: String,
    #[serde(default)]
    pub timestamp: i64,
}

/// 入群申请（事件体与列表记录一致）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct JoinRequestItem {
    #[serde(default)]
    pub group_openid: String,
    #[serde(default)]
    pub join_request_id: String,
    #[serde(default)]
    pub member_openid: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub apply_at: String,
    #[serde(default)]
    pub apply_source: String,
    #[serde(default)]
    pub verify_info: VerifyInfo,
}

/// 入群验证信息。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VerifyInfo {
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub verify_message: String,
    #[serde(default)]
    pub review_qa_list: Vec<ReviewQA>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReviewQA {
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub answer: String,
}

/// 交互事件（按钮/快捷菜单）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct InteractionEvent {
    #[serde(default)]
    pub id: String,
    #[serde(default, rename = "type")]
    pub itype: i64,
    #[serde(default)]
    pub scene: String,
    #[serde(default)]
    pub user_openid: String,
    #[serde(default)]
    pub group_openid: String,
    #[serde(default)]
    pub group_member_openid: String,
    #[serde(default)]
    pub data: Option<InteractionData>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct InteractionData {
    #[serde(default, rename = "type")]
    pub itype: i64,
    #[serde(default)]
    pub resolved: Option<InteractionResolved>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct InteractionResolved {
    #[serde(default)]
    pub button_data: String,
    #[serde(default)]
    pub button_id: String,
    #[serde(default)]
    pub feature_id: String,
    #[serde(default)]
    pub message_id: String,
}

/// 好友添加/删除事件。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FriendEvent {
    #[serde(default)]
    pub openid: String,
    #[serde(default)]
    pub timestamp: i64,
}

/// 校验请求（op=13）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ValidationRequest {
    #[serde(default)]
    pub plain_token: String,
    #[serde(default)]
    pub event_ts: String,
}

/// 富媒体上传响应。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GroupMessageFileResponse {
    #[serde(default)]
    pub file_uuid: String,
    #[serde(default)]
    pub file_info: String,
    #[serde(default)]
    pub ttl: i64,
    #[serde(default)]
    pub id: String,
}

/// 富媒体上传请求体。
#[derive(Debug, Clone, Serialize)]
pub struct GroupMessageFile {
    pub file_type: i64,
    pub srv_send_msg: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}
