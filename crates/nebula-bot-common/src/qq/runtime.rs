//! QQ 机器人运行时：公共设施（本 crate 的 [`crate::runtime`]）的 QQ 绑定 + QQ 专用文本处理。
//!
//! 通用能力（连接状态表 / 沙箱 / 上下文注册表 / 遍历词库执行 / 账号目录辅助 / 配置读取）
//! 由本 crate 顶层模块提供；本模块只做三件事：
//!   1. 绑定本平台名（日志）与平台名（运行期注册表 `qq`）；
//!   2. 定义 QQ 自己的**消息上下文类型** [`BotCtx`]，并把上下文的存取包装成强类型接口；
//!   3. 放 QQ 专用的文本处理（回复标记解析、频道艾特清洗、`<@ID>` → `@昵称`）与宿主事件钩子。

use std::fs;
use std::io::Read;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::inputs::DicInputs;

use crate::qq::client::QqBot;

pub use crate::runtime::{
    list_dic_files, list_sources, now_ms, status_connected, get_status, status_reset,
    wait_sandbox_messages, AsyncDeliver, ConnStatus, DicSource, RunSpec, Sandbox, SandboxMessage,
};

/// 运行期注册表里的平台名。
const PLATFORM: &str = "qq";

/// 输出一条机器人日志（等价于 `PluginContext::log`，可在后台线程调用）。
pub fn log(msg: &str) {
    nebula_engine::log_plugin("bot-qq", msg);
}

/// 「调试打印」（`调试打印: true`）开启时的日志输出，输出形如 `QQBot <section> <msg>`。
/// 关闭时为空操作。
pub fn dbg(section: &str, on: bool, msg: &str) {
    if on {
        log(&format!("QQBot {} {}", section, msg));
    }
}

// ===================== 事件钩子（宿主桥接） =====================

/// 机器人事件钩子：插件把规范化事件（JSON）交给宿主桥接（如托管平台的 C ABI 动态库）。
/// 未注册时为空操作，插件（含 nebula-host 控制面板）行为完全不受影响。
pub type EventHook = Arc<dyn Fn(serde_json::Value) + Send + Sync>;

fn event_hook() -> &'static Mutex<Option<EventHook>> {
    static H: OnceLock<Mutex<Option<EventHook>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// 注册事件钩子（宿主启动时调用一次；重复注册覆盖旧钩子）。
pub fn set_event_hook(h: EventHook) {
    *event_hook().lock().unwrap() = Some(h);
}

/// 派发一个事件给宿主（未注册钩子时丢弃）。
///
/// 事件字段（与托管平台约定）：`kind`（recv/send/sendResult）、`section`（机器人标识）、
/// `msgKind`、`content`、`msgId`、`group`、`user`、`scene`、`target`。
pub fn emit_event(v: serde_json::Value) {
    let h = event_hook().lock().unwrap().clone();
    if let Some(h) = h {
        h(v);
    }
}

// ===================== 连接状态的平台绑定 =====================

/// 设置连接状态，并同步到运行期注册表（面板可见）。
pub fn status_set_connected(key: &str, connected: bool) {
    crate::runtime::status_set_connected(PLATFORM, key, connected);
}

/// 同步机器人自身信息（昵称/头像）到运行期注册表，供控制面板展示。
pub fn status_set_bot_info(key: &str, nickname: &str, avatar: &str) {
    crate::runtime::status_set_bot_info(PLATFORM, key, nickname, avatar);
}

/// 标记收到一条事件（更新最近事件时间与计数），并同步在线状态。
pub fn status_mark_event(key: &str) {
    crate::runtime::status_mark_event(PLATFORM, key);
}

/// 记录一条错误（更新最近错误与其时间），并同步到运行期注册表。
pub fn status_mark_error(key: &str, err: &str) {
    crate::runtime::status_mark_error(PLATFORM, key, err);
}

// ===================== 消息上下文 =====================

