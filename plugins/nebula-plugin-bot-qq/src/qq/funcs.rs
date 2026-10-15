//! QQ 回复类原生函数（消息处理时注入，承载发送/群管理/菜单面板）。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::error::EngineError;
use nebula_engine::inputs::DicInputs;
use nebula_engine::model::{InjectableFunc, NasFunc};
use nebula_engine::value::Value;
use serde_json::{json, Value as Json};

use crate::qq::client::QqBot;
use crate::qq::event::{send_markdown, send_media, send_text};
use crate::runtime::{nas, resolve_image, BotCtx};

/// 构建一组绑定到 `ctx` 的 QQ 回复函数。
pub fn qq_reply_funcs(ctx: Arc<BotCtx>) -> HashMap<String, InjectableFunc> {
    let mut m: HashMap<String, InjectableFunc> = HashMap::new();
    let c = ctx.clone();
    m.insert("发送文本".into(), InjectableFunc::new(2, false, send_text_func(c)));
    let c = ctx.clone();
    m.insert("发送MD".into(), InjectableFunc::new(1, true, send_md_func(c)));
    let c = ctx.clone();
    m.insert("发送视频".into(), InjectableFunc::new(1, false, send_media_func(c, 2)));
    let c = ctx.clone();
    m.insert("发送语音".into(), InjectableFunc::new(1, false, send_media_func(c, 3)));
    let c = ctx.clone();
    m.insert("流式发送".into(), InjectableFunc::new(5, false, stream_func(c)));
    let c = ctx.clone();
    m.insert("禁".into(), InjectableFunc::new(3, false, mute_func(c)));
    let c = ctx.clone();
    m.insert("踢".into(), InjectableFunc::new(2, false, kick_func(c, false)));
    let c = ctx.clone();
    m.insert("踢黑".into(), InjectableFunc::new(2, false, kick_func(c, true)));
    let c = ctx.clone();
    m.insert("获取群信息".into(), InjectableFunc::new(1, false, group_info_func(c)));
    let c = ctx.clone();
    m.insert("获取机器人群内状态".into(), InjectableFunc::new(1, false, bot_state_func(c)));
    let c = ctx.clone();
    m.insert("入群审批".into(), InjectableFunc::new(5, false, join_approve_func(c)));
    let c = ctx.clone();
    m.insert("撤回".into(), InjectableFunc::new(2, false, recall_func(c)));
    let c = ctx.clone();
    m.insert("撤回私聊".into(), InjectableFunc::new(2, false, recall_private_func(c)));
    let c = ctx.clone();
    m.insert("获取菜单".into(), InjectableFunc::new(0, false, get_menu_func(c)));
    let c = ctx.clone();
    m.insert("设置菜单".into(), InjectableFunc::new(1, false, set_menu_func(c)));
    let c = ctx.clone();
    m.insert("面板列表".into(), InjectableFunc::new(3, false, panel_list_func(c)));
    let c = ctx.clone();
    m.insert("创建面板".into(), InjectableFunc::new(1, false, panel_create_func(c)));
    let c = ctx.clone();
    m.insert("面板详情".into(), InjectableFunc::new(1, false, panel_get_func(c)));
    let c = ctx.clone();
    m.insert("修改面板".into(), InjectableFunc::new(2, false, panel_update_func(c)));
    let c = ctx.clone();
    m.insert("删除面板".into(), InjectableFunc::new(1, false, panel_delete_func(c)));
    let c = ctx.clone();
    m.insert("面板关联".into(), InjectableFunc::new(3, false, panel_target_func(c)));
    let c = ctx.clone();
    m.insert("IMG".into(), InjectableFunc::new(1, false, img_func(c)));
    let c = ctx.clone();
    m.insert("设置状态".into(), InjectableFunc::new(1, false, set_state_func(c)));
    m.insert("发送图片".into(), InjectableFunc::new(2, false, send_text_func(ctx)));
    m
}

