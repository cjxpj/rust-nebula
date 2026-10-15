//! Secluded 消息处理。
//!
//! 协议按 tag-based 原则：`data` 为 `[]map[string]string`，通过检测 key 是否存在来解析，
//! 不依赖数组下标。这里用 `serde_json::Map` 承载单个元素，并提供字符串取值。

use std::collections::HashMap;
use std::sync::Arc;

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value as JValue};

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::{InjectableFunc, NasFunc};
use nebula_engine::value::DicVal;
use nebula_engine::{dic_run_timeout, runner::dic_run_event, NebulaDic, Value};

/// 词库目录名。
const DIC_DIR_NAME: &str = "dic";

/// 词库执行超时（毫秒）。
const DIC_TIMEOUT_MS: u64 = 60_000;

// ===================== 元素包装 =====================

/// `PushOicqMsg` 的 `data` 数组中一个元素（键值均为字符串）。
#[derive(Clone, Debug, Default)]
pub struct PushElem(pub Map<String, JValue>);

impl PushElem {
    pub fn from_value(v: &JValue) -> PushElem {
        match v {
            JValue::Object(m) => PushElem(m.clone()),
            _ => PushElem(Map::new()),
        }
    }

    /// 取字符串值（数字会字符串化），缺失返回空串。
    pub fn get(&self, key: &str) -> String {
        match self.0.get(key) {
            Some(JValue::String(s)) => s.clone(),
            Some(JValue::Number(n)) => n.to_string(),
            Some(JValue::Bool(b)) => b.to_string(),
            _ => String::new(),
        }
    }
}

/// 消息上下文（挂在词库实例上 + 配置兜底账号）。
#[derive(Clone)]
pub struct FnCtx {
    pub meta: PushElem,
    pub imgs: Vec<String>,
    pub account: String,
    pub file_path: String,
}

impl FnCtx {
    /// 当前机器人账号：优先消息上下文（meta.Account），其次配置账号。
    pub fn acct(&self) -> String {
        let a = self.meta.get("Account");
        if !a.is_empty() {
            a
        } else {
            self.account.clone()
        }
    }
}

// ===================== 混合文本解析 =====================

pub(crate) struct MixedText {
    /// 文本/At/图片段（键：`Text` / `AtUin` / `Img`）。
    items: Vec<(String, String)>,
    /// 引用回复的消息 ID（`±atMsg=xxx±`）。
    reply: String,
}

static RE_MSG_DATA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"±(atMsg|at|img)=([^±]+)±|([^±]+)").unwrap());

/// 把一段带 `±at=xxx±` / `±img=url±` / `±atMsg=id±` 的混合文本解析成消息段。
pub(crate) fn parse_mixed_text(input: &str) -> MixedText {
    let mut items = Vec::new();
    let mut reply = String::new();
    for caps in RE_MSG_DATA.captures_iter(input) {
        let tag = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let val = caps.get(2).map(|m| m.as_str());
        let plain = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        match tag {
            "at" => {
                if let Some(v) = val {
                    items.push(("AtUin".to_string(), v.to_string()));
                }
            }
            "img" => {
                if let Some(v) = val {
                    items.push(("Img".to_string(), v.to_string()));
                }
            }
            "atMsg" => {
                if let Some(v) = val {
                    reply = v.to_string();
                }
            }
            _ => {
                if !plain.is_empty() {
                    items.push(("Text".to_string(), plain.to_string()));
                }
            }
        }
    }
    MixedText { items, reply }
}

// ===================== 数据包构造 / 发送 =====================

fn build_send_packet(
    seq: i64,
    mut header: Map<String, JValue>,
    items: &[(String, String)],
) -> JValue {
    let mut data: Vec<JValue> = vec![JValue::Object(std::mem::take(&mut header))];
    for (k, v) in items {
        let mut m = Map::new();
        m.insert(k.clone(), JValue::String(v.clone()));
        data.push(JValue::Object(m));
    }
    serde_json::json!({
        "seq": seq,
        "cmd": "SendOicqMsg",
        "rsp": true,
        "data": data,
    })
}

