//! `#引入=QQBot` 主动发送函数（第一个参数为账号 AppID）。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::error::EngineError;
use nebula_engine::inputs::DicInputs;
use nebula_engine::model::{InjectableFunc, NasFunc};
use nebula_engine::value::Value;
use serde_json::{json, Value as Json};

use crate::config::QqCfg;
use crate::qq::client::QqBot;
use crate::qq::rt;
use crate::runtime::{nas, resolve_image};

/// 构建 QQ 主动函数表，注册到引擎的 bot 注入表（`#引入=QQBot`）。
pub fn active_funcs() -> HashMap<String, InjectableFunc> {
    let mut m: HashMap<String, InjectableFunc> = HashMap::new();
    m.insert("获取账号".into(), InjectableFunc::new(1, false, get_accounts()));
    m.insert("搜索账号".into(), InjectableFunc::new(1, false, search_accounts()));
    m.insert("群单发".into(), InjectableFunc::new(3, false, group_send_text()));
    m.insert("群单发图".into(), InjectableFunc::new(4, false, group_send_image()));
    m.insert("群单发MD".into(), InjectableFunc::new(4, false, group_send_md()));
    m.insert("群单发语音".into(), InjectableFunc::new(3, false, group_send_voice()));
    m.insert("群单发视频".into(), InjectableFunc::new(3, false, group_send_video()));
    m.insert("私聊".into(), InjectableFunc::new(3, false, private_send_text()));
    m.insert("私聊图".into(), InjectableFunc::new(4, false, private_send_image()));
    m.insert("私聊MD".into(), InjectableFunc::new(4, false, private_send_md()));
    m.insert("禁".into(), InjectableFunc::new(4, false, forbid()));
    m.insert("群信息".into(), InjectableFunc::new(2, false, group_info()));
    m.insert("入群审批".into(), InjectableFunc::new(6, false, join_approve()));
    m.insert("撤回".into(), InjectableFunc::new(3, false, recall()));
    m.insert("撤回私聊".into(), InjectableFunc::new(3, false, recall_private()));
    m
}

fn bot(d: &DicInputs) -> Option<(std::sync::Arc<QqBot>, String)> {
    let appid = d.string(1);
    if appid.is_empty() {
        return None;
    }
    rt().bot_by_appid(&appid).map(|b| (b, appid))
}

/// 由参数解析图片字节（与回复函数共用逻辑）。
fn image_bytes(arg: &str) -> Vec<u8> {
    if let Some(b) = resolve_image(arg) {
        return b;
    }
    if let Ok(b) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, arg.trim()) {
        if !b.is_empty() {
            return b;
        }
    }
    arg.as_bytes().to_vec()
}

fn strv(s: String) -> Result<Value, EngineError> {
    Ok(Value::Str(s))
}

/// 已启用账号（节名、客户端、配置），按节名排序（仅 `启用` 的账号）。
fn enabled_bots() -> Vec<(String, Arc<QqBot>, QqCfg)> {
    let mut v: Vec<(String, Arc<QqBot>, QqCfg)> = Vec::new();
    for (section, b) in rt().all_bots() {
        if let Some(c) = rt().cfg_of(&section) {
            if c.open {
                v.push((section, b, c));
            }
        }
    }
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 单个账号的 JSON（`{name:节名, appid, path:"/访问路径"}`）。
fn account_json(section: &str, b: &QqBot, c: &QqCfg) -> Json {
    json!({ "name": section, "appid": b.app_id, "path": format!("/{}", c.path) })
}

fn get_accounts() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let index = d.string(1);
        let list = enabled_bots();
        if d.len() == 0 || index.is_empty() {
            let arr: Vec<Json> = list.iter().map(|(n, b, c)| account_json(n, b, c)).collect();
            return strv(Json::Array(arr).to_string());
        }
        let idx = d.int(1);
        match list.get(idx as usize) {
            Some((n, b, c)) => strv(account_json(n, b, c).to_string()),
            None => strv("null".to_string()),
        }
    })
}

