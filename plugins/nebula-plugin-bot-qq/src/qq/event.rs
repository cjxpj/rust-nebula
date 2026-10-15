//! QQ 事件分发与词库触发。
//!
//! 事件 → 构造触发词与全局变量 → 遍历词库执行 → 解析返回动作并回传平台。

use std::collections::HashMap;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use crate::config::QqCfg;
use crate::qq::client::QqBot;
use crate::qq::funcs::qq_reply_funcs;
use crate::qq::types::*;
use crate::runtime::*;

// ===================== 去重 =====================

fn dedup() -> &'static Mutex<HashMap<String, Instant>> {
    static D: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 首次返回 true，重复返回 false。
fn check_once(key: &str) -> bool {
    if key.is_empty() {
        return true;
    }
    let mut d = dedup().lock().unwrap();
    if d.len() > 2000 {
        let now = Instant::now();
        d.retain(|_, t| now.duration_since(*t) < Duration::from_secs(600));
    }
    if d.contains_key(key) {
        return false;
    }
    d.insert(key.to_string(), Instant::now());
    true
}

// ===================== 引用索引映射 =====================

/// 「消息ID → 引用索引(msg_idx)」映射。
/// 用于把词库 `±atMsg=消息ID±` 中的消息 ID 还原为引用回复所需的引用索引。
fn msg_ref_idx() -> &'static Mutex<HashMap<String, String>> {
    static M: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 记录一条消息的 ID 与其引用索引（msg_idx）。
fn store_msg_ref_idx(msg_id: &str, ref_idx: &str) {
    if msg_id.is_empty() || ref_idx.is_empty() {
        return;
    }
    let mut m = msg_ref_idx().lock().unwrap();
    if m.len() > 2000 {
        m.clear();
    }
    m.insert(msg_id.to_string(), ref_idx.to_string());
}

/// 从群消息场景的 ext 中提取 `key=value` 格式的值（如 `msg_idx=` / `ref_msg_idx=`）。
/// 无则返回空串。
fn ext_value(scene: &GroupMessageScene, key: &str) -> String {
    let prefix = format!("{}=", key);
    for ext in &scene.ext {
        if let Some(v) = ext.strip_prefix(&prefix) {
            return v.to_string();
        }
    }
    String::new()
}

/// 把 `±atMsg=消息ID±` 中的值还原为引用索引：优先按消息ID查映射，查不到原样返回。
fn resolve_at_msg_ref_id(at_msg_id: &str) -> String {
    if at_msg_id.is_empty() {
        return String::new();
    }
    if let Some(v) = msg_ref_idx().lock().unwrap().get(at_msg_id) {
        if !v.is_empty() {
            return v.clone();
        }
    }
    at_msg_id.to_string()
}

// ===================== 上下文构造 =====================