/// 用 `SendOicqMsg` 回复一条文本消息。
pub fn reply_text(meta: &PushElem, text: &str) -> Result<(), String> {
    match build_reply_packet(meta, text) {
        Some(packet) => crate::ws::send_raw(&packet),
        None => Ok(()),
    }
}

/// 构造回复包（纯函数，不发送，仅组装 header + data）。
/// 返回 `None` 表示文本无需发送（空文本或无有效消息段）。
pub(crate) fn build_reply_packet(meta: &PushElem, text: &str) -> Option<JValue> {
    if text.is_empty() {
        return None;
    }
    let p = parse_mixed_text(text);
    if p.items.is_empty() && p.reply.is_empty() {
        return None;
    }
    let seq = crate::ws::next_seq();
    let mut header = Map::new();
    header.insert("Account".into(), JValue::String(meta.get("Account")));
    header.insert("MsgId".into(), JValue::String(meta.get("MsgId")));
    if !meta.get("Friend").is_empty() {
        header.insert("Friend".into(), JValue::String(meta.get("Friend")));
        header.insert("Uin".into(), JValue::String(meta.get("Uin")));
    } else if !meta.get("Temp").is_empty() {
        header.insert("Temp".into(), JValue::String(meta.get("Temp")));
        header.insert("GroupId".into(), JValue::String(meta.get("GroupId")));
        header.insert("Uin".into(), JValue::String(meta.get("Uin")));
    } else {
        header.insert("Group".into(), JValue::String("Group".into()));
        header.insert("GroupId".into(), JValue::String(meta.get("GroupId")));
    }
    if !p.reply.is_empty() {
        header.insert("Reply".into(), JValue::String(p.reply));
    }
    Some(build_send_packet(seq, header, &p.items))
}

/// 通用发送（带指定 account）。
pub fn send_text_with_account(
    target_type: &str,
    target_id: &str,
    text: &str,
    account: &str,
) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }
    if account.is_empty() {
        return Err("secluded bot account not set".to_string());
    }
    let p = parse_mixed_text(text);
    if p.items.is_empty() && p.reply.is_empty() {
        return Ok(());
    }
    let seq = crate::ws::next_seq();
    let mut header = Map::new();
    header.insert("Account".into(), JValue::String(account.to_string()));
    match target_type {
        "friend" => {
            header.insert("Friend".into(), JValue::String("Friend".into()));
            header.insert("Uin".into(), JValue::String(target_id.to_string()));
        }
        "temp" => {
            header.insert("Temp".into(), JValue::String("Temp".into()));
            header.insert("Uin".into(), JValue::String(target_id.to_string()));
        }
        _ => {
            header.insert("Group".into(), JValue::String("Group".into()));
            header.insert("GroupId".into(), JValue::String(target_id.to_string()));
        }
    }
    if !p.reply.is_empty() {
        header.insert("Reply".into(), JValue::String(p.reply));
    }
    let packet = build_send_packet(seq, header, &p.items);
    crate::ws::send_raw(&packet)
}

/// 向 Secluded 控制台输出日志（PrintD/PrintE/PrintI/PrintS/PrintW）。
pub fn log(level: &str, text: &str) -> Result<(), String> {
    let cmd = match level {
        "d" | "D" | "debug" => "PrintD",
        "e" | "E" | "error" => "PrintE",
        "s" | "S" | "success" => "PrintS",
        "w" | "W" | "warn" => "PrintW",
        _ => "PrintI",
    };
    let packet = serde_json::json!({
        "seq": crate::ws::next_seq(),
        "cmd": cmd,
        "rsp": false,
        "data": text,
    });
    crate::ws::send_raw(&packet)
}

// ===================== 词库构建 / 执行 =====================

/// `$调用$` 结果的送达方式（消息路径：回发到来源会话）。
pub(crate) type Deliver = Arc<dyn Fn(&str) + Send + Sync>;

/// `$调用 延迟毫秒 触发词$` 的运行模式：
/// - `None`：不注入（系统推送路径）。
/// - `Async`：异步执行 `[内部]触发词`，结果经 `deliver` 回发（消息路径）。
/// - `Inline`：同步 sleep 后执行并**返回**结果文本（启动/断开路径的内联实现）。
#[derive(Clone)]
enum CallMode {
    None,
    Async(Deliver),
    Inline,
}

