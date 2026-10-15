//! NapCat 事件分发与词库触发。

use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};

use crate::config::NapCatCfg;
use crate::napcat::client::{normalize_raw_message, parse_mixed_text, NapCatBot};
use crate::napcat::funcs::napcat_funcs;
use crate::napcat::types::NapCatEvent;
use crate::runtime::*;

/// 事件分发入口（HTTP 回调 / WS 共用）。
pub fn dispatch(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    crate::runtime::status_mark_event("NapCat");
    if cfg.debug {
        log(&format!(
            "NapCat 收到事件: post_type={} message_type={} sub_type={} notice_type={}",
            ev.post_type, ev.message_type, ev.sub_type, ev.notice_type
        ));
    }
    match ev.message_type.as_str() {
        "group" => group_run(bot, cfg, ev),
        "private" => private_run(bot, cfg, ev),
        _ => {
            if ev.sub_type == "profile_like" {
                like_run(bot, cfg, ev);
            } else if ev.sub_type == "poke" {
                nudge_run(bot, cfg, ev);
            } else if ev.notice_type == "group_recall" {
                recall_run(bot, cfg, ev);
            } else if ev.notice_type == "group_upload" {
                upload_run(bot, cfg, ev);
            }
        }
    }
}

fn base_ctx(bot: &Arc<NapCatBot>, _cfg: &NapCatCfg) -> BotCtx {
    BotCtx {
        platform: Platform::NapCat,
        qq: None,
        napcat: Some(bot.clone()),
        sandbox: bot.sandbox.clone(),
        bot_key: "NapCat".to_string(),
        app_id: String::new(),
        robot: String::new(),
        source: String::new(),
        group_openid: String::new(),
        channel_id: String::new(),
        guild_id: String::new(),
        dm_target: String::new(),
        user_openid: String::new(),
        member_openid: String::new(),
        private_user_id: String::new(),
        msg_id: String::new(),
        event_id: Mutex::new(String::new()),
        interaction_code: AtomicI64::new(0),
        attachments_json: "[]".to_string(),
        as_private_message: false,
        is_admin: "null".to_string(),
    }
}

fn run_spec(
    bot: &Arc<NapCatBot>,
    cfg: &NapCatCfg,
    spec_dic: String,
    globals: Vec<(String, String)>,
    trigger: String,
    internal: bool,
    ctx: BotCtx,
    async_deliver: AsyncDeliver,
) -> Vec<String> {
    let ctx = Arc::new(ctx);
    let funcs = napcat_funcs(bot.clone());
    // `internal` 走内部触发（执行 `[内部]触发词`），
    // 引擎侧等价于 `dic_run_event(dic, "内部", trigger)`。
    let event = if internal {
        Some(("内部".to_string(), trigger.clone()))
    } else {
        None
    };
    let spec = RunSpec {
        dic_path: spec_dic,
        dic_root: cfg.dic.clone(),
        single_file: false,
        globals,
        trigger,
        event,
        funcs,
        ctx,
        timeout_ms: 10000,
        // NapCat 各消息/事件处理均设 async_call: true。
        async_call: true,
        async_deliver: Some(async_deliver),
    };
    run_dic_files(&spec)
}