fn qq_of(ctx: &BotCtx) -> Result<&Arc<QqBot>, EngineError> {
    ctx.qq.as_ref().ok_or_else(|| EngineError::new("QQBot上下文未初始化"))
}

fn strv(s: String) -> Result<Value, EngineError> {
    Ok(Value::Str(s))
}

fn ok_empty() -> Result<Value, EngineError> {
    Ok(Value::Str(String::new()))
}

/// 由参数解析图片字节。
fn image_bytes(arg: &str) -> Option<Vec<u8>> {
    let a = arg.trim();
    if a.is_empty() {
        return None;
    }
    if let Some(b) = resolve_image(a) {
        return Some(b);
    }
    if let Ok(b) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, a) {
        if !b.is_empty() {
            return Some(b);
        }
    }
    Some(a.as_bytes().to_vec())
}

// ===================== 发送 =====================

/// C2C（`C2C_MESSAGE_CREATE`）场景的回复函数 `私聊`（最多 2 个参数）。
///
/// `私聊` 的覆盖：参数1为文本、参数2为图片；
/// 命中图片时随图带文（`send_media`），否则仅发文本（正文不额外补换行）。
pub fn private_reply_func(ctx: Arc<BotCtx>) -> InjectableFunc {
    InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let text = d.string(1).replace("\\r", "\n");
        let qq = qq_of(&ctx)?;
        if d.len() >= 2 {
            let arg = d.string(2);
            if let Some(data) = image_bytes(&arg) {
                let _ = send_media(qq, &ctx, &data, &text, "", "");
                return ok_empty();
            }
        }
        if !text.is_empty() {
            let _ = send_text(qq, &ctx, &text, "", "");
        }
        ok_empty()
    }))
}

fn send_text_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let event_id = ctx.consume_event_id();
        let text = d.string(1).replace("\\r", "\n");
        let qq = qq_of(&ctx)?;
        if d.len() >= 2 {
            let arg = d.string(2);
            if let Some(data) = image_bytes(&arg) {
                let _ = crate::qq::event::send_media(qq, &ctx, &data, &text, "", &event_id);
                return ok_empty();
            }
        }
        if !text.is_empty() {
            // 纯文本分支正文前补一个换行。
            let _ = send_text(qq, &ctx, &format!("\n{}", text), "", &event_id);
        }
        ok_empty()
    })
}

fn send_media_func(ctx: Arc<BotCtx>, media_type: i64) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let data = image_bytes(&d.string(1)).unwrap_or_default();
        let event_id = ctx.consume_event_id();
        let qq = qq_of(&ctx)?;
        let res = if !ctx.private_user_id.is_empty() {
            qq.reply_private_media(&ctx.private_user_id, media_type, &data, &ctx.msg_id)
        } else {
            qq.reply_group_media(&ctx.group_openid, media_type, &data, &ctx.msg_id, &event_id)
        };
        if let Err(e) = res {
            crate::runtime::log(&format!("QQBot 发送富媒体失败: {}", e));
        }
        ok_empty()
    })
}

fn send_md_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let (plen, kb) = pop_keyboard(d);
        let event_id = ctx.consume_event_id();
        let qq = qq_of(&ctx)?;
        let res = if plen <= 1 || (plen - 1) % 2 != 0 {
            send_markdown(qq, &ctx, &d.string(1), "", json!(null), kb.clone(), "", &event_id)
        } else {
            let mut params = Vec::new();
            let mut i = 2;
            while i <= plen {
                let key = d.string(i);
                let val = md_format(&d.string(i + 1));
                params.push(json!({ "key": key, "values": val.split("\r\n").collect::<Vec<_>>() }));
                i += 2;
            }
            send_markdown(qq, &ctx, "", &d.string(1), Json::Array(params), kb.clone(), "", &event_id)
        };
        if let Err(e) = res {
            crate::runtime::log(&format!("QQBot 发送MD失败: {}", e));
        }
        ok_empty()
    })
}