fn build_dic(
    path: &str,
    text: &str,
    mut funcs: HashMap<String, NasFunc>,
    globals: &[(String, Value)],
    call: CallMode,
) -> Arc<NebulaDic> {
    let lines = nebula_engine::util::split_lines(text.as_bytes());
    let mut bv = nebula_engine::parser::build_dic(path, &lines);

    // 注入「调用」延迟回调（`$调用 延迟毫秒 触发词$`）。须在包进 Arc 前完成注入，
    // 词库自身句柄用 OnceLock 回填（回调执行时必已就绪）。
    let holder: Arc<std::sync::OnceLock<Arc<NebulaDic>>> = Arc::new(std::sync::OnceLock::new());
    if let Some(f) = make_call_func(&call, &holder) {
        funcs.insert("调用".to_string(), InjectableFunc::new(2, true, f).into_nas());
    }

    bv.my_func = funcs;
    let dic = NebulaDic {
        data: Arc::new(bv),
        path: path.to_string(),
        val: DicVal::new(),
    };
    for (k, v) in globals {
        dic.val.g.set(k, v.clone());
    }
    let arc = Arc::new(dic);
    let _ = holder.set(arc.clone());
    arc
}

/// 构造 `$调用 延迟毫秒 触发词$` 的函数体（`None` 表示该路径不注入）。参数无上限（旧规则 `2..`）。
fn make_call_func(call: &CallMode, holder: &Arc<std::sync::OnceLock<Arc<NebulaDic>>>) -> Option<NasFunc> {
    match call {
        CallMode::None => None,
        CallMode::Async(deliver) => {
            let h = holder.clone();
            let deliver = deliver.clone();
            Some(Arc::new(move |d: &mut DicInputs| {
                let delay = d.int(1).max(0) as u64;
                let trig = d.inputs.string_after(2);
                let h = h.clone();
                let deliver = deliver.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    let Some(dic) = h.get() else { return };
                    let out = nebula_engine::runner::dic_run_private(dic.as_ref(), &trig);
                    deliver(&out.replace("\\r", "\n"));
                });
                Ok(Value::Str(String::new()))
            }))
        }
        CallMode::Inline => {
            let h = holder.clone();
            Some(Arc::new(move |d: &mut DicInputs| {
                let delay = d.int(1).max(0) as u64;
                if delay > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                let trigger = d.inputs.string_after(2);
                let Some(dic) = h.get() else { return Ok(Value::Str(String::new())) };
                let out = nebula_engine::runner::dic_run_private(dic.as_ref(), &trigger);
                Ok(Value::Str(out.replace("\\r", "\n")))
            }))
        }
    }
}

/// 列出待执行词库来源：`{file_path}/dic` 下全部 `.n`，再追加该机器人的外部词库。
/// 返回 `(执行路径, 内容真实路径)`；`real` 为 `Some` 表示外部词库。
fn list_dic_files(file_path: &str) -> Vec<(String, Option<String>)> {
    if file_path.is_empty() {
        return Vec::new();
    }
    let dir = std::path::Path::new(file_path).join(DIC_DIR_NAME);
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("n") {
                out.push((p.to_string_lossy().to_string(), None));
            }
        }
    }
    // 追加宿主下发的外部词库（内容在账号目录之外，执行路径仍归属该账号）。
    for (virtual_path, real) in nebula_engine::runtime_bus::extra_dics(file_path) {
        out.push((virtual_path, Some(real)));
    }
    out
}

fn read_file(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

// ===================== 分派 =====================

/// 处理一条 `PushOicqMsg` 原始文本（在独立线程中被调用）。
pub fn handle_push_text(raw: &str) {
    let v: JValue = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return,
    };
    let data = v.get("data").cloned().unwrap_or(JValue::Null);
    let elems = parse_push_data(&data);
    if elems.is_empty() {
        return;
    }
    dispatch_push(elems, data);
}

/// `data` 解析为元素数组。
fn parse_push_data(data: &JValue) -> Vec<PushElem> {
    match data {
        JValue::Array(a) => a.iter().map(PushElem::from_value).collect(),
        JValue::Object(_) => vec![PushElem::from_value(data)],
        _ => Vec::new(),
    }
}