fn group_run(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    let group_id = ev.group_id;
    let gid = group_id.to_string();
    if !group_allowed(&cfg.dic, &gid) {
        return;
    }
    let user_id = ev.sender.user_id;
    let uid = user_id.to_string();
    let is_admin = check_admin(&cfg.dic, &uid);
    let nick = if ev.sender.card.is_empty() { ev.sender.nickname.clone() } else { ev.sender.card.clone() };
    let content = normalize_raw_message(&ev.raw_message);
    let msg_id = ev.message_id;

    let mut globals = vec![
        ("来源".to_string(), "群聊".to_string()),
        ("群名".to_string(), ev.group_name.clone()),
        ("昵称".to_string(), nick),
        ("群号".to_string(), gid.clone()),
        ("robot".to_string(), ev.self_id.to_string()),
        ("QQ".to_string(), uid.clone()),
        ("MsgId".to_string(), msg_id.to_string()),
        ("MessageID".to_string(), msg_id.to_string()),
        ("主人".to_string(), is_admin.clone()),
    ];
    // AT 变量
    let mut atn = 0;
    for elem in &ev.message {
        if elem.etype == "at" {
            if let Some(qq) = elem.data.get("qq") {
                let qq_s = match qq {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string().trim_matches('"').to_string(),
                };
                globals.push((format!("AT{}", atn), qq_s.clone()));
                if let Ok(uid_num) = qq_s.parse::<i64>() {
                    if let Ok(v) = bot.get_group_member_info(group_id, uid_num) {
                        let card = v.pointer("/data/card").and_then(|x| x.as_str()).unwrap_or("");
                        let nickname = v.pointer("/data/nickname").and_then(|x| x.as_str()).unwrap_or("");
                        let name = if card.is_empty() { nickname } else { card };
                        globals.push((format!("ATName{}", atn), name.to_string()));
                    }
                }
                atn += 1;
            }
        }
    }

    let mut ctx = base_ctx(bot, cfg);
    ctx.source = "群聊".to_string();
    ctx.group_openid = gid.clone();
    ctx.user_openid = uid;
    ctx.msg_id = msg_id.to_string();
    ctx.is_admin = is_admin;
    let dic_path = cfg.dic_dir();
    let async_deliver: AsyncDeliver = {
        let bot = bot.clone();
        Arc::new(move |msg: &str| deliver_group(&bot, group_id, msg))
    };
    let outs = run_spec(bot, cfg, dic_path, globals, content, false, ctx, async_deliver);
    for out in outs {
        deliver_group(bot, group_id, &out);
    }
}

fn private_run(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    let user_id = ev.sender.user_id;
    let uid = user_id.to_string();
    let is_admin = check_admin(&cfg.dic, &uid);
    let nick = if ev.sender.card.is_empty() { ev.sender.nickname.clone() } else { ev.sender.card.clone() };
    let content = normalize_raw_message(&ev.raw_message);
    let globals = vec![
        ("来源".to_string(), "私聊".to_string()),
        ("群名".to_string(), ev.group_name.clone()),
        ("昵称".to_string(), nick),
        ("群号".to_string(), "0".to_string()),
        ("robot".to_string(), ev.self_id.to_string()),
        ("QQ".to_string(), uid.clone()),
        ("MsgId".to_string(), ev.message_id.to_string()),
        ("MessageID".to_string(), ev.message_id.to_string()),
        ("主人".to_string(), is_admin.clone()),
    ];
    let mut ctx = base_ctx(bot, cfg);
    ctx.source = "私聊".to_string();
    ctx.user_openid = uid;
    ctx.private_user_id = user_id.to_string();
    ctx.msg_id = ev.message_id.to_string();
    ctx.is_admin = is_admin;
    ctx.as_private_message = true;
    let async_deliver: AsyncDeliver = {
        let bot = bot.clone();
        Arc::new(move |msg: &str| deliver_private(&bot, user_id, msg))
    };
    let outs = run_spec(bot, cfg, cfg.dic_dir(), globals, format!("#私聊#{}", content), false, ctx, async_deliver);
    for out in outs {
        deliver_private(bot, user_id, &out);
    }
}

fn like_run(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    let uid = ev.operator_id.to_string();
    let is_admin = check_admin(&cfg.dic, &uid);
    let globals = vec![
        ("来源".to_string(), "点赞".to_string()),
        ("群号".to_string(), "0".to_string()),
        ("robot".to_string(), ev.self_id.to_string()),
        ("QQ".to_string(), uid.clone()),
        ("AT0".to_string(), ev.target_id.to_string()),
        ("主人".to_string(), is_admin),
    ];
    let mut ctx = base_ctx(bot, cfg);
    ctx.source = "点赞".to_string();
    ctx.user_openid = uid;
    ctx.private_user_id = ev.operator_id.to_string();
    let operator_id = ev.operator_id;
    let async_deliver: AsyncDeliver = {
        let bot = bot.clone();
        Arc::new(move |msg: &str| deliver_private(&bot, operator_id, msg))
    };
    let outs = run_spec(bot, cfg, cfg.dic_dir(), globals, format!("点赞 {}", ev.times), true, ctx, async_deliver);
    for out in outs {
        deliver_private(bot, operator_id, &out);
    }
}