fn stream_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let user = if !ctx.user_openid.is_empty() { ctx.user_openid.clone() } else { ctx.private_user_id.clone() };
        let qq = qq_of(&ctx)?;
        if user.is_empty() {
            return Err(EngineError::new("当前消息无用户OpenID，无法流式发送单聊消息"));
        }
        let content = d.string(1);
        if content.is_empty() {
            return Err(EngineError::new("流式内容为空"));
        }
        let input_state = if d.string(2).is_empty() { 10 } else { d.int(2) };
        let content_type = match d.string(5).to_lowercase().as_str() {
            "text" | "txt" | "文本" => "text",
            _ => "markdown",
        };
        let body = json!({
            "input_mode": "replace",
            "input_state": input_state,
            "index": d.int(4),
            "content_type": content_type,
            "content_raw": content,
            "msg_id": ctx.msg_id,
            "stream_msg_id": d.string(3),
        });
        match qq.send_stream(&user, body) {
            Ok(v) => strv(v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string()),
            Err(e) => Err(EngineError::new(e)),
        }
    })
}

fn md_format(val: &str) -> String {
    let mut v = val.replace('\n', "\r");
    let re = regex::Regex::new(r"\[((?:\\.|[^\]\\])+)\]\(((?:\\.|[^)\\])+)\)").unwrap();
    v = re.replace_all(&v, "[\r\n$1]($2)").to_string();
    let re_at = regex::Regex::new(r"<(.+?)(/)?>").unwrap();
    v = re_at.replace_all(&v, "<$1\r\n$2>").to_string();
    v = v.replace("```", "'''");
    if v.starts_with('#') {
        v = format!(" {}", v);
    }
    v
}

/// 解析 MD 键盘（JSON 参数或「按钮」文本模式）。返回 (使用到的参数个数, 键盘)。
fn pop_keyboard(d: &DicInputs) -> (usize, Option<Json>) {
    let l = d.len();
    if l == 0 {
        return (0, None);
    }
    if l >= 2 {
        let s2 = d.string(2);
        let t2 = s2.trim();
        if t2.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Json>(t2) {
                let kb = if v.get("content").is_none() && v.get("id").is_none() && v.get("rows").is_some() {
                    json!({ "content": v })
                } else {
                    v
                };
                return (1, Some(kb));
            }
        }
    }
    if l >= 2 && d.string(2) == "按钮" {
        if l == 2 {
            return (1, None);
        }
        if let Some(kb) = parse_text_buttons(d, 3, l) {
            return (1, Some(kb));
        }
    }
    (l, None)
}

fn parse_text_buttons(d: &DicInputs, start: usize, l: usize) -> Option<Json> {
    let mut rows: Vec<Json> = Vec::new();
    let mut cur: Vec<Json> = Vec::new();
    for i in start..=l {
        let mut s = d.string(i).trim().to_string();
        if s.is_empty() {
            continue;
        }
        let mut style = 0i64;
        if s.starts_with('[') {
            if let Some(e) = s.find(']') {
                if e > 1 {
                    if let Ok(v) = s[1..e].parse::<i64>() {
                        style = v;
                        s = s[e + 1..].trim().to_string();
                    }
                }
            }
        }
        let mut modal: Option<Json> = None;
        if s.starts_with("#[") {
            if let Some(e) = s.find(']') {
                if e > 2 {
                    let inner = s[2..e].to_string();
                    if let Some((c, f)) = inner.split_once('|') {
                        let content = s[e + 1..].trim().to_string();
                        modal = Some(json!({ "content": content, "confirm_text": f.trim(), "cancel_text": c.trim() }));
                        s = content;
                    }
                }
            }
        }
        let mut label = s.clone();
        if label.is_empty() {
            continue;
        }
        let mut new_row = false;
        if let Some(b) = label.strip_suffix("\\r") {
            label = b.to_string();
            new_row = true;
        }
        let mut btype = 2i64;
        let mut bdata = label.clone();
        if let Some((before, after)) = label.clone().split_once('|') {
            label = before.trim().to_string();
            bdata = after.trim().to_string();
            if label.starts_with('#') {
                bdata = format!("#{}", bdata);
                label = label.trim_start_matches('#').to_string();
            }
        }
        if label.chars().count() > 10 {
            label = label.chars().take(10).collect();
        }
        if modal.is_some() {
            btype = 1;
        } else if bdata.starts_with("http://") || bdata.starts_with("https://") {
            btype = 0;
        } else if bdata.starts_with('#') {
            btype = 1;
        }
        if btype == 1 && bdata.starts_with('#') {
            bdata = bdata.trim_start_matches('#').to_string();
            label = label.trim_start_matches('#').to_string();
        }
        let mut action = json!({ "type": btype, "permission": { "type": 2 }, "data": bdata });
        if let Some(md) = modal {
            action["modal"] = md;
        }
        cur.push(json!({
            "id": format!("btn_{}", i - 1),
            "render_data": { "label": label, "style": style },
            "action": action,
        }));
        if new_row {
            rows.push(json!({ "buttons": cur }));
            cur = Vec::new();
        }
    }
    if !cur.is_empty() {
        rows.push(json!({ "buttons": cur }));
    }
    if rows.is_empty() {
        None
    } else {
        Some(json!({ "content": { "rows": rows } }))
    }
}