fn cfg() -> crate::config::SecludedConfig {
    crate::config::load()
}

fn dispatch_push(elems: Vec<PushElem>, raw_data: JValue) {
    let meta = elems[0].clone();
    let raw_text = serde_json::to_string(&raw_data).unwrap_or_default();
    crate::ws::dbg(&format!("收到消息数据: {}", raw_text));

    // 系统即时推送：触发 [系统]推送。
    if meta.get("System") == "System" && meta.get("InstantPush") == "InstantPush" {
        trigger_system_push(meta, raw_data);
        return;
    }

    // 过滤系统消息（没有来源类型的是系统通知）。
    if meta.get("Group").is_empty() && meta.get("Friend").is_empty() && meta.get("Temp").is_empty()
    {
        return;
    }

    let mut content = String::new();
    let mut img_urls: Vec<String> = Vec::new();
    for e in elems.iter().skip(1) {
        if !e.get("Text").is_empty() {
            content.push_str(&e.get("Text"));
        }
        if !e.get("Img").is_empty() && !e.get("Url").is_empty() {
            content.push_str("[图片]");
            img_urls.push(e.get("Url"));
        }
        if !e.get("Ptt").is_empty() {
            content.push_str("[语音]");
        }
        if !e.get("Video").is_empty() {
            content.push_str("[视频]");
        }
    }

    // 全体禁言事件。
    let mut is_group_event = false;
    if content.is_empty() && meta.get("All") == "All" && !meta.get("Time").is_empty() {
        is_group_event = true;
        content = if meta.get("Time") == "0" {
            "全体禁言关闭".to_string()
        } else {
            "全体禁言开启".to_string()
        };
    }
    // 成员禁言/解禁事件。
    if content.is_empty() && meta.get("People") == "People" && !meta.get("Time").is_empty() {
        is_group_event = true;
        content = format!("成员禁言 {}", meta.get("Time"));
    }
    // 第一段就含 Text 的某些实现。
    if content.is_empty() && !meta.get("Text").is_empty() {
        content = meta.get("Text");
    }

    // 来源类型。
    let source_type = if !meta.get("Friend").is_empty() {
        content = format!("#私聊#{}", content);
        "私聊"
    } else if !meta.get("Temp").is_empty() {
        content = format!("#临时#{}", content);
        "临时"
    } else {
        "群聊"
    };

    // 群号 / QQ。
    let mut target_id = meta.get("GroupId");
    if target_id.is_empty() {
        target_id = meta.get("Uin");
    }
    let user_id = meta.get("Uin");
    let mut nick = meta.get("OpName");
    if nick.is_empty() {
        nick = meta.get("UinName");
    }
    let uid = meta.get("Uid");

    let conf = cfg();
    let file_path = conf.dic.clone();

    // 主人列表。
    let mut is_admin = "null".to_string();
    let admin_path = std::path::Path::new(&file_path).join("admin.txt");
    if let Some(admin_list) = read_file(&admin_path.to_string_lossy()) {
        for s in admin_list.split(',') {
            let s = s.trim();
            if !s.is_empty() && (user_id == s || uid == s) {
                is_admin = s.to_string();
                break;
            }
        }
    }

    // 群白名单。
    if source_type == "群聊" {
        let group_path = std::path::Path::new(&file_path).join("groups.txt");
        if let Some(group_list) = read_file(&group_path.to_string_lossy()) {
            let trimmed = group_list.trim();
            if !trimmed.is_empty() && trimmed != "all" {
                let allowed = trimmed.split(',').any(|s| s.trim() == target_id);
                if !allowed {
                    return;
                }
            }
        }
    }

    // AT 信息。
    let mut at_uins: Vec<String> = Vec::new();
    let mut at_names: Vec<String> = Vec::new();
    for e in elems.iter().skip(1) {
        if !e.get("AtUin").is_empty() {
            at_uins.push(e.get("AtUin"));
            at_names.push(e.get("AtName"));
        }
    }

    let mut globals: Vec<(String, Value)> = vec![
        ("来源".into(), Value::Str(source_type.to_string())),
        ("群号".into(), Value::Str(target_id.clone())),
        ("QQ".into(), Value::Str(user_id.clone())),
        ("qq".into(), Value::Str(user_id.clone())),
        ("uid".into(), Value::Str(uid.clone())),
        ("昵称".into(), Value::Str(nick.clone())),
        ("主人".into(), Value::Str(is_admin.clone())),
        ("MsgId".into(), Value::Str(meta.get("MsgId"))),
        ("Op".into(), Value::Str(meta.get("Op"))),
        ("robot".into(), Value::Str(meta.get("Account"))),
        ("Robot".into(), Value::Str(meta.get("Account"))),
        ("data".into(), Value::Str(raw_text)),
        ("GolineMode".into(), Value::Str(meta.get("GolineMode"))),
    ];
    for (i, uin) in at_uins.iter().enumerate() {
        globals.push((format!("AT{}", i), Value::Str(uin.clone())));
    }
    for (i, name) in at_names.iter().enumerate() {
        globals.push((format!("AtName{}", i), Value::Str(name.clone())));
    }

    let event = if is_group_event { "群事件" } else { "" };

    let ctx = Arc::new(FnCtx {
        meta: meta.clone(),
        imgs: img_urls,
        // account 兜底取配置账号（FnCtx::acct() 会优先用 meta.Account）。
        account: crate::ws::account(),
        file_path: file_path.clone(),
    });

    // 消息路径的 `$调用$`：延迟执行 `[内部]触发词`，结果回发到来源会话（异步送达）。
    let deliver: Deliver = {
        let m = meta.clone();
        Arc::new(move |msg: &str| {
            if let Err(e) = reply_text(&m, msg) {
                crate::ws::record_error(&format!("回复失败: {}", e));
                crate::ws::info(&format!("reply failed: {}", e));
            }
        })
    };
    run_dics_for_event(
        &file_path,
        ctx,
        globals,
        content,
        event,
        Some(meta),
        CallMode::Async(deliver),
    );
}

