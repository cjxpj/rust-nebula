//! NapCat（OneBot11）事件数据模型。

use serde::Deserialize;
use serde_json::Value as Json;

/// 消息段元素。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Elem {
    #[serde(default, rename = "type")]
    pub etype: String,
    #[serde(default)]
    pub data: Json,
}

/// 发送者信息。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Sender {
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub nickname: String,
    #[serde(default)]
    pub card: String,
    #[serde(default)]
    pub role: String,
}

/// OneBot11 事件（消息 / 通知 / 请求 / 元事件复用）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NapCatEvent {
    #[serde(default)]
    pub self_id: i64,
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub time: i64,
    #[serde(default)]
    pub message_id: i64,
    #[serde(default)]
    pub message_seq: i64,
    #[serde(default)]
    pub message_type: String,
    #[serde(default)]
    pub group_id: i64,
    #[serde(default)]
    pub group_name: String,
    #[serde(default)]
    pub raw_message: String,
    #[serde(default)]
    pub sub_type: String,
    #[serde(default)]
    pub message: Vec<Elem>,
    #[serde(default)]
    pub post_type: String,
    #[serde(default)]
    pub sender: Sender,
    #[serde(default)]
    pub notice_type: String,
    #[serde(default)]
    pub target_id: i64,
    #[serde(default)]
    pub file: Json,
    #[serde(default)]
    pub operator_id: i64,
    #[serde(default)]
    pub operator_nick: String,
    #[serde(default)]
    pub times: i64,
}