fn search_accounts() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let kw = d.string(1).to_lowercase();
        if kw.is_empty() {
            return strv("[]".to_string());
        }
        let mut out: Vec<Json> = Vec::new();
        for (section, b) in rt().all_bots() {
            let Some(c) = rt().cfg_of(&section) else { continue };
            if !c.open {
                continue;
            }
            // 匹配 节名 / 备注 / APPID（均忽略大小写）。
            if section.to_lowercase().contains(&kw)
                || c.remark.to_lowercase().contains(&kw)
                || b.app_id.to_lowercase().contains(&kw)
            {
                out.push(json!({
                    "name": section,
                    "appid": b.app_id,
                    "path": format!("/{}", c.path),
                    "remark": c.remark,
                }));
            }
        }
        strv(Json::Array(out).to_string())
    })
}

fn group_send_text() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let group = d.string(2);
        let msg = d.string(3).replace("\\r", "\n");
        if msg.is_empty() {
            return strv("内容为空".to_string());
        }
        match b.reply_group_message(&group, &msg, "", "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn group_send_image() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let data = image_bytes(&d.string(3));
        match b.reply_group_image(&d.string(2), &data, &d.string(4), "", "", "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn group_send_md() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let kb = serde_json::from_str::<Json>(&d.string(4)).ok();
        match b.reply_group_markdown(&d.string(2), &d.string(3), "", json!(null), kb, "", "", "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn group_send_voice() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let data = image_bytes(&d.string(3));
        match b.reply_group_media(&d.string(2), 3, &data, "", "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn group_send_video() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let data = image_bytes(&d.string(3));
        match b.reply_group_media(&d.string(2), 2, &data, "", "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn private_send_text() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let msg = d.string(3).replace("\\r", "\n");
        if msg.is_empty() {
            return strv("内容为空".to_string());
        }
        match b.reply_private_message(&d.string(2), &msg, "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn private_send_image() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let data = image_bytes(&d.string(3));
        match b.reply_private_image(&d.string(2), &data, &d.string(4), "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn private_send_md() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv("QQBot未启用或未配置".to_string()) };
        let kb = serde_json::from_str::<Json>(&d.string(4)).ok();
        match b.reply_private_markdown(&d.string(2), &d.string(3), "", json!(null), kb, "") {
            Ok(_) => strv("发送成功".to_string()),
            Err(e) => strv(format!("发送失败: {}", e)),
        }
    })
}

fn forbid() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv(String::new()) };
        if let Err(e) = b.set_member_mute(&d.string(2), &d.string(3), &d.string(4)) {
            crate::runtime::log(&format!("QQBot 禁言失败: {}", e));
        }
        strv(String::new())
    })
}

fn group_info() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv(String::new()) };
        match b.get_group_info(&d.string(2)) {
            Ok(v) => strv(v.to_string()),
            Err(_) => strv(String::new()),
        }
    })
}

fn join_approve() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv(String::new()) };
        if let Err(e) = b.approve_join_request(&d.string(2), &d.string(3), &d.string(4), &d.string(5), &d.string(6)) {
            crate::runtime::log(&format!("QQBot 入群审批失败: {}", e));
        }
        strv(String::new())
    })
}

fn recall() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv(String::new()) };
        if let Err(e) = b.recall_group_message(&d.string(2), &d.string(3)) {
            crate::runtime::log(&format!("QQBot 撤回失败: {}", e));
        }
        strv(String::new())
    })
}

fn recall_private() -> NasFunc {
    nas(move |d: &mut DicInputs| {
        let Some((b, _)) = bot(d) else { return strv(String::new()) };
        if let Err(e) = b.recall_private_message(&d.string(2), &d.string(3)) {
            crate::runtime::log(&format!("QQBot 撤回私聊失败: {}", e));
        }
        strv(String::new())
    })
}