fn run_dics_for_event(
    file_path: &str,
    ctx: Arc<FnCtx>,
    globals: Vec<(String, Value)>,
    content: String,
    event: &str,
    deliver_meta: Option<PushElem>,
    call: CallMode,
) {
    let files = list_dic_files(file_path);
    for (file, real) in files {
        let ctx = ctx.clone();
        let globals = globals.clone();
        let content = content.clone();
        let event = event.to_string();
        let deliver_meta = deliver_meta.clone();
        let call = call.clone();
        std::thread::spawn(move || {
            let read_path = real.as_deref().unwrap_or(&file);
            let Some(text) = read_file(read_path) else {
                return;
            };
            let funcs = crate::funcs::build(ctx.clone());
            let dic = build_dic(&file, &text, funcs, &globals, call);
            let out = if event.is_empty() {
                dic_run_timeout(&dic, &content, DIC_TIMEOUT_MS).output
            } else {
                dic_run_event(&dic, &event, &content)
            };
            let msg = out.replace("\\r", "\n");
            if let Some(meta) = deliver_meta {
                if let Err(e) = reply_text(&meta, &msg) {
                    crate::ws::record_error(&format!("回复失败: {}", e));
                    crate::ws::info(&format!("reply failed: {}", e));
                }
            } else if !msg.is_empty() {
                nebula_engine::log_plugin("bot-secluded", &msg);
            }
        });
    }
}

/// 系统即时推送：[系统]推送 事件。
fn trigger_system_push(meta: PushElem, raw_data: JValue) {
    let conf = cfg();
    if conf.dic.is_empty() {
        return;
    }
    let data = if !meta.get("Json").is_empty() {
        meta.get("Json")
    } else {
        serde_json::to_string(&raw_data).unwrap_or_default()
    };
    let globals: Vec<(String, Value)> = vec![
        ("data".into(), Value::Str(data)),
        ("robot".into(), Value::Str(meta.get("Account"))),
        ("Robot".into(), Value::Str(meta.get("Account"))),
        ("GolineMode".into(), Value::Str(meta.get("GolineMode"))),
    ];
    let ctx = Arc::new(FnCtx {
        meta,
        imgs: Vec::new(),
        account: crate::ws::account(),
        file_path: conf.dic.clone(),
    });
    run_dics_for_event(&conf.dic, ctx, globals, "推送".to_string(), "系统", None, CallMode::None);
}

