//! NapCat 原生函数（消息处理时注入）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::error::EngineError;
use nebula_engine::inputs::DicInputs;
use nebula_engine::model::InjectableFunc;
use nebula_engine::value::Value;
use serde_json::{json, Value as Json};

use crate::napcat::client::{parse_mixed_text, NapCatBot};
use crate::runtime::nas;

struct ForwardBuilder {
    nodes: HashMap<i64, (String, String)>,
    seq: i64,
}

fn forward_builder() -> &'static Mutex<ForwardBuilder> {
    static B: OnceLock<Mutex<ForwardBuilder>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(ForwardBuilder { nodes: HashMap::new(), seq: 0 }))
}

/// 构建 NapCat 原生函数表（绑定到具体 client）。
pub fn napcat_funcs(bot: Arc<NapCatBot>) -> HashMap<String, InjectableFunc> {
    let mut m: HashMap<String, InjectableFunc> = HashMap::new();
    let b = bot.clone();
    m.insert("群列表".into(), InjectableFunc::new(0, false, nas(move |_d| jsonres(b.get_group_list()))));
    let b = bot.clone();
    m.insert("禁言".into(), InjectableFunc::new(3, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_ban(d.int(1), d.int(2), d.int(3));
        np()
    })));
    let b = bot.clone();
    m.insert("点赞".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let _ = b.send_like(d.int(1), d.int(2));
        np()
    })));
    let b = bot.clone();
    m.insert("戳一戳".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        if d.len() >= 2 {
            let _ = b.send_poke(d.int(1), d.int(2));
        } else {
            let _ = b.action("send_poke", json!({ "user_id": d.int(1) }));
        }
        np()
    })));
    let b = bot.clone();
    m.insert("撤回".into(), InjectableFunc::new(1, false, nas(move |d: &mut DicInputs| {
        let _ = b.delete_msg(d.int(1));
        np()
    })));
    let b = bot.clone();
    m.insert("全体禁言".into(), InjectableFunc::new(1, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_whole_ban(d.int(1), true);
        np()
    })));
    let b = bot.clone();
    m.insert("全体解禁".into(), InjectableFunc::new(1, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_whole_ban(d.int(1), false);
        np()
    })));
    let b = bot.clone();
    m.insert("设置群头衔".into(), InjectableFunc::new(3, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_special_title(d.int(1), d.int(2), &d.string(3));
        np()
    })));
    let b = bot.clone();
    m.insert("设置群管理".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_admin(d.int(1), d.int(2), true);
        np()
    })));
    let b = bot.clone();
    m.insert("取消群管理".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_admin(d.int(1), d.int(2), false);
        np()
    })));
    let b = bot.clone();
    m.insert("获取群信息".into(), InjectableFunc::new(1, false, nas(move |d: &mut DicInputs| jsonres(b.get_group_info(d.int(1))))));
    let b = bot.clone();
    m.insert("获取群成员信息".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| jsonres(b.get_group_member_info(d.int(1), d.int(2))))));
    let b = bot.clone();
    m.insert("获取群成员列表".into(), InjectableFunc::new(1, false, nas(move |d: &mut DicInputs| jsonres(b.get_group_member_list(d.int(1), false)))));
    let b = bot.clone();
    m.insert("踢".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_kick(d.int(1), d.int(2), false);
        np()
    })));
    let b = bot.clone();
    m.insert("设置群名".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_name(d.int(1), &d.string(2));
        np()
    })));
    let b = bot.clone();
    m.insert("设置群成员名字".into(), InjectableFunc::new(3, false, nas(move |d: &mut DicInputs| {
        let _ = b.set_group_card(d.int(1), d.int(2), &d.string(3));
        np()
    })));
    let b = bot.clone();
    m.insert("获取消息详情".into(), InjectableFunc::new(1, false, nas(move |d: &mut DicInputs| jsonres(b.get_msg(d.int(1))))));
    let b = bot.clone();
    m.insert("获取好友列表".into(), InjectableFunc::new(0, false, nas(move |_d| jsonres(b.get_friend_list()))));
    let b = bot.clone();
    m.insert("群单发".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let msg = d.string(2).replace("\\r", "\n");
        if !msg.is_empty() {
            let _ = b.send_group_msg(d.int(1), parse_mixed_text(&msg));
        }
        np()
    })));
    let b = bot.clone();
    m.insert("发送视频".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let seg = json!([{ "type": "video", "data": { "file": d.string(2) } }]);
        let _ = b.send_group_msg(d.int(1), seg);
        np()
    })));
    let b = bot.clone();
    m.insert("发送语音".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let seg = json!([{ "type": "record", "data": { "file": d.string(2) } }]);
        let _ = b.send_group_msg(d.int(1), seg);
        np()
    })));
    let b = bot.clone();
    m.insert("发送音乐卡片".into(), InjectableFunc::new(5, false, nas(move |d: &mut DicInputs| {
        let seg = json!([{ "type": "music", "data": {
            "type": "custom", "title": d.string(2), "url": d.string(3), "image": d.string(4), "audio": d.string(5)
        }}]);
        let _ = b.send_group_msg(d.int(1), seg);
        np()
    })));
    let b = bot.clone();
    m.insert("私聊".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let msg = d.string(2).replace("\\r", "\n");
        if !msg.is_empty() {
            let _ = b.send_private_msg(d.int(1), parse_mixed_text(&msg));
        }
        np()
    })));
    m.insert("构造聊天记录".into(), InjectableFunc::new(2, false, nas(move |d: &mut DicInputs| {
        let name = d.string(1);
        let content = d.string(2);
        let mut fb = forward_builder().lock().unwrap();
        fb.seq += 1;
        let id = fb.seq;
        fb.nodes.insert(id, (name, content));
        Ok(Value::Str(id.to_string()))
    })));
    m.insert("发送聊天记录".into(), InjectableFunc::new(3, true, nas(move |d: &mut DicInputs| {
        let group = d.int(1);
        let timestamp = d.int(2);
        let mut msgs: Vec<Json> = Vec::new();
        {
            let mut fb = forward_builder().lock().unwrap();
            for i in 3..=d.len() {
                let id = d.int(i);
                if let Some((name, content)) = fb.nodes.remove(&id) {
                    msgs.push(json!({ "type": "node", "data": { "name": name, "content": content, "time": timestamp } }));
                }
            }
            fb.nodes.clear();
        }
        if msgs.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        match bot.send_forward_msg(group, Json::Array(msgs)) {
            Ok(v) => {
                let resid = v.pointer("/data/m_resid").and_then(|x| x.as_str()).unwrap_or("");
                let fname = v.pointer("/data/m_fileName").and_then(|x| x.as_str()).unwrap_or("");
                if !resid.is_empty() && !fname.is_empty() {
                    Ok(Value::Str(format!("{}|{}", resid, fname)))
                } else {
                    Ok(Value::Str(v.to_string()))
                }
            }
            Err(_) => Ok(Value::Str(String::new())),
        }
    })));
    m
}

fn np() -> Result<Value, EngineError> {
    Ok(Value::Str(String::new()))
}

fn jsonres(r: Result<Json, String>) -> Result<Value, EngineError> {
    match r {
        Ok(v) => Ok(Value::Str(v.to_string())),
        Err(e) => Err(EngineError::new(e)),
    }
}

/// 构建 `#引入=NapCat` 主动函数表：绑定到「当前运行中的 NapCat 客户端」，
/// 未运行时按配置构造一个（发送请求会因地址为空而报错并打日志，不 panic）。
pub fn napcat_active_funcs() -> HashMap<String, InjectableFunc> {
    let bot = crate::napcat::rt().bot().unwrap_or_else(|| {
        let cfg = crate::config::load_napcat();
        NapCatBot::new(cfg.api, cfg.secret, cfg.debug, None)
    });
    napcat_funcs(bot)
}