/// 一条机器人消息的上下文，供注入词库的原生函数读取。
///
/// 不同消息并发执行时各自持有独立上下文，
/// 词库函数从 `DicInputs` 的全局变量表取到当前上下文（见 [`ctx_from_inputs`]）。
pub struct BotCtx {
    /// QQ 客户端。
    pub qq: Option<Arc<QqBot>>,
    /// 沙箱捕获（非空时发送动作被拦截，不真正发往平台）。
    pub sandbox: Option<Arc<Sandbox>>,
    pub bot_key: String,
    pub app_id: String,
    /// `robot` 变量值（QQ union_openid）。
    pub robot: String,
    pub source: String,
    /// 群号（QQ group_openid）。
    pub group_openid: String,
    pub channel_id: String,
    pub guild_id: String,
    /// 频道私信（DIRECT_MESSAGE_CREATE）的发送目标；非空时经 `/dms/{target}/messages` 回复。
    pub dm_target: String,
    /// 用户 openid / QQ 号。
    pub user_openid: String,
    pub member_openid: String,
    /// 非空时用私信发送。
    pub private_user_id: String,
    pub msg_id: String,
    /// 被动回复事件 ID（QQ `INTERACTION_CREATE` 等），只能使用一次。
    pub event_id: Mutex<String>,
    /// 交互事件返回码。
    pub interaction_code: AtomicI64,
    /// 当前消息的附件 JSON（供 `IMG` 函数）。
    pub attachments_json: String,
    /// 是否按群私聊处理（词库 `#私聊#` 触发词）。
    pub as_private_message: bool,
    /// 管理员（主人）判定值，`null` 表示非管理员。
    pub is_admin: String,
}

impl BotCtx {
    /// 消费并清空 `event_id`（一次性）。
    pub fn consume_event_id(&self) -> String {
        let mut g = self.event_id.lock().unwrap();
        let v = g.clone();
        g.clear();
        v
    }
}

/// 从词库入参中取回当前上下文。
pub fn ctx_from_inputs(d: &DicInputs) -> Option<Arc<BotCtx>> {
    crate::runtime::ctx_of::<BotCtx>(d)
}

/// 把公共上下文（[`crate::runtime::RunSpec::ctx`]）转回 QQ 的上下文类型。
pub fn ctx_downcast(ctx: &crate::runtime::BotContext) -> Option<Arc<BotCtx>> {
    crate::runtime::ctx_downcast::<BotCtx>(ctx)
}

/// 运行一段「隐式回复词库」并返回其输出（触发词如 `QQ回复`）。
pub fn run_reply_dic(
    ctx: &Arc<BotCtx>,
    path: &str,
    src: &str,
    trigger: &str,
    globals: &[(&str, String)],
) -> String {
    crate::runtime::run_reply_dic(ctx.clone(), path, src, trigger, globals)
}

/// 遍历词库并逐个执行，返回各词库的输出文本（已就绪交给上层送达）。
///
/// QQ 词库侧已自持回复与运行期数据（纯词库实现），故不再需要原生「插件变量通道」，
/// 这里的 `ensure_lib` 传空操作。
pub fn run_dic_files(spec: &RunSpec) -> Vec<String> {
    crate::runtime::run_dic_files(spec, || {})
}

/// 读取某账号目录下 `admin.txt`，判断 userID 是否为主人（返回主人值或 "null"）。
pub fn check_admin(dic_path: &str, user_id: &str) -> String {
    crate::runtime::check_admin(dic_path, user_id)
}

// ===================== 回复标记解析 =====================

const TAG_AT_MSG: &str = "±atMsg=";
const TAG_IMG: &str = "±img=";
const TAG_SEP: &str = "±";