// ===================== 群管理 =====================

fn mute_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let (group, member, seconds) = if d.len() == 3 {
            (d.string(1), d.string(2), d.string(3))
        } else {
            (ctx.group_openid.clone(), d.string(1), d.string(2))
        };
        if group.is_empty() {
            return ok_empty();
        }
        if let Err(e) = qq.set_member_mute(&group, &member, &seconds) {
            crate::runtime::log(&format!("QQBot 禁言失败: {}", e));
        }
        ok_empty()
    })
}

fn kick_func(ctx: Arc<BotCtx>, blacklist: bool) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let group = d.string(1);
        let member = d.string(2);
        if group.is_empty() || member.is_empty() {
            return ok_empty();
        }
        match qq.batch_remove_members(&group, &[member], blacklist) {
            // `踢` 返回接口响应 JSON，`踢黑`（拉黑）返回空串。
            Ok(v) => {
                if blacklist {
                    ok_empty()
                } else {
                    strv(v.to_string())
                }
            }
            Err(e) => {
                crate::runtime::log(&format!("QQBot 移除群成员失败: {}", e));
                ok_empty()
            }
        }
    })
}

fn group_info_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let mut group = d.string(1);
        if group.is_empty() {
            group = ctx.group_openid.clone();
        }
        if group.is_empty() {
            return ok_empty();
        }
        match qq.get_group_info(&group) {
            Ok(v) => strv(v.to_string()),
            Err(_) => ok_empty(),
        }
    })
}

fn bot_state_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let mut group = d.string(1);
        if group.is_empty() {
            group = ctx.group_openid.clone();
        }
        if group.is_empty() {
            return ok_empty();
        }
        match qq.get_bot_state(&group) {
            Ok(v) => strv(v.to_string()),
            Err(_) => ok_empty(),
        }
    })
}

fn join_approve_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let group = d.string(1);
        let member = d.string(2);
        let op = d.string(3);
        let join_id = d.string(4);
        let reason = d.string(5);
        if group.is_empty() {
            return ok_empty();
        }
        if let Err(e) = qq.approve_join_request(&group, &member, &op, &join_id, &reason) {
            crate::runtime::log(&format!("QQBot 入群审批失败: {}", e));
        }
        ok_empty()
    })
}

fn recall_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let (group, msg_id) = if d.len() == 2 {
            (d.string(1), d.string(2))
        } else {
            (ctx.group_openid.clone(), d.string(1))
        };
        if group.is_empty() || msg_id.is_empty() {
            return ok_empty();
        }
        if let Err(e) = qq.recall_group_message(&group, &msg_id) {
            crate::runtime::log(&format!("QQBot 撤回失败: {}", e));
        }
        ok_empty()
    })
}