fn nudge_run(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    let group_id = ev.group_id;
    let gid = group_id.to_string();
    if !group_allowed(&cfg.dic, &gid) {
        return;
    }
    let uid = ev.user_id.to_string();
    let is_admin = check_admin(&cfg.dic, &uid);
    let globals = vec![
        ("来源".to_string(), "群戳一戳".to_string()),
        ("群号".to_string(), gid.clone()),
        ("robot".to_string(), ev.self_id.to_string()),
        ("QQ".to_string(), uid.clone()),
        ("AT0".to_string(), ev.target_id.to_string()),
        ("主人".to_string(), is_admin),
    ];
    let mut ctx = base_ctx(bot, cfg);
    ctx.source = "群戳一戳".to_string();
    ctx.group_openid = gid;
    ctx.user_openid = uid;
    let async_deliver: AsyncDeliver = {
        let bot = bot.clone();
        Arc::new(move |msg: &str| deliver_group(&bot, group_id, msg))
    };
    let outs = run_spec(bot, cfg, cfg.dic_dir(), globals, "戳一戳".to_string(), true, ctx, async_deliver);
    for out in outs {
        deliver_group(bot, group_id, &out);
    }
}

fn recall_run(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    let group_id = ev.group_id;
    let gid = group_id.to_string();
    if !group_allowed(&cfg.dic, &gid) {
        return;
    }
    let uid = ev.user_id.to_string();
    let is_admin = check_admin(&cfg.dic, &uid);
    let globals = vec![
        ("来源".to_string(), "群撤回消息".to_string()),
        ("群号".to_string(), gid.clone()),
        ("robot".to_string(), ev.self_id.to_string()),
        ("QQ".to_string(), uid.clone()),
        ("MsgId".to_string(), ev.message_id.to_string()),
        ("MessageID".to_string(), ev.message_id.to_string()),
        ("撤回消息".to_string(), "获取失败".to_string()),
        ("昵称".to_string(), String::new()),
        ("群名".to_string(), String::new()),
        ("主人".to_string(), is_admin),
    ];
    let mut ctx = base_ctx(bot, cfg);
    ctx.source = "群撤回消息".to_string();
    ctx.group_openid = gid;
    ctx.user_openid = uid;
    ctx.msg_id = ev.message_id.to_string();
    let async_deliver: AsyncDeliver = {
        let bot = bot.clone();
        Arc::new(move |msg: &str| deliver_group(&bot, group_id, msg))
    };
    let outs = run_spec(bot, cfg, cfg.dic_dir(), globals, "撤回".to_string(), true, ctx, async_deliver);
    for out in outs {
        deliver_group(bot, group_id, &out);
    }
}

fn upload_run(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, ev: &NapCatEvent) {
    let group_id = ev.group_id;
    let gid = group_id.to_string();
    if !group_allowed(&cfg.dic, &gid) {
        return;
    }
    let uid = ev.user_id.to_string();
    let is_admin = check_admin(&cfg.dic, &uid);
    let file_json = ev.file.to_string();
    let globals = vec![
        ("来源".to_string(), "群上传文件".to_string()),
        ("群号".to_string(), gid.clone()),
        ("robot".to_string(), ev.self_id.to_string()),
        ("QQ".to_string(), uid.clone()),
        ("文件数据".to_string(), file_json),
        ("主人".to_string(), is_admin),
    ];
    let mut ctx = base_ctx(bot, cfg);
    ctx.source = "群上传文件".to_string();
    ctx.group_openid = gid;
    ctx.user_openid = uid;
    let async_deliver: AsyncDeliver = {
        let bot = bot.clone();
        Arc::new(move |msg: &str| deliver_group(&bot, group_id, msg))
    };
    let outs = run_spec(bot, cfg, cfg.dic_dir(), globals, "上传文件".to_string(), true, ctx, async_deliver);
    for out in outs {
        deliver_group(bot, group_id, &out);
    }
}

fn deliver_group(bot: &Arc<NapCatBot>, group_id: i64, raw: &str) {
    let text = raw.replace("\\r", "\n");
    if text.trim().is_empty() {
        return;
    }
    if let Err(e) = bot.send_group_msg(group_id, parse_mixed_text(&text)) {
        crate::runtime::log(&format!("NapCat 发送群消息失败: {}", e));
    }
}

fn deliver_private(bot: &Arc<NapCatBot>, user_id: i64, raw: &str) {
    let text = raw.replace("\\r", "\n");
    if text.trim().is_empty() {
        return;
    }
    if let Err(e) = bot.send_private_msg(user_id, parse_mixed_text(&text)) {
        crate::runtime::log(&format!("NapCat 发送私聊消息失败: {}", e));
    }
}
