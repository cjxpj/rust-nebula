//! Secluded 插件向词库暴露的函数集合。
//!
//! 每个函数都是「构造 `SendOicqMsg` 包并发送」的封装：一问一答的走 `send_and_wait`
//! （等待 `Response`，超时 10 秒），单向的走 `send_raw_no_wait`。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use serde_json::{Map, Value as JValue};

use nebula_engine::error::EngineError;
use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::Value;

use crate::message::FnCtx;

fn now_nanos() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_default()
}

/// 构造一个「带 Account + 目标」的 `SendOicqMsg` 包并同步等待响应，返回 data 原始 JSON。
fn request(packet: &JValue, seq: i64) -> nebula_engine::Result<Value> {
    match crate::ws::send_and_wait(packet, seq) {
        Ok(rsp) => Ok(Value::Str(rsp.data_string())),
        Err(e) => Err(EngineError::new(e)),
    }
}

/// 构建 Secluded 词库函数表（含 `IMG`）。
pub fn build(ctx: Arc<FnCtx>) -> HashMap<String, NasFunc> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    macro_rules! f {
        ($name:literal, |$d:ident, $c:ident| $body:block) => {
            m.insert(
                $name.to_string(),
                Arc::new({
                    let $c = ctx.clone();
                    move |$d: &mut DicInputs| -> nebula_engine::Result<Value> { $body }
                }),
            );
        };
    }

    // 群单发 <群号> <文本>
    f!("群单发", |d, c| {
        let rmsg = d.inputs.string(2).replace("\\r", "\n");
        if !rmsg.is_empty() {
            let group_id = d.inputs.string(1);
            let account = c.acct();
            if let Err(e) =
                crate::message::send_text_with_account("group", &group_id, &rmsg, &account)
            {
                crate::ws::info(&format!("群单发失败: {}", e));
            }
        }
        Ok(Value::Str(String::new()))
    });

    // 私聊 <QQ号> <文本>
    f!("私聊", |d, c| {
        let rmsg = d.inputs.string(2).replace("\\r", "\n");
        if !rmsg.is_empty() {
            let user_id = d.inputs.string(1);
            let account = c.acct();
            if let Err(e) =
                crate::message::send_text_with_account("friend", &user_id, &rmsg, &account)
            {
                crate::ws::info(&format!("私聊失败: {}", e));
            }
        }
        Ok(Value::Str(String::new()))
    });

    // SEC打印 <级别> <内容>
    f!("SEC打印", |d, c| {
        let _ = &c;
        match crate::message::log(&d.inputs.string(1), &d.inputs.string(2)) {
            Ok(()) => Ok(Value::Str(String::new())),
            Err(e) => Err(EngineError::new(e)),
        }
    });

    // 发送语音 <群号> <语音直链> <外显时长秒>
    f!("发送语音", |d, c| {
        let group_id = d.inputs.string(1);
        let ptt_url = d.inputs.string(2);
        let duration = d.inputs.string(3);
        if group_id.is_empty() || ptt_url.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let account = c.acct();
        if account.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [
                { "Account": account, "Group": "Group", "GroupId": group_id },
                {
                    "Ptt": ptt_url,
                    "Time": duration,
                    "SilkEncode": "SilkEncode",
                    "ProgressPush": now_nanos(),
                },
            ],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 发送视频 <群号> <视频直链> <外显时长秒> <封面直链>
    f!("发送视频", |d, c| {
        let group_id = d.inputs.string(1);
        let video_url = d.inputs.string(2);
        let duration = d.inputs.string(3);
        let cover_url = d.inputs.string(4);
        if group_id.is_empty() || video_url.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let account = c.acct();
        if account.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut content = Map::new();
        content.insert("Video".into(), JValue::String(video_url));
        content.insert("Time".into(), JValue::String(duration));
        content.insert("Name".into(), JValue::String("video".into()));
        content.insert("ProgressPush".into(), JValue::String(now_nanos()));
        if !cover_url.is_empty() {
            content.insert("Img".into(), JValue::String(cover_url));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [
                { "Account": account, "Group": "Group", "GroupId": group_id },
                JValue::Object(content),
            ],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 获取群列表
    f!("获取群列表", |d, c| {
        let _ = &d;
        let account = c.acct();
        if account.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupListGet": "GroupListGet", "GroupId": "0" }],
        });
        crate::ws::dbg(&format!("获取群列表: account={}", account));
        request(&packet, seq)
    });

    // 启动获取群列表
    f!("启动获取群列表", |d, c| {
        let _ = (&d, &c);
        Ok(Value::Str(crate::ws::startup_group_list()))
    });

    // SEC发包 <JSON数据> <指定账号>
    f!("SEC发包", |d, c| {
        let json_str = d.inputs.string(1);
        if json_str.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut account = d.inputs.string(2);
        if account.is_empty() {
            account = c.acct();
        }
        if account.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let data: Vec<Map<String, JValue>> = match serde_json::from_str(&json_str) {
            Ok(v) => v,
            Err(_) => {
                crate::ws::info("发包 JSON 解析失败");
                return Err(EngineError::new("invalid json"));
            }
        };
        let items: Vec<JValue> = data
            .into_iter()
            .map(|mut item| {
                item.entry("Account".to_string())
                    .or_insert_with(|| JValue::String(account.clone()));
                JValue::Object(item)
            })
            .collect();
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": items,
        });
        request(&packet, seq)
    });

    // 撤回 <群号> <消息ID>
    f!("撤回", |d, c| {
        let group_id = d.inputs.string(1);
        let msg_id = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || msg_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "Group": "Group", "GroupId": group_id, "Withdraw": msg_id }],
        });
        request(&packet, seq)
    });

    // 禁 <群号> <QQ号> <禁言秒数>
    f!("禁", |d, c| {
        let group_id = d.inputs.string(1);
        let uin = d.inputs.string(2);
        let mute_time = d.inputs.string(3);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || mute_time.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut data_map = Map::new();
        data_map.insert("Account".into(), JValue::String(account));
        data_map.insert("Group".into(), JValue::String("Group".into()));
        data_map.insert("GroupId".into(), JValue::String(group_id));
        data_map.insert("GroupProhibit".into(), JValue::String("GroupProhibit".into()));
        data_map.insert("Time".into(), JValue::String(mute_time));
        if !uin.is_empty() {
            data_map.insert("People".into(), JValue::String("People".into()));
            data_map.insert("Uin".into(), JValue::String(uin));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [JValue::Object(data_map)],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 踢 <群号> <QQ号>
    f!("踢", |d, c| {
        let group_id = d.inputs.string(1);
        let uin = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || uin.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "Group": "Group", "GroupId": group_id,
                "GroupMemberExit": "GroupMemberExit", "Uin": uin,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 邀请加群 <群号> <QQ号>
    f!("邀请加群", |d, c| {
        let group_id = d.inputs.string(1);
        let uin = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || uin.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "Group": "Group", "GroupId": group_id,
                "GroupMemberJoin": "GroupMemberJoin", "Uin": uin,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 修改群名 <群号> <新群名>
    f!("修改群名", |d, c| {
        let group_id = d.inputs.string(1);
        let group_name = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || group_name.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "GroupId": group_id,
                "GroupModifyName": "GroupModifyName", "GroupName": group_name,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 管理员变动 <群号> <QQ号> <操作>
    f!("管理员变动", |d, c| {
        let group_id = d.inputs.string(1);
        let uin = d.inputs.string(2);
        let action = d.inputs.string(3);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || uin.is_empty() || action.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut data_map = Map::new();
        data_map.insert("Account".into(), JValue::String(account));
        data_map.insert("Group".into(), JValue::String("Group".into()));
        data_map.insert("GroupId".into(), JValue::String(group_id));
        data_map.insert(
            "GroupModifyAdmin".into(),
            JValue::String("GroupModifyAdmin".into()),
        );
        data_map.insert("Uin".into(), JValue::String(uin));
        match action.as_str() {
            "add" | "Add" | "添加" => data_map.insert("Add".into(), JValue::String("Add".into())),
            "del" | "Del" | "删除" | "取消" => {
                data_map.insert("Del".into(), JValue::String("Del".into()))
            }
            _ => return Ok(Value::Str(String::new())),
        };
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [JValue::Object(data_map)],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 拍一拍 <群号> <QQ号>
    f!("拍一拍", |d, c| {
        let group_id = d.inputs.string(1);
        let uin = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || uin.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "Group": "Group", "GroupId": group_id,
                "GroupBeatABeat": "GroupBeatABeat", "Uin": uin,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 群打卡 <群号>
    f!("群打卡", |d, c| {
        let group_id = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupId": group_id, "GroupClockin": "GroupClockin" }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 群通知处理 <群号> <申请MsgId> <Code> <操作> [拒绝理由]
    f!("群通知处理", |d, c| {
        let group_id = d.inputs.string(1);
        let msg_id = d.inputs.string(2);
        let code = d.inputs.string(3);
        let action = d.inputs.string(4);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || msg_id.is_empty() || code.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut data_map = Map::new();
        data_map.insert("Account".into(), JValue::String(account));
        data_map.insert("GroupId".into(), JValue::String(group_id));
        data_map.insert("GroupNotify".into(), JValue::String("GroupNotify".into()));
        data_map.insert("MsgId".into(), JValue::String(msg_id));
        data_map.insert("Code".into(), JValue::String(code));
        match action.as_str() {
            "yes" | "Yes" | "同意" | "通过" => {
                data_map.insert("Yes".into(), JValue::String("Yes".into()));
            }
            "no" | "No" | "拒绝" => {
                data_map.insert("No".into(), JValue::String("No".into()));
                let reason = d.inputs.string(5);
                if !reason.is_empty() {
                    data_map.insert("Text".into(), JValue::String(reason));
                }
            }
            _ => return Ok(Value::Str(String::new())),
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [JValue::Object(data_map)],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 灰色消息 <群号> <文本>
    f!("灰色消息", |d, c| {
        let group_id = d.inputs.string(1);
        let text = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || text.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "Group": "Group", "GroupId": group_id,
                "GrayTip": "GrayTip", "Text": text,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 添加好友 <QQ号> <验证信息>
    f!("添加好友", |d, c| {
        let uin = d.inputs.string(1);
        let info = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || uin.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut data_map = Map::new();
        data_map.insert("Account".into(), JValue::String(account));
        data_map.insert("UserAddFriend".into(), JValue::String("UserAddFriend".into()));
        data_map.insert("Uin".into(), JValue::String(uin));
        if !info.is_empty() {
            data_map.insert("Info".into(), JValue::String(info));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [JValue::Object(data_map)],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 删除好友 <QQ号>
    f!("删除好友", |d, c| {
        let uin = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || uin.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "UserDelFriend": "UserDelFriend", "Uin": uin }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 设置好友备注 <QQ号> <备注名>
    f!("设置好友备注", |d, c| {
        let uin = d.inputs.string(1);
        let name = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || uin.is_empty() || name.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "FriendSetRemark": "FriendSetRemark", "Uin": uin, "Name": name,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 获取好友列表
    f!("获取好友列表", |d, c| {
        let _ = &d;
        let account = c.acct();
        if account.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "FriendListGet": "FriendListGet" }],
        });
        request(&packet, seq)
    });

    // 获取群成员列表 <群号>
    f!("获取群成员列表", |d, c| {
        let group_id = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupMemberListGet": "GroupMemberListGet", "GroupId": group_id }],
        });
        request(&packet, seq)
    });

    // 获取不活跃列表 <群号>
    f!("获取不活跃列表", |d, c| {
        let group_id = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupMemberListGetInactive": "GroupMemberListGetInactive", "GroupId": group_id }],
        });
        request(&packet, seq)
    });

    // 获取用户信息
    f!("获取用户信息", |d, c| {
        let _ = &d;
        let account = c.acct();
        if account.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "UserInfoGet": "UserInfoGet" }],
        });
        request(&packet, seq)
    });

    // 设置消息接收模式 <群号> <模式数字>
    f!("设置消息接收模式", |d, c| {
        let group_id = d.inputs.string(1);
        let mode = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || mode.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "GroupId": group_id,
                "GroupReceivingMode": "GroupReceivingMode", "Value": mode,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 群待办 <群号> <消息ID> <操作>
    f!("群待办", |d, c| {
        let group_id = d.inputs.string(1);
        let msg_id = d.inputs.string(2);
        let action = d.inputs.string(3);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || msg_id.is_empty() || action.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut data_map = Map::new();
        data_map.insert("Account".into(), JValue::String(account));
        data_map.insert("Group".into(), JValue::String("Group".into()));
        data_map.insert("GroupId".into(), JValue::String(group_id));
        data_map.insert("GroupTodos".into(), JValue::String("GroupTodos".into()));
        data_map.insert("MsgId".into(), JValue::String(msg_id));
        match action.as_str() {
            "add" | "Add" | "添加" => data_map.insert("Add".into(), JValue::String("Add".into())),
            "del" | "Del" | "删除" => data_map.insert("Del".into(), JValue::String("Del".into())),
            _ => return Ok(Value::Str(String::new())),
        };
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [JValue::Object(data_map)],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // Xml卡片 <群号> <Xml内容>
    f!("Xml卡片", |d, c| {
        let group_id = d.inputs.string(1);
        let xml = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || xml.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupId": group_id, "Xml": xml }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // Json卡片 <群号> <Json内容>
    f!("Json卡片", |d, c| {
        let group_id = d.inputs.string(1);
        let json_card = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || json_card.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupId": group_id, "Json": json_card }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 空间点赞 <QQ号> <空间消息ID>
    f!("空间点赞", |d, c| {
        let uin = d.inputs.string(1);
        let msg_id = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || uin.is_empty() || msg_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "Qzone": "Qzone", "Like": "Like", "Uin": uin, "MsgId": msg_id,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 添加群白名单 <群号>
    f!("添加群白名单", |d, c| {
        let group_id = d.inputs.string(1);
        if group_id.is_empty() || c.file_path.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let path = std::path::Path::new(&c.file_path).join("groups.txt");
        let Ok(content) = std::fs::read_to_string(&path) else {
            return Ok(Value::Str(String::new()));
        };
        let content = content.trim();
        if content == "all" {
            let _ = std::fs::write(&path, group_id.as_bytes());
            return Ok(Value::Str("添加成功".to_string()));
        }
        let groups: Vec<&str> = content.split(',').collect();
        if groups.iter().any(|g| g.trim() == group_id) {
            return Ok(Value::Str("已存在".to_string()));
        }
        let mut groups: Vec<String> = groups
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        groups.push(group_id);
        let _ = std::fs::write(&path, groups.join(",").as_bytes());
        Ok(Value::Str("添加成功".to_string()))
    });

    // 删除群白名单 <群号>
    f!("删除群白名单", |d, c| {
        let group_id = d.inputs.string(1);
        if group_id.is_empty() || c.file_path.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let path = std::path::Path::new(&c.file_path).join("groups.txt");
        let Ok(content) = std::fs::read_to_string(&path) else {
            return Ok(Value::Str(String::new()));
        };
        let content = content.trim();
        if content == "all" {
            return Ok(Value::Str("当前为全部允许".to_string()));
        }
        let new_groups: Vec<String> = content
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != &group_id)
            .collect();
        if new_groups.is_empty() {
            let _ = std::fs::write(&path, b"all");
            return Ok(Value::Str("已清空，恢复全部允许".to_string()));
        }
        let _ = std::fs::write(&path, new_groups.join(",").as_bytes());
        Ok(Value::Str("删除成功".to_string()))
    });

    // 全体禁言 <群号>
    f!("全体禁言", |d, c| {
        let group_id = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "All": "All", "Group": "Group", "GroupId": group_id,
                "GroupProhibit": "GroupProhibit", "Open": "Open",
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 全体解禁 <群号>
    f!("全体解禁", |d, c| {
        let group_id = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "All": "All", "Group": "Group", "GroupId": group_id,
                "GroupProhibit": "GroupProhibit", "Close": "Close",
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 贴表情 <群号> <消息ID> <表情数据>
    f!("贴表情", |d, c| {
        let group_id = d.inputs.string(1);
        let msg_id = d.inputs.string(2);
        let emo_reply = d.inputs.string(3);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() || msg_id.is_empty() || emo_reply.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "Group": "Group", "GroupId": group_id,
                "MsgId": msg_id, "EmoReply": emo_reply,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 创建群聊 <群名>
    f!("创建群聊", |d, c| {
        let group_name = d.inputs.string(1);
        let account = c.acct();
        if account.is_empty() || group_name.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let seq = crate::ws::next_seq();
        let packet = json!({
            "seq": seq,
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{ "Account": account, "GroupCreate": "GroupCreate", "GroupName": group_name }],
        });
        request(&packet, seq)
    });

    // 点赞 <Uin> <Uid> <Value>
    f!("点赞", |d, c| {
        let uin = d.inputs.string(1);
        let uid = d.inputs.string(2);
        let value = d.inputs.string(3);
        let account = c.acct();
        if account.is_empty() || uin.is_empty() || uid.is_empty() || value.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [{
                "Account": account, "FavoriteCard": "FavoriteCard",
                "Uin": uin, "Uid": uid, "Value": value,
            }],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // 加群 <群号> <验证信息>
    f!("加群", |d, c| {
        let group_id = d.inputs.string(1);
        let info = d.inputs.string(2);
        let account = c.acct();
        if account.is_empty() || group_id.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let mut data_map = Map::new();
        data_map.insert("Account".into(), JValue::String(account));
        data_map.insert("UserJoinGroup".into(), JValue::String("UserJoinGroup".into()));
        data_map.insert("GroupId".into(), JValue::String(group_id));
        if !info.is_empty() {
            data_map.insert("Info".into(), JValue::String(info));
        }
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": "SendOicqMsg",
            "rsp": true,
            "data": [JValue::Object(data_map)],
        });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    });

    // IMG [索引]
    f!("IMG", |d, c| {
        if d.inputs.len() == 0 {
            if c.imgs.is_empty() {
                return Ok(Value::Str("[]".to_string()));
            }
            return Ok(Value::Str(
                serde_json::to_string(&c.imgs).unwrap_or_else(|_| "[]".to_string()),
            ));
        }
        let index = d.inputs.int(1);
        if index <= 0 || index as usize > c.imgs.len() {
            return Ok(Value::Str("null".to_string()));
        }
        Ok(Value::Str(c.imgs[(index - 1) as usize].clone()))
    });

    m
}