fn recall_private_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let (user, msg_id) = if d.len() == 2 {
            (d.string(1), d.string(2))
        } else {
            let u = if ctx.user_openid.is_empty() { ctx.private_user_id.clone() } else { ctx.user_openid.clone() };
            (u, d.string(1))
        };
        if user.is_empty() || msg_id.is_empty() {
            return ok_empty();
        }
        if let Err(e) = qq.recall_private_message(&user, &msg_id) {
            crate::runtime::log(&format!("QQBot 撤回私聊失败: {}", e));
        }
        ok_empty()
    })
}

// ===================== 菜单 / 面板 =====================

fn get_menu_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |_d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        match qq.get_menu() {
            Ok(v) => strv(v.to_string()),
            Err(e) => strv(format!("获取失败: {}", e)),
        }
    })
}

fn set_menu_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let raw = d.string(1).trim().to_string();
        let menu = if raw.starts_with('[') {
            json!({ "items": serde_json::from_str::<Json>(&raw).unwrap_or(Json::Null) })
        } else {
            serde_json::from_str::<Json>(&raw).unwrap_or(Json::Null)
        };
        match qq.set_menu(menu) {
            Ok(v) => strv(v.to_string()),
            Err(e) => strv(format!("设置失败: {}", e)),
        }
    })
}

fn panel_list_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        match qq.get_panels(&d.string(1), &d.string(2), d.int(3)) {
            Ok(v) => strv(v.to_string()),
            Err(e) => strv(format!("获取失败: {}", e)),
        }
    })
}

fn panel_create_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let req = serde_json::from_str::<Json>(&d.string(1)).unwrap_or(Json::Null);
        match qq.create_panel(req) {
            Ok(v) => strv(v.to_string()),
            Err(e) => strv(format!("创建失败: {}", e)),
        }
    })
}

fn panel_get_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        match qq.get_panel(&d.string(1)) {
            Ok(v) => strv(v.to_string()),
            Err(e) => strv(format!("获取失败: {}", e)),
        }
    })
}

fn panel_update_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let raw = d.string(2).trim().to_string();
        let panel = if raw.starts_with('[') {
            json!({ "items": serde_json::from_str::<Json>(&raw).unwrap_or(Json::Null) })
        } else {
            serde_json::from_str::<Json>(&raw).unwrap_or(Json::Null)
        };
        match qq.update_panel(&d.string(1), json!({ "panel": panel })) {
            Ok(v) => strv(v.to_string()),
            Err(e) => strv(format!("修改失败: {}", e)),
        }
    })
}

fn panel_delete_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        match qq.delete_panel(&d.string(1)) {
            Ok(_) => strv("删除成功".to_string()),
            Err(e) => strv(format!("删除失败: {}", e)),
        }
    })
}

fn panel_target_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let qq = qq_of(&ctx)?;
        let op_in = d.string(2);
        let op = match op_in.as_str() {
            "添加" | "增加" => "add",
            "删除" | "移除" => "del",
            other => other,
        };
        let mut req = serde_json::from_str::<Json>(&d.string(3)).unwrap_or(json!({}));
        req["op"] = json!(op);
        match qq.update_panel_target(&d.string(1), req) {
            Ok(_) => strv("操作成功".to_string()),
            Err(e) => strv(format!("操作失败: {}", e)),
        }
    })
}

// ===================== 其它 =====================

fn img_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let atts: Vec<Json> = serde_json::from_str(&ctx.attachments_json).unwrap_or_default();
        if d.len() == 0 {
            return strv(serde_json::Value::Array(atts).to_string());
        }
        if atts.is_empty() {
            return strv("null".to_string());
        }
        let idx = d.int(1);
        if idx <= 0 || idx as usize > atts.len() {
            return strv("null".to_string());
        }
        strv(atts[(idx - 1) as usize].get("url").and_then(|x| x.as_str()).unwrap_or("").to_string())
    })
}

fn set_state_func(ctx: Arc<BotCtx>) -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let code = d.int(1);
        ctx.interaction_code.store(code, std::sync::atomic::Ordering::Relaxed);
        ok_empty()
    })
}