fn base_ctx(qq: &Arc<QqBot>, cfg: &QqCfg) -> BotCtx {
    let app_id = qq.app_id.clone();
    let robot = {
        let u = qq.bot_union_openid.lock().unwrap().clone();
        if u.is_empty() {
            cfg.robot.clone()
        } else {
            u
        }
    };
    BotCtx {
        platform: Platform::Qq,
        qq: Some(qq.clone()),
        napcat: None,
        sandbox: qq.sandbox.clone(),
        bot_key: cfg.section.clone(),
        app_id,
        robot,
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

fn avatar(app_id: &str, user: &str) -> String {
    format!("http://q.qlogo.cn/qqapp/{}/{}/640", app_id, user)
}

/// 解析账号的词库来源：沙箱单文件模式（`dic_file` 非空）返回该文件本身（单文件），
/// 否则返回 `词库/dic` 目录（账号目录 + `dic` 子目录）。
fn dic_source(cfg: &QqCfg) -> (String, bool) {
    if !cfg.dic_file.is_empty() {
        (cfg.dic_file.clone(), true)
    } else {
        (cfg.dic_dir(), false)
    }
}

/// 运行词库并送达输出。`prefix_newline`：艾特消息的回复在正文前补一个换行。
fn run_and_deliver(qq: &Arc<QqBot>, spec: RunSpec, use_event_id: bool, prefix_newline: bool) {
    let outs = run_dic_files(&spec);
    for out in outs {
        deliver(qq, &spec.ctx, &out, use_event_id, prefix_newline);
    }
}

// ===================== 事件分发 =====================

/// WS 事件分发入口。
pub fn dispatch_ws(qq: &Arc<QqBot>, cfg: &QqCfg, t: &str, d: &Json, id: &str) {
    crate::runtime::status_mark_event(&cfg.section);
    crate::runtime::dbg(&cfg.section, cfg.debug, &format!("收到事件: {}", t));
    emit_recv(cfg, t, d, id);
    match t {
        "MESSAGE_CREATE" | "AT_MESSAGE_CREATE" => channel_run(qq, cfg, d, false),
        "DIRECT_MESSAGE_CREATE" => channel_run(qq, cfg, d, true),
        "GROUP_AT_MESSAGE_CREATE" => group_run(qq, cfg, d, true),
        "GROUP_MESSAGE_CREATE" => group_run(qq, cfg, d, false),
        "C2C_MESSAGE_CREATE" => group_private_run(qq, cfg, d),
        "GROUP_MEMBER_ADD" | "GROUP_MEMBER_REMOVE" | "GROUP_ADD_ROBOT" | "GROUP_DEL_ROBOT"
        | "GROUP_JOIN_REQUEST" | "INTERACTION_CREATE" => group_event_run(qq, cfg, d, t, id),
        "FRIEND_ADD" | "FRIEND_DEL" => friend_event_run(qq, cfg, d, t, id),
        _ => group_run(qq, cfg, d, false),
    }
}

/// 派发 `recv` 事件给宿主桥接（消息日志用）。字段尽力从原始事件包提取。
fn emit_recv(cfg: &QqCfg, t: &str, d: &Json, id: &str) {
    let content = d.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let msg_id = d
        .get("id")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| id.to_string());
    let group = d
        .get("group_openid")
        .and_then(|x| x.as_str())
        .or_else(|| d.get("group_id").and_then(|x| x.as_str()))
        .unwrap_or("")
        .to_string();
    let user = d
        .pointer("/author/member_openid")
        .and_then(|x| x.as_str())
        .or_else(|| d.pointer("/author/user_openid").and_then(|x| x.as_str()))
        .or_else(|| d.pointer("/author/id").and_then(|x| x.as_str()))
        .unwrap_or("")
        .to_string();
    let (scene, target) = recv_scene(t, d, &group, &user);
    crate::runtime::emit_event(json!({
        "kind": "recv",
        "section": cfg.section,
        "msgKind": t,
        "content": content,
        "msgId": msg_id,
        "group": group,
        "user": user,
        "scene": scene,
        "target": target,
    }));
}

/// 入站事件的「会话场景 / 目标」：group 群聊 / c2c 私聊 / channel 频道 / dm 频道私信。
fn recv_scene(t: &str, d: &Json, group: &str, user: &str) -> (String, String) {
    match t {
        "MESSAGE_CREATE" | "AT_MESSAGE_CREATE" => (
            "channel".to_string(),
            d.get("channel_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        ),
        "DIRECT_MESSAGE_CREATE" => (
            "dm".to_string(),
            d.get("guild_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        ),
        "C2C_MESSAGE_CREATE" => ("c2c".to_string(), user.to_string()),
        _ => ("group".to_string(), group.to_string()),
    }
}

/// 上下文对应的「会话场景 / 目标」（出站发送事件用）。
fn scene_target(ctx: &BotCtx) -> (String, String) {
    if !ctx.dm_target.is_empty() {
        ("dm".to_string(), ctx.dm_target.clone())
    } else if !ctx.channel_id.is_empty() {
        ("channel".to_string(), ctx.channel_id.clone())
    } else if !ctx.private_user_id.is_empty() {
        ("c2c".to_string(), ctx.private_user_id.clone())
    } else if !ctx.group_openid.is_empty() {
        ("group".to_string(), ctx.group_openid.clone())
    } else {
        ("c2c".to_string(), ctx.user_openid.clone())
    }
}

/// 派发 `send`（乐观）与 `sendResult`（含平台返回的消息 ID）事件给宿主桥接。
fn emit_send(ctx: &BotCtx, msg_kind: &str, content: &str, result: &Result<Json, String>) {
    let (scene, target) = scene_target(ctx);
    crate::runtime::emit_event(json!({
        "kind": "send",
        "section": ctx.bot_key,
        "msgKind": msg_kind,
        "content": content,
        "scene": scene,
        "target": target,
    }));
    if let Ok(v) = result {
        if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
            if !id.is_empty() {
                crate::runtime::emit_event(json!({
                    "kind": "sendResult",
                    "section": ctx.bot_key,
                    "msgId": id,
                }));
            }
        }
    }
}

/// 频道消息（含频道私聊）。
fn channel_run(qq: &Arc<QqBot>, cfg: &QqCfg, d: &Json, direct: bool) {
    let Ok(m) = serde_json::from_value::<GuildMessageEvent>(d.clone()) else {
        return;
    };
    if !check_once(&format!("{}", m.seq)) {
        return;
    }
    // 频道与频道私信都去除开头一个 @提及。
    let msg = remove_leading_mention_once(&m.content);
    let mut ctx = base_ctx(qq, cfg);
    ctx.source = "频道".to_string();
    ctx.channel_id = m.channel_id.clone();
    ctx.guild_id = m.guild_id.clone();
    ctx.user_openid = m.author.id.clone();
    ctx.msg_id = m.id.clone();
    // 频道私信（DIRECT_MESSAGE_CREATE）经 `/dms/{guild_id}/messages` 回复。
    if direct {
        ctx.dm_target = m.guild_id.clone();
    }
    let admin = {
        let r = m.member.roles.iter().any(|x| x == "4" || x == "2");
        if m.member.roles.iter().any(|x| x == "4") {
            "1"
        } else if r {
            "2"
        } else {
            "0"
        }
    };
    let globals = vec![
        ("来源".to_string(), "频道".to_string()),
        ("群号".to_string(), m.guild_id.clone()),
        ("子群号".to_string(), m.channel_id.clone()),
        ("昵称".to_string(), m.author.username.clone()),
        ("QQ".to_string(), m.author.id.clone()),
        ("管理".to_string(), admin.to_string()),
        ("头像".to_string(), m.author.avatar.clone()),
        ("MsgId".to_string(), m.id.clone()),
        ("MessageID".to_string(), m.id.clone()),
    ];
    let ctx = Arc::new(ctx);
    let (dic_path, single) = dic_source(cfg);
    // 「调用」延迟回调复用本次送达方式。
    let async_deliver: AsyncDeliver = {
        let qq = qq.clone();
        let ctx = ctx.clone();
        Arc::new(move |msg: &str| deliver(&qq, &ctx, msg, false, false))
    };
    let spec = RunSpec {
        dic_path,
        dic_root: cfg.dic.clone(),
        single_file: single,
        globals,
        trigger: msg,
        event: None,
        funcs: qq_reply_funcs(ctx.clone()),
        ctx,
        timeout_ms: 10000,
        async_call: true,
        async_deliver: Some(async_deliver),
    };
    run_and_deliver(qq, spec, false, false);
}

/// 群聊消息。`is_at` 为 true 时为群-艾特消息，否则为
/// 群-全部消息。两条路径的触发词清洗与送达方式不同。
fn group_run(qq: &Arc<QqBot>, cfg: &QqCfg, d: &Json, is_at: bool) {
    let Ok(m) = serde_json::from_value::<GroupMessageEvent>(d.clone()) else {
        return;
    };
    let (dic_path, single) = dic_source(cfg);
    if list_sources(&dic_path, single, &cfg.dic).is_empty() {
        return;
    }
    // 记录「消息ID → 引用索引」，供 ±atMsg= 引用回复还原。
    store_msg_ref_idx(&m.id, &ext_value(&m.message_scene, "msg_idx"));
    let user_id = first_non_empty(&[&m.author.member_openid, &m.author.user_openid, &m.author.id]);
    let username = if m.author.username.is_empty() { "未知".to_string() } else { m.author.username.clone() };
    let is_admin = check_admin(&cfg.dic, &user_id);
    if !check_once(&m.id) {
        return;
    }
    // 艾特消息（GROUP_AT_MESSAGE_CREATE）不做 @ 转换与全量艾特兼容；全量消息
    // （GROUP_MESSAGE_CREATE）先做 @→用户名 转换，再按「全量艾特兼容」去掉开头 @ 并反转 AT 列表。
    let mut at_ids: Vec<String> = Vec::new();
    let mut at_names: Vec<String> = Vec::new();
    let mut msg = m.content.clone();
    if !is_at {
        let mentions: Vec<(String, String)> = m.mentions.iter().map(|x| (x.id.clone(), x.username.clone())).collect();
        let (converted, ids, names) = convert_at_with_mentions(&m.content, &mentions);
        msg = converted;
        at_ids = ids;
        at_names = names;
        if cfg.at_compat {
            msg = remove_leading_at_mentions(&msg);
            // 反转 AT 列表，使 AT0 对应最后一个 @（实际触发者）。
            at_ids.reverse();
            at_names.reverse();
        }
    }
    if is_at {
        // 艾特消息：过滤斜杠时去 `/`，否则仅去开头一个空格。
        if cfg.filter_slash {
            msg = remove_leading_slash(&msg);
        } else {
            msg = remove_leading_space(&msg);
        }
    } else if cfg.filter_slash {
        msg = remove_leading_slash(&msg);
    }
    let robot = {
        let u = qq.bot_union_openid.lock().unwrap().clone();
        if u.is_empty() { cfg.robot.clone() } else { u }
    };
    let role = match m.author.member_role.as_str() {
        "owner" => "1",
        "admin" => "2",
        _ => "0",
    };
    let mut globals = vec![
        ("来源".to_string(), "群聊".to_string()),
        ("昵称".to_string(), username.clone()),
        ("群号".to_string(), m.group_openid.clone()),
        ("qq".to_string(), user_id.clone()),
        ("QQ".to_string(), user_id.clone()),
        ("主人".to_string(), is_admin.clone()),
        ("管理".to_string(), role.to_string()),
        ("robot".to_string(), robot.clone()),
        ("Robot".to_string(), robot.clone()),
        ("robot_appid".to_string(), qq.app_id.clone()),
        ("头像".to_string(), avatar(&qq.app_id, &user_id)),
        ("MsgId".to_string(), m.id.clone()),
        ("msgid".to_string(), m.id.clone()),
        ("消息ID".to_string(), m.id.clone()),
        ("消息id".to_string(), m.id.clone()),
    ];
    for (i, v) in at_ids.iter().enumerate() {
        globals.push((format!("AT{}", i), v.clone()));
    }
    for (i, v) in at_names.iter().enumerate() {
        globals.push((format!("AtName{}", i), v.clone()));
    }
    let mut ctx = base_ctx(qq, cfg);
    ctx.source = "群聊".to_string();
    ctx.group_openid = m.group_openid.clone();
    ctx.user_openid = user_id.clone();
    ctx.member_openid = m.author.member_openid.clone();
    ctx.msg_id = m.id.clone();
    ctx.is_admin = is_admin;
    ctx.attachments_json = serde_json::to_string(&m.attachments).unwrap_or_else(|_| "[]".to_string());
    // 群消息全量触发词：去除 @机器人 前缀（全量模式下）
    let trigger = if robot.is_empty() { msg.clone() } else { msg.clone() };
    let ctx = Arc::new(ctx);
    // 「调用」延迟回调复用本次送达方式（艾特消息同样在正文前补换行）。
    let async_deliver: AsyncDeliver = {
        let qq = qq.clone();
        let ctx = ctx.clone();
        Arc::new(move |msg: &str| deliver(&qq, &ctx, msg, false, is_at))
    };
    let spec = RunSpec {
        dic_path,
        dic_root: cfg.dic.clone(),
        single_file: single,
        globals,
        trigger,
        event: None,
        funcs: qq_reply_funcs(ctx.clone()),
        ctx,
        timeout_ms: 10000,
        async_call: true,
        async_deliver: Some(async_deliver),
    };
    // 艾特消息的回复正文前补一个换行。
    run_and_deliver(qq, spec, false, is_at);
}

/// 群私聊（C2C）。
fn group_private_run(qq: &Arc<QqBot>, cfg: &QqCfg, d: &Json) {
    let Ok(m) = serde_json::from_value::<GroupMessageEvent>(d.clone()) else {
        return;
    };
    let (dic_path, single) = dic_source(cfg);
    if list_sources(&dic_path, single, &cfg.dic).is_empty() {
        return;
    }
    let user_id = if m.author.user_openid.is_empty() { m.author.id.clone() } else { m.author.user_openid.clone() };
    let username = if m.author.username.is_empty() { "未知".to_string() } else { m.author.username.clone() };
    let is_admin = check_admin(&cfg.dic, &user_id);
    if !check_once(&m.id) {
        return;
    }
    // 记录「消息ID → 引用索引」。
    store_msg_ref_idx(&m.id, &ext_value(&m.message_scene, "msg_idx"));
    let robot = {
        let u = qq.bot_union_openid.lock().unwrap().clone();
        if u.is_empty() { cfg.robot.clone() } else { u }
    };
    let globals = vec![
        ("来源".to_string(), "群私聊".to_string()),
        ("昵称".to_string(), username),
        ("qq".to_string(), user_id.clone()),
        ("QQ".to_string(), user_id.clone()),
        ("主人".to_string(), is_admin.clone()),
        ("robot".to_string(), robot.clone()),
        ("Robot".to_string(), robot.clone()),
        ("robot_appid".to_string(), qq.app_id.clone()),
        ("头像".to_string(), avatar(&qq.app_id, &user_id)),
        ("MsgId".to_string(), m.id.clone()),
        ("msgid".to_string(), m.id.clone()),
        ("消息ID".to_string(), m.id.clone()),
        ("消息id".to_string(), m.id.clone()),
    ];
    let mut ctx = base_ctx(qq, cfg);
    ctx.source = "群私聊".to_string();
    ctx.user_openid = user_id.clone();
    ctx.private_user_id = user_id.clone();
    ctx.msg_id = m.id.clone();
    ctx.is_admin = is_admin;
    ctx.as_private_message = true;
    let ctx = Arc::new(ctx);
    let async_deliver: AsyncDeliver = {
        let qq = qq.clone();
        let ctx = ctx.clone();
        Arc::new(move |msg: &str| deliver(&qq, &ctx, msg, false, false))
    };
    // C2C 场景额外注入 `私聊`（最多 2 个参数）回复函数。
    let mut funcs = qq_reply_funcs(ctx.clone());
    funcs.insert("私聊".to_string(), crate::qq::funcs::private_reply_func(ctx.clone()));
    let spec = RunSpec {
        dic_path,
        dic_root: cfg.dic.clone(),
        single_file: single,
        globals,
        trigger: format!("#私聊#{}", m.content),
        event: None,
        funcs,
        ctx,
        timeout_ms: 10000,
        async_call: true,
        async_deliver: Some(async_deliver),
    };
    run_and_deliver(qq, spec, false, false);
}

/// 群事件（进群/退群/入群申请/交互）。
fn group_event_run(qq: &Arc<QqBot>, cfg: &QqCfg, d: &Json, t: &str, id: &str) {
    let (mut globals, event, msg, group_openid, private_user) = match parse_group_event(qq, cfg, d, t) {
        Some(v) => v,
        None => return,
    };
    let mut ctx = base_ctx(qq, cfg);
    ctx.source = globals.iter().find(|(k, _)| k == "来源").map(|(_, v)| v.clone()).unwrap_or_default();
    ctx.group_openid = group_openid.clone();
    ctx.msg_id = String::new();
    ctx.private_user_id = private_user.clone();
    if let Some((m, _)) = globals.iter().find(|(k, _)| k == "QQ" || k == "qq") {
        ctx.user_openid = m.clone();
    }
    if matches!(t, "INTERACTION_CREATE" | "GROUP_ADD_ROBOT" | "GROUP_MEMBER_ADD") {
        *ctx.event_id.lock().unwrap() = id.to_string();
    }
    // 补充模板变量
    if t == "INTERACTION_CREATE" {
        // scene=c2c 时走私信
        if let Ok(ev) = serde_json::from_value::<InteractionEvent>(d.clone()) {
            if ev.scene == "c2c" {
                ctx.private_user_id = ev.user_openid.clone();
            }
        }
    }
    // 机器人退群：群上下文已失效，以「操作者」私信回复。
    if t == "GROUP_DEL_ROBOT" {
        if let Some((_, v)) = globals.iter().find(|(k, _)| k == "操作者") {
            if !v.is_empty() {
                ctx.private_user_id = v.clone();
            }
        }
    }
    globals.push(("来源".to_string(), ctx.source.clone()));
    let ctx = Arc::new(ctx);
    let code_ctx = ctx.clone();
    let (dic_path, single) = dic_source(cfg);
    let spec = RunSpec {
        dic_path,
        dic_root: cfg.dic.clone(),
        single_file: single,
        globals,
        trigger: msg.clone(),
        event: Some((event, msg)),
        funcs: qq_reply_funcs(ctx.clone()),
        ctx,
        timeout_ms: 10000,
        // 群/好友事件不挂异步回调。
        async_call: false,
        async_deliver: None,
    };
    run_and_deliver(qq, spec, true, false);

    // 交互事件回应（在被动回复之后）
    if t == "INTERACTION_CREATE" {
        if let Ok(ev) = serde_json::from_value::<InteractionEvent>(d.clone()) {
            let code = spec_code(&code_ctx);
            if !ev.id.is_empty() {
                let _ = qq.reply_interaction(&ev.id, code);
            }
        }
    }
}

fn spec_code(ctx: &Arc<BotCtx>) -> i64 {
    ctx.interaction_code.load(std::sync::atomic::Ordering::Relaxed)
}

/// 解析群事件 → (全局变量, 事件名, 触发词, 群号, 私信用户)。
fn parse_group_event(
    qq: &Arc<QqBot>,
    cfg: &QqCfg,
    d: &Json,
    t: &str,
) -> Option<(Vec<(String, String)>, String, String, String, String)> {
    let app_id = qq.app_id.clone();
    let robot = {
        let u = qq.bot_union_openid.lock().unwrap().clone();
        if u.is_empty() { cfg.robot.clone() } else { u }
    };
    match t {
        "GROUP_MEMBER_ADD" | "GROUP_MEMBER_REMOVE" | "GROUP_ADD_ROBOT" | "GROUP_DEL_ROBOT" => {
            let m: GroupMemberEvent = serde_json::from_value(d.clone()).ok()?;
            let (source, msg, etype) = match t {
                "GROUP_ADD_ROBOT" => ("机器人进群", "机器人进群", "机器人"),
                "GROUP_DEL_ROBOT" => ("机器人退群", "机器人退群", "机器人"),
                "GROUP_MEMBER_ADD" => ("群成员加入", "群成员进群", "成员"),
                _ => ("群成员退出", "群成员退群", "成员"),
            };
            let member_id = if m.member_openid.is_empty() { m.op_member_openid.clone() } else { m.member_openid.clone() };
            let user = first_non_empty(&[&m.user_openid, &m.member_openid, &m.op_member_openid]);
            // GROUP_ADD_ROBOT / GROUP_DEL_ROBOT 的触发词为机器人进/退群，用户为操作者
            let user = if user.is_empty() { m.op_member_openid.clone() } else { user };
            let globals = vec![
                ("来源".to_string(), source.to_string()),
                ("事件类型".to_string(), etype.to_string()),
                ("群号".to_string(), m.group_openid.clone()),
                ("成员".to_string(), member_id),
                ("操作者".to_string(), m.op_member_openid.clone()),
                ("QQ".to_string(), user.clone()),
                ("qq".to_string(), user.clone()),
                ("头像".to_string(), avatar(&app_id, &user)),
                ("robot".to_string(), robot.clone()),
                ("Robot".to_string(), robot.clone()),
                ("robot_appid".to_string(), app_id.clone()),
            ];
            Some((globals, "群事件".to_string(), msg.to_string(), m.group_openid, String::new()))
        }
        "GROUP_JOIN_REQUEST" => {
            let m: JoinRequestItem = serde_json::from_value(d.clone()).ok()?;
            let mut qas = Vec::new();
            if m.verify_info.method == "admin_review_qa" {
                for qa in &m.verify_info.review_qa_list {
                    qas.push(format!("{}:{}", qa.question, qa.answer));
                }
            }
            let globals = vec![
                ("来源".to_string(), "入群申请".to_string()),
                ("群号".to_string(), m.group_openid.clone()),
                ("QQ".to_string(), m.member_openid.clone()),
                ("qq".to_string(), m.member_openid.clone()),
                ("头像".to_string(), avatar(&app_id, &m.member_openid)),
                ("昵称".to_string(), m.username.clone()),
                ("申请理由".to_string(), m.verify_info.verify_message.clone()),
                ("申请问题".to_string(), qas.join(";")),
                ("申请时间".to_string(), m.apply_at.clone()),
                ("申请来源".to_string(), m.apply_source.clone()),
                ("申请ID".to_string(), m.join_request_id.clone()),
                ("robot".to_string(), robot.clone()),
                ("Robot".to_string(), robot.clone()),
                ("robot_appid".to_string(), app_id.clone()),
            ];
            Some((globals, "群事件".to_string(), "入群申请".to_string(), m.group_openid, String::new()))
        }
        "INTERACTION_CREATE" => {
            let m: InteractionEvent = serde_json::from_value(d.clone()).ok()?;
            let data = m.data.as_ref()?;
            let resolved = data.resolved.as_ref()?;
            let itype = if m.itype == 0 { data.itype } else { m.itype };
            let user = if m.user_openid.is_empty() { m.group_member_openid.clone() } else { m.user_openid.clone() };
            if itype == 12 {
                let fid = resolved.feature_id.clone();
                if fid.is_empty() {
                    return None;
                }
                let globals = vec![
                    ("来源".to_string(), "快捷菜单".to_string()),
                    ("群号".to_string(), m.group_openid.clone()),
                    ("QQ".to_string(), user.clone()),
                    ("qq".to_string(), user.clone()),
                    ("头像".to_string(), avatar(&app_id, &user)),
                    ("功能ID".to_string(), fid.clone()),
                    ("robot".to_string(), robot.clone()),
                    ("Robot".to_string(), robot.clone()),
                    ("robot_appid".to_string(), app_id.clone()),
                ];
                Some((globals, "菜单事件".to_string(), fid, m.group_openid, String::new()))
            } else if itype == 11 {
                let btn = resolved.button_data.trim_start_matches('/').to_string();
                if btn.is_empty() {
                    return None;
                }
                let globals = vec![
                    ("来源".to_string(), "按钮".to_string()),
                    ("群号".to_string(), m.group_openid.clone()),
                    ("QQ".to_string(), user.clone()),
                    ("qq".to_string(), user.clone()),
                    ("头像".to_string(), avatar(&app_id, &user)),
                    ("robot".to_string(), robot.clone()),
                    ("Robot".to_string(), robot.clone()),
                    ("robot_appid".to_string(), app_id.clone()),
                ];
                Some((globals, "按钮事件".to_string(), btn, m.group_openid, String::new()))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 好友事件。
fn friend_event_run(qq: &Arc<QqBot>, cfg: &QqCfg, d: &Json, t: &str, id: &str) {
    let Ok(m) = serde_json::from_value::<FriendEvent>(d.clone()) else {
        return;
    };
    let app_id = qq.app_id.clone();
    let robot = {
        let u = qq.bot_union_openid.lock().unwrap().clone();
        if u.is_empty() { cfg.robot.clone() } else { u }
    };
    let (source, msg) = if t == "FRIEND_ADD" { ("好友添加", "好友添加") } else { ("好友删除", "好友删除") };
    let globals = vec![
        ("来源".to_string(), source.to_string()),
        ("QQ".to_string(), m.openid.clone()),
        ("qq".to_string(), m.openid.clone()),
        ("头像".to_string(), avatar(&app_id, &m.openid)),
        ("robot".to_string(), robot.clone()),
        ("Robot".to_string(), robot.clone()),
        ("robot_appid".to_string(), app_id.clone()),
    ];
    let mut ctx = base_ctx(qq, cfg);
    ctx.source = source.to_string();
    ctx.private_user_id = m.openid.clone();
    ctx.user_openid = m.openid.clone();
    // 好友事件无群上下文，以该用户私信回复；被动回复使用 payload 的事件 ID。
    *ctx.event_id.lock().unwrap() = id.to_string();
    let ctx = Arc::new(ctx);
    let (dic_path, single) = dic_source(cfg);
    let spec = RunSpec {
        dic_path,
        dic_root: cfg.dic.clone(),
        single_file: single,
        globals,
        trigger: msg.to_string(),
        // 好友事件即内部触发（执行 `[内部]好友添加` / `[内部]好友删除`）。
        event: Some(("内部".to_string(), msg.to_string())),
        funcs: qq_reply_funcs(ctx.clone()),
        ctx,
        timeout_ms: 10000,
        // 好友事件不挂异步回调。
        async_call: false,
        async_deliver: None,
    };
    run_and_deliver(qq, spec, true, false);
}

/// 机器人上线（READY）触发 `[系统]启动`。
pub fn trigger_startup(qq: &Arc<QqBot>, cfg: &QqCfg) {
    let robot = {
        let u = qq.bot_union_openid.lock().unwrap().clone();
        if u.is_empty() { cfg.robot.clone() } else { u }
    };
    let globals = vec![
        ("来源".to_string(), "机器人上线".to_string()),
        ("robot".to_string(), robot.clone()),
        ("Robot".to_string(), robot.clone()),
        ("robot_appid".to_string(), qq.app_id.clone()),
    ];
    let ctx = Arc::new(base_ctx(qq, cfg));
    let (dic_path, single) = dic_source(cfg);
    let spec = RunSpec {
        dic_path,
        dic_root: cfg.dic.clone(),
        single_file: single,
        globals,
        trigger: "启动".to_string(),
        event: Some(("系统".to_string(), "启动".to_string())),
        funcs: qq_reply_funcs(ctx.clone()),
        ctx,
        timeout_ms: 10000,
        // 未挂异步回调。
        async_call: false,
        async_deliver: None,
    };
    let _ = run_dic_files(&spec);
}

// ===================== 回复送达 =====================

fn first_non_empty(items: &[&String]) -> String {
    for i in items {
        if !i.is_empty() {
            return (*i).clone();
        }
    }
    String::new()
}

/// 送达词库输出（解析 ±img= / ±atMsg= 标记并回传）。
///
/// 先把正文里的 `\r` 转义还原为换行；`prefix_newline` 为 true
/// 时（群-艾特消息）在正文前补一个换行。
pub fn deliver(qq: &Arc<QqBot>, ctx: &Arc<BotCtx>, raw: &str, use_event_id: bool, prefix_newline: bool) {
    let raw = raw.replace("\\r", "\n");
    let (mut text, imgs, at_msg_id) = strip_reply_tags(&raw);
    if prefix_newline && !text.is_empty() {
        text = format!("\n{}", text);
    }
    // `±atMsg=` 的值可能是消息ID，需还原为引用回复所需的引用索引。
    let ref_id = resolve_at_msg_ref_id(&at_msg_id);
    let event_id = if use_event_id { ctx.consume_event_id() } else { String::new() };
    if !imgs.is_empty() {
        for (i, src) in imgs.iter().enumerate() {
            let cap = if i == 0 { text.clone() } else { String::new() };
            let Some(data) = resolve_image(src) else { continue };
            let _ = send_media(qq, ctx, &data, &cap, &ref_id, &event_id);
        }
        return;
    }
    if !text.is_empty() {
        if let Err(e) = send_text(qq, ctx, &text, &ref_id, &event_id) {
            crate::runtime::log(&format!("QQBot 回复失败: {}", e));
        }
    }
}

pub(crate) fn send_text(qq: &QqBot, ctx: &BotCtx, text: &str, _ref_id: &str, event_id: &str) -> Result<Json, String> {
    let res = if !ctx.dm_target.is_empty() {
        qq.reply_dm_message(&ctx.dm_target, text, &ctx.msg_id)
    } else if !ctx.channel_id.is_empty() {
        qq.reply_channel_message(&ctx.channel_id, text, &ctx.msg_id)
    } else if !ctx.private_user_id.is_empty() {
        qq.reply_private_message(&ctx.private_user_id, text, &ctx.msg_id)
    } else if ctx.group_openid.is_empty() {
        qq.reply_private_message(&ctx.user_openid, text, &ctx.msg_id)
    } else {
        qq.reply_group_message(&ctx.group_openid, text, &ctx.msg_id, event_id)
    };
    emit_send(ctx, "text", text, &res);
    res
}

pub(crate) fn send_media(qq: &QqBot, ctx: &BotCtx, data: &[u8], content: &str, ref_id: &str, event_id: &str) -> Result<Json, String> {
    let res = if !ctx.dm_target.is_empty() {
        qq.reply_dm_image(&ctx.dm_target, data, content, &ctx.msg_id)
    } else if !ctx.channel_id.is_empty() {
        qq.reply_channel_image(&ctx.channel_id, data, content, &ctx.msg_id)
    } else if !ctx.private_user_id.is_empty() {
        qq.reply_private_image(&ctx.private_user_id, data, content, &ctx.msg_id)
    } else if ctx.group_openid.is_empty() {
        qq.reply_private_image(&ctx.user_openid, data, content, &ctx.msg_id)
    } else {
        qq.reply_group_image(&ctx.group_openid, data, content, &ctx.msg_id, ref_id, event_id)
    };
    emit_send(ctx, "image", content, &res);
    res
}

/// 送达 Markdown（简单文本或模板）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn send_markdown(
    qq: &QqBot,
    ctx: &BotCtx,
    text: &str,
    template_id: &str,
    params: Json,
    keyboard: Option<Json>,
    ref_id: &str,
    event_id: &str,
) -> Result<Json, String> {
    let res = if !ctx.private_user_id.is_empty() {
        qq.reply_private_markdown(&ctx.private_user_id, text, template_id, params, keyboard, &ctx.msg_id)
    } else if ctx.group_openid.is_empty() {
        qq.reply_private_markdown(&ctx.user_openid, text, template_id, params, keyboard, &ctx.msg_id)
    } else {
        qq.reply_group_markdown(&ctx.group_openid, text, template_id, params, keyboard, &ctx.msg_id, ref_id, event_id)
    };
    emit_send(ctx, "markdown", text, &res);
    res
}

/// 便捷：构造全局变量向量（供函数复用）。
pub fn globals_from(pairs: Vec<(&str, String)>) -> Vec<(String, String)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// 供 lib.rs 使用的空 json 占位。
pub fn ok_json() -> Json {
    json!({ "status": "ok" })
}