/// 连接成功后触发词库回调 [系统]启动。
pub fn trigger_startup_callback() {
    let conf = cfg();
    if conf.dic.is_empty() {
        return;
    }
    let ctx = Arc::new(FnCtx {
        meta: PushElem::default(),
        imgs: Vec::new(),
        account: crate::ws::account(),
        file_path: conf.dic.clone(),
    });
    run_dics_for_event(&conf.dic, ctx, Vec::new(), "启动".to_string(), "系统", None, CallMode::Inline);
}

/// 连接断开后触发词库回调 [内部]断开连接。
pub fn trigger_disconnect_callback() {
    let conf = cfg();
    if conf.dic.is_empty() {
        return;
    }
    let ctx = Arc::new(FnCtx {
        meta: PushElem::default(),
        imgs: Vec::new(),
        account: crate::ws::account(),
        file_path: conf.dic.clone(),
    });
    run_dics_for_event(
        &conf.dic,
        ctx,
        Vec::new(),
        "断开连接".to_string(),
        "内部",
        None,
        CallMode::Inline,
    );
}

// ===================== 单元测试（不依赖网络） =====================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::RawHeader;

    fn elem(pairs: &[(&str, &str)]) -> PushElem {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert((*k).to_string(), JValue::String((*v).to_string()));
        }
        PushElem(m)
    }

    #[test]
    fn parse_mixed_text_all_tags() {
        let p = parse_mixed_text("±at=123±hello ±img=http://x/y.png±±atMsg=99±");
        assert!(p.items.contains(&("AtUin".to_string(), "123".to_string())));
        assert!(p.items.contains(&("Img".to_string(), "http://x/y.png".to_string())));
        assert_eq!(p.reply, "99");
        // 纯文本段被保留
        assert!(p.items.iter().any(|(k, v)| k == "Text" && v.contains("hello")));
    }

    #[test]
    fn parse_mixed_text_plain_only() {
        let p = parse_mixed_text("just text");
        assert_eq!(p.reply, "");
        assert_eq!(p.items, vec![("Text".to_string(), "just text".to_string())]);
    }

    #[test]
    fn build_reply_packet_group() {
        let meta = elem(&[("Account", "bot1"), ("MsgId", "m1"), ("GroupId", "g1")]);
        let packet = build_reply_packet(&meta, "hi").unwrap();
        assert_eq!(packet["cmd"], "SendOicqMsg");
        assert_eq!(packet["rsp"], true);
        let data = packet["data"].as_array().unwrap();
        assert_eq!(data[0]["Account"], "bot1");
        assert_eq!(data[0]["Group"], "Group");
        assert_eq!(data[0]["GroupId"], "g1");
        assert_eq!(data[1]["Text"], "hi");
    }

    #[test]
    fn build_reply_packet_friend() {
        let meta = elem(&[
            ("Account", "bot1"),
            ("MsgId", "m1"),
            ("Friend", "Friend"),
            ("Uin", "u9"),
        ]);
        let packet = build_reply_packet(&meta, "hi").unwrap();
        let data = packet["data"].as_array().unwrap();
        assert_eq!(data[0]["Friend"], "Friend");
        assert_eq!(data[0]["Uin"], "u9");
    }

    #[test]
    fn build_reply_packet_with_reply_quote() {
        let meta = elem(&[("Account", "bot1"), ("MsgId", "m1"), ("GroupId", "g1")]);
        let packet = build_reply_packet(&meta, "±atMsg=q7±ok").unwrap();
        let data = packet["data"].as_array().unwrap();
        assert_eq!(data[0]["Reply"], "q7");
        assert_eq!(data[1]["Text"], "ok");
    }

    #[test]
    fn build_reply_packet_skips_empty() {
        let meta = elem(&[("Account", "bot1"), ("GroupId", "g1")]);
        assert!(build_reply_packet(&meta, "").is_none());
    }

    #[test]
    fn raw_header_data_string() {
        let h: RawHeader =
            serde_json::from_str(r#"{"seq":1,"cmd":"Response","rsp":true,"data":{"a":1}}"#).unwrap();
        assert_eq!(h.cmd, "Response");
        assert_eq!(h.data_string(), r#"{"a":1}"#);
    }
}