/// 解析回复文本中的 `±atMsg=消息id±` 与 `±img=...±` 标记。
/// 返回 (净化文本, 图片列表, 引用消息 id)。
pub fn strip_reply_tags(s: &str) -> (String, Vec<String>, String) {
    let mut s = s.to_string();
    let mut at_msg_id = String::new();
    loop {
        let Some(i) = s.find(TAG_AT_MSG) else { break };
        let rest = &s[i + TAG_AT_MSG.len()..];
        let Some(j) = rest.find(TAG_SEP) else { break };
        if at_msg_id.is_empty() {
            at_msg_id = rest[..j].to_string();
        }
        s = format!("{}{}", &s[..i], &rest[j + TAG_SEP.len()..]);
    }
    let mut imgs = Vec::new();
    loop {
        let Some(i) = s.find(TAG_IMG) else { break };
        let rest = &s[i + TAG_IMG.len()..];
        let Some(j) = rest.find(TAG_SEP) else { break };
        let src = rest[..j].to_string();
        s = format!("{}{}", &s[..i], &rest[j + TAG_SEP.len()..]);
        if !src.is_empty() {
            imgs.push(src);
        }
    }
    (s.trim().to_string(), imgs, at_msg_id)
}

/// 把 `±img=` 的图片源解析为可发送的字节（data URL / http / 本地文件）。
pub fn resolve_image(src: &str) -> Option<Vec<u8>> {
    let src = src.trim();
    if let Some(rest) = src.strip_prefix("data:") {
        let (_meta, data) = rest.split_once(',')?;
        return base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).ok();
    }
    if src.starts_with("http://") || src.starts_with("https://") {
        let resp = ureq::get(src).call().ok()?;
        let mut buf = Vec::new();
        resp.into_reader().read_to_end(&mut buf).ok()?;
        return Some(buf);
    }
    fs::read(src).ok()
}

// ===================== 艾特 / 消息清洗 =====================

/// 移除开头一个 `@xxx`（频道 `<@!123>` 形式）。
pub fn remove_leading_mention_once(s: &str) -> String {
    if !s.starts_with("<@!") {
        return s.to_string();
    }
    let Some(end) = s.find('>') else {
        return s.to_string();
    };
    if end <= 3 {
        return s.to_string();
    }
    if s[3..end].chars().any(|c| !c.is_ascii_digit()) {
        return s.to_string();
    }
    // 去除开头空白（含 \f）。
    s[end + 1..]
        .trim_start_matches([' ', '\t', '\n', '\x0c', '\r'])
        .to_string()
}

/// 移除开头一个空格。
pub fn remove_leading_space(s: &str) -> String {
    s.strip_prefix(' ').unwrap_or(s).to_string()
}

/// 移除开头的 `/` 或 ` /`。
pub fn remove_leading_slash(s: &str) -> String {
    let s = remove_leading_space(s);
    s.strip_prefix('/').unwrap_or(&s).to_string()
}

/// 移除开头连续的 `@用户名`。
pub fn remove_leading_at_mentions(s: &str) -> String {
    const WS: &[char] = &[' ', '\t', '\n', '\x0c', '\r'];
    let mut s = s.to_string();
    loop {
        if !s.starts_with('@') {
            return s;
        }
        let mut chars = s.chars();
        let _ = chars.next();
        match chars.next() {
            None => return s,
            Some(c) if WS.contains(&c) => return s,
            _ => {}
        }
        match s.find(WS) {
            None => return String::new(),
            Some(i) => s = s[i..].trim_start_matches(WS).to_string(),
        }
    }
}

/// 将消息中的 `<@ID>` 替换为 `@用户名`，并返回 (消息, ID 列表, 用户名列表)。
pub fn convert_at_with_mentions(
    s: &str,
    mentions: &[(String, String)],
) -> (String, Vec<String>, Vec<String>) {
    let mut ids = Vec::new();
    let mut names = Vec::new();
    if mentions.is_empty() {
        return (s.to_string(), ids, names);
    }
    let re = regex::Regex::new(r"<@([^>]+)>").unwrap();
    let out = re
        .replace_all(s, |caps: &regex::Captures| {
            let id = &caps[1];
            if let Some((_, name)) = mentions.iter().find(|(mid, _)| mid == id) {
                ids.push(id.to_string());
                names.push(name.clone());
                format!("@{}", name)
            } else {
                caps[0].to_string()
            }
        })
        .to_string();
    (out, ids, names)
}
