//! 机器人运行时公共设施：消息上下文、沙箱捕获、遍历词库执行、回复标记解析、艾特处理。

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::{InjectableFunc, NasFunc};
use nebula_engine::value::Value;
use nebula_engine::{dic_run_timeout, NebulaDic};

use crate::napcat::client::NapCatBot;
use crate::qq::client::QqBot;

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

// ===================== 连接 / 调试状态 =====================

/// 一个账号（或平台）的连接状态，供面板 `qq_status` / `napcat_status` 查询。
#[derive(Clone, Debug, Default)]
pub struct ConnStatus {
    /// 是否已建立可用连接（QQ：收到 READY/RESUMED；NapCat：正向/反向 WS 已连接）。
    pub connected: bool,
    /// 最近一次收到事件的 Unix 毫秒时间（0 表示尚未收到）。
    pub last_event_ms: i64,
    /// 累计收到的事件数。
    pub events: u64,
    /// 最近一次错误信息（空表示无）。
    pub last_error: String,
    /// 最近一次错误的 Unix 毫秒时间（0 表示无）。
    pub last_error_ms: i64,
}

/// 当前 Unix 毫秒时间。
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn status_registry() -> &'static Mutex<HashMap<String, ConnStatus>> {
    static R: OnceLock<Mutex<HashMap<String, ConnStatus>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 状态键（QQ 节名 / `NapCat`）→ 运行期注册表的 platform 取值。
///
/// QQ 账号的节名为 `QQ`、`QQ2`…，NapCat 固定用 `NapCat`，故据此判定平台。
pub fn status_platform(key: &str) -> &'static str {
    if key == "NapCat" {
        "napcat"
    } else {
        "qq"
    }
}

/// 读取某账号/平台的状态副本。
pub fn status_get(key: &str) -> ConnStatus {
    status_registry().lock().unwrap().get(key).cloned().unwrap_or_default()
}

/// 设置连接状态，并同步到运行期注册表（面板可见）。
pub fn status_set_connected(key: &str, connected: bool) {
    status_registry().lock().unwrap().entry(key.to_string()).or_default().connected = connected;
    nebula_engine::runtime_bus::set_bot_status(status_platform(key), key, connected, "", "", "");
}

/// 同步机器人自身信息（昵称/头像）到运行期注册表，供控制面板展示。
pub fn status_set_bot_info(key: &str, nickname: &str, avatar: &str) {
    if nickname.is_empty() && avatar.is_empty() {
        return;
    }
    nebula_engine::runtime_bus::set_bot_status(status_platform(key), key, true, nickname, avatar, "");
}

/// 标记收到一条事件（更新最近事件时间与计数），并同步在线状态。
pub fn status_mark_event(key: &str) {
    let mut g = status_registry().lock().unwrap();
    let e = g.entry(key.to_string()).or_default();
    e.last_event_ms = now_ms();
    e.events += 1;
    e.connected = true;
    drop(g);
    nebula_engine::runtime_bus::set_bot_status(status_platform(key), key, true, "", "", "");
}

/// 记录一条错误（更新最近错误与其时间），并同步到运行期注册表。
pub fn status_mark_error(key: &str, err: &str) {
    let online = {
        let mut g = status_registry().lock().unwrap();
        let e = g.entry(key.to_string()).or_default();
        e.last_error = err.to_string();
        e.last_error_ms = now_ms();
        e.connected
    };
    nebula_engine::runtime_bus::set_bot_status(status_platform(key), key, online, "", "", err);
}

/// 复位某账号/平台的状态（重载/停止时调用）。
pub fn status_reset(key: &str) {
    status_registry().lock().unwrap().remove(key);
}

/// 该账号是否有已建立的连接。
pub fn status_connected(key: &str) -> bool {
    status_registry().lock().unwrap().get(key).map(|s| s.connected).unwrap_or(false)
}


/// 机器人平台。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Qq,
    NapCat,
}

/// 沙箱捕获到的一条机器人将要发送的消息。
#[derive(Clone, Debug)]
pub struct SandboxMessage {
    /// text / markdown / image / video / voice / media
    pub kind: String,
    pub content: String,
    pub msg_id: String,
}

/// 沙箱消息捕获器。
#[derive(Default)]
pub struct Sandbox {
    messages: Mutex<Vec<SandboxMessage>>,
    last_add: Mutex<Option<std::time::Instant>>,
}

impl Sandbox {
    pub fn new() -> Arc<Sandbox> {
        Arc::new(Sandbox::default())
    }

    pub fn add(&self, kind: &str, content: impl Into<String>, msg_id: impl Into<String>) {
        let mut m = self.messages.lock().unwrap();
        m.push(SandboxMessage {
            kind: kind.to_string(),
            content: content.into(),
            msg_id: msg_id.into(),
        });
        *self.last_add.lock().unwrap() = Some(std::time::Instant::now());
    }

    pub fn list(&self) -> Vec<SandboxMessage> {
        self.messages.lock().unwrap().clone()
    }

    /// 清空已捕获消息（沙箱每次运行前调用）。
    pub fn clear(&self) {
        self.messages.lock().unwrap().clear();
    }

    pub fn last_add(&self) -> Option<std::time::Instant> {
        *self.last_add.lock().unwrap()
    }
}

/// 等待沙箱异步发送结束：
/// 以「连续 `quiet_gap` 无新捕获」判定发送结束；从未捕获过任何消息时最多等 `no_reply_wait`；
/// 整体上限 `max_wait`（防止 `$调用 5000$` 之类的长延迟拖死面板接口）。
pub fn wait_sandbox_messages(sandbox: &Sandbox) {
    use std::time::{Duration, Instant};
    const POLL: Duration = Duration::from_millis(50);
    const QUIET_GAP: Duration = Duration::from_millis(400);
    const NO_REPLY_WAIT: Duration = Duration::from_millis(1000);
    const MAX_WAIT: Duration = Duration::from_millis(5000);
    let start = Instant::now();
    loop {
        std::thread::sleep(POLL);
        let now = Instant::now();
        match sandbox.last_add() {
            None if now.duration_since(start) >= NO_REPLY_WAIT => return,
            Some(t) if now.duration_since(t) >= QUIET_GAP => return,
            _ => {}
        }
        if now.duration_since(start) >= MAX_WAIT {
            return;
        }
    }
}

/// 一条机器人消息的上下文，供注入词库的原生函数读取。
///
/// 不同消息并发执行时各自持有独立上下文，
/// 词库函数从 `DicInputs` 的全局变量表取到当前上下文（见 `ctx_from_inputs`）。
pub struct BotCtx {
    pub platform: Platform,
    /// QQ 客户端（平台为 Qq 时非空）。
    pub qq: Option<Arc<QqBot>>,
    /// NapCat 客户端（平台为 NapCat 时非空）。
    pub napcat: Option<Arc<NapCatBot>>,
    /// 沙箱捕获（非空时发送动作被拦截，不真正发往平台）。
    pub sandbox: Option<Arc<Sandbox>>,
    pub bot_key: String,
    pub app_id: String,
    /// `robot` 变量值（QQ union_openid / NapCat self_id）。
    pub robot: String,
    pub source: String,
    /// 群号（QQ group_openid / NapCat group_id）。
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

// ===================== 上下文注册表 =====================

/// 上下文存放于词库全局变量表的原始键名（前后带下划线，须用 `set_raw`/`get_raw` 绕过线程变量路由）。
pub const CTX_KEY: &str = "_nebula_bot_ctx_";

fn ctx_registry() -> &'static Mutex<HashMap<u64, Arc<BotCtx>>> {
    static R: OnceLock<Mutex<HashMap<u64, Arc<BotCtx>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ctx_seq() -> &'static AtomicU64 {
    static S: OnceLock<AtomicU64> = OnceLock::new();
    S.get_or_init(|| AtomicU64::new(1))
}

/// 登记上下文，返回其唯一 ID。
pub fn register_ctx(ctx: Arc<BotCtx>) -> u64 {
    let id = ctx_seq().fetch_add(1, Ordering::Relaxed);
    ctx_registry().lock().unwrap().insert(id, ctx);
    id
}

/// 注销上下文。
pub fn unregister_ctx(id: u64) {
    ctx_registry().lock().unwrap().remove(&id);
}

/// 从词库入参中取回当前上下文。
pub fn ctx_from_inputs(d: &DicInputs) -> Option<Arc<BotCtx>> {
    let v = d.v.g.get_raw(CTX_KEY)?;
    let id = match v {
        Value::Str(s) => Some(s.parse::<u64>().ok()?),
        Value::Int(n) => Some(n as u64),
        _ => None,
    }?;
    ctx_registry().lock().unwrap().get(&id).cloned()
}

/// 便捷构造一个原生函数（`NasFunc`）。
pub fn nas<F>(f: F) -> NasFunc
where
    F: Fn(&mut DicInputs) -> Result<Value, nebula_engine::error::EngineError> + Send + Sync + 'static,
{
    Arc::new(f)
}

/// 将带 L 的注入函数表转为引擎可直接接收的 `NasFunc` 表
/// （L 的参数个数校验内联到函数调用前）。
pub fn to_nas_map(funcs: HashMap<String, InjectableFunc>) -> HashMap<String, NasFunc> {
    funcs.into_iter().map(|(k, v)| (k, v.into_nas())).collect()
}

// ===================== 遍历词库执行 =====================

/// 延迟回调结果（`$调用 延迟毫秒 触发词$`）的送达方式。入参为已把 `\\r` 还原为换行的文本。
/// 供异步回调复用，与本次执行的送达方式一致。
pub type AsyncDeliver = Arc<dyn Fn(&str) + Send + Sync>;

/// 一次「遍历词库并执行」的配置。
pub struct RunSpec {
    /// 账号目录（非单文件模式）或单个词库路径（单文件模式）。
    pub dic_path: String,
    /// 账号词库根（`词库` 配置值），用于查找宿主下发的外部词库。
    pub dic_root: String,
    pub single_file: bool,
    /// 注入词库的全局变量。
    pub globals: Vec<(String, String)>,
    /// 触发词。
    pub trigger: String,
    /// 事件（`Some` 时按 `[事件]触发词` 执行，忽略 `trigger`）。
    pub event: Option<(String, String)>,
    /// 当前上下文。
    pub ctx: Arc<BotCtx>,
    /// 注入的原生函数（各平台回复函数，含 L 参数规则）。
    pub funcs: HashMap<String, InjectableFunc>,
    /// 执行超时（毫秒，0 表示不限）。
    pub timeout_ms: u64,
    /// 是否注入 `$调用 延迟毫秒 触发词$` 延迟回调。
    pub async_call: bool,
    /// 延迟回调结果的送达方式；`None` 时回调结果被丢弃。
    pub async_deliver: Option<AsyncDeliver>,
}

/// 列出账号目录下全部 `.n` 词库；单文件模式返回该文件本身。
pub fn list_dic_files(dic_path: &str, single_file: bool) -> Vec<String> {
    if single_file {
        if Path::new(dic_path).is_file() {
            return vec![dic_path.to_string()];
        }
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dic_path) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("n") {
                out.push(p.to_string_lossy().to_string());
            }
        }
    }
    out.sort();
    out
}

/// 一个待执行词库来源：`path` 为执行路径（账号布局内），`real` 非空表示内容取自该真实路径
/// （外部词库，位于账号目录之外）。
pub struct DicSource {
    pub path: String,
    pub real: Option<String>,
}

/// 汇总待执行词库来源：单文件模式只含该文件；否则列出目录下全部 `.n`，
/// 并追加该机器人已注册的外部词库（执行路径为 `virtual`，内容取自 `real`）。
pub fn list_sources(dic_path: &str, single_file: bool, dic_root: &str) -> Vec<DicSource> {
    let mut out: Vec<DicSource> = list_dic_files(dic_path, single_file)
        .into_iter()
        .map(|p| DicSource { path: p, real: None })
        .collect();
    if !single_file {
        for (virtual_path, real) in nebula_engine::runtime_bus::extra_dics(dic_root) {
            out.push(DicSource { path: virtual_path, real: Some(real) });
        }
    }
    out
}

/// 遍历词库并逐个执行，返回各词库的输出文本（已就绪交给上层送达）。
pub fn run_dic_files(spec: &RunSpec) -> Vec<String> {
    let sources = list_sources(&spec.dic_path, spec.single_file, &spec.dic_root);
    let ctx_id = register_ctx(spec.ctx.clone());
    let mut outs = Vec::new();
    for s in sources {
        let read_path = s.real.as_deref().unwrap_or(&s.path);
        let text = match fs::read_to_string(read_path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let out = run_one(&s.path, &text, spec, ctx_id);
        if !out.is_empty() {
            outs.push(out);
        }
    }
    unregister_ctx(ctx_id);
    outs
}

fn run_one(path: &str, text: &str, spec: &RunSpec, ctx_id: u64) -> String {
    let mut nd = NebulaDic::from_text(path, text);
    // 注入全局变量（含上下文 ID）。
    nd.val.g.set_raw(CTX_KEY, Value::Str(ctx_id.to_string()));
    for (k, v) in &spec.globals {
        nd.val.g.set(k, Value::Str(v.clone()));
    }
    // 注入原生函数（仅本词库实例可见，避免不同平台函数名冲突）；
    // 带参数上限的函数把参数个数校验内联到调用前。注入须在包进 Arc 之前完成。
    for (name, f) in &spec.funcs {
        if let Err(e) =
            nebula_engine::runner::inject_func(&mut nd, name, f.l, f.unlimited, f.f.clone())
        {
            log(&format!("注入函数「{}」失败: {}", name, e));
        }
    }
    // 注入「调用」延迟回调（`$调用 延迟毫秒 触发词$`）。
    // 词库尚在构建时无法取得自身句柄，用 OnceLock 回填；回调执行时句柄必已就绪。
    let holder = if spec.async_call {
        Some(inject_async_call(&mut nd, spec.async_deliver.clone()))
    } else {
        None
    };
    let nd = Arc::new(nd);
    if let Some(h) = holder {
        let _ = h.set(nd.clone());
    }
    match &spec.event {
        Some((event, event_msg)) => nebula_engine::runner::dic_run_event(&nd, event, event_msg),
        None => {
            let outcome = dic_run_timeout(&nd, &spec.trigger, spec.timeout_ms);
            if outcome.timed_out {
                String::new()
            } else {
                outcome.output
            }
        }
    }
}

/// 注入 `$调用 延迟毫秒 触发词…$` 延迟回调：
/// 异步等待 `参数1` 毫秒后，以
/// `[内部]参数2起（空格拼接）` 执行，结果经 `deliver` 回发平台。
/// 返回用于回填词库句柄的 `OnceLock`（必须在 `Arc::new` 之后 `set`）。
fn inject_async_call(
    nd: &mut NebulaDic,
    deliver: Option<AsyncDeliver>,
) -> Arc<OnceLock<Arc<NebulaDic>>> {
    let holder: Arc<OnceLock<Arc<NebulaDic>>> = Arc::new(OnceLock::new());
    let h = holder.clone();
    let f: NasFunc = Arc::new(move |d: &mut DicInputs| {
        // 延迟毫秒数：参数 1。
        let delay = d.int(1).max(0) as u64;
        // 触发词：参数 2 起以空格连接。
        let trigger = d.inputs.string_after(2);
        let h = h.clone();
        let deliver = deliver.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            let Some(dic) = h.get() else {
                log("调用：延迟回调触发时词库句柄尚未就绪");
                return;
            };
            // `[内部]触发词` 执行。
            let out = nebula_engine::runner::dic_run_private(dic.as_ref(), &trigger);
            let msg = out.replace("\\r", "\n");
            if let Some(deliver) = deliver {
                deliver(&msg);
            }
        });
        Ok(Value::Str(String::new()))
    });
    // 无上限（对应旧 `2..`）：至少「延迟毫秒」+「触发词」两个参数。
    if let Err(e) = nebula_engine::runner::inject_func(nd, "调用", 2, true, f) {
        log(&format!("注入「调用」失败: {}", e));
    }
    holder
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
    let Some(end) = s.find('>') else { return s.to_string() };
    if end <= 3 {
        return s.to_string();
    }
    if s[3..end].chars().any(|c| !c.is_ascii_digit()) {
        return s.to_string();
    }
    // 去除开头空白（含 \f）。
    s[end + 1..].trim_start_matches([' ', '\t', '\n', '\x0c', '\r']).to_string()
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

/// NapCat 实体解码（`&amp;` → `&`）。
pub fn de_msg(msg: &str) -> String {
    msg.replace("&amp;", "&")
}

/// 将消息中的 `<@ID>` 替换为 `@用户名`，并返回 (消息, ID 列表, 用户名列表)。
pub fn convert_at_with_mentions(s: &str, mentions: &[(String, String)]) -> (String, Vec<String>, Vec<String>) {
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

/// 读取某账号目录下 `admin.txt`，判断 userID 是否为主人（返回主人值或 "null"）。
pub fn check_admin(dic_path: &str, user_id: &str) -> String {
    let p = Path::new(dic_path).join("admin.txt");
    if let Ok(list) = fs::read_to_string(&p) {
        for s in list.split(',') {
            if s.trim() == user_id {
                return s.trim().to_string();
            }
        }
    }
    "null".to_string()
}

/// 读取某账号目录下 `groups.txt`，判断群号是否在允许列表。
///
/// 文件缺失（读取失败）即拦截；
/// 内容恰为 `all` 放行全部；否则按 `,` 分割，逐个 trim 后与群号做数值比较，命中才放行。
/// 注意配置层保证首次初始化时写入默认 `all`，故这里配合 `ensure_groups_file`
/// 兜底创建，避免「文件缺失即拦截」把默认配置的群消息误挡。
pub fn group_allowed(dic_path: &str, group_id: &str) -> bool {
    let p = Path::new(dic_path).join("groups.txt");
    let Ok(raw) = fs::read_to_string(&p) else {
        return false;
    };
    // 按行读取后以 \n 拼接、去掉末尾换行。
    let data = raw.lines().collect::<Vec<_>>().join("\n");
    if data == "all" {
        return true;
    }
    let want: Option<i64> = group_id.trim().parse().ok();
    data.split(',').any(|s| {
        let t = s.trim();
        if t == group_id {
            return true;
        }
        matches!((t.parse::<i64>().ok(), want), (Some(a), Some(b)) if a == b)
    })
}

/// 兜底保证账号目录下存在 `groups.txt`（缺失时写入默认 `all`）。
///
/// NapCat 的群白名单默认 `all`（允许所有群）。
/// 目录不存在时不做任何事（此时也不会收到消息）；写入失败仅记日志，不 panic。
pub fn ensure_groups_file(dic_path: &str) {
    if dic_path.trim().is_empty() {
        return;
    }
    let dir = Path::new(dic_path);
    if !dir.is_dir() {
        return;
    }
    let p = dir.join("groups.txt");
    if p.exists() {
        return;
    }
    if let Err(e) = fs::write(&p, "all") {
        log(&format!("写入 groups.txt 失败: {}", e));
    }
}

/// 首次初始化机器人词库目录：当 `<词库>` 目录尚不存在时，写入默认词库与主人文件。
///
///   - `<词库>/<词库目录名>/dic.n` ← 内嵌模板（QQ → `dic/QQBot.n`，NapCat → `dic/NapCatBot.n`）
///   - `<词库>/admin.txt` ← 空（主人列表，逗号分隔）
///
/// 目录已存在时不做任何事（不覆盖用户词库）；群白名单由 `ensure_groups_file` 另行兜底。
pub fn ensure_bot_dic(dic_path: &str, template_rel: &str) {
    if dic_path.trim().is_empty() || Path::new(dic_path).is_dir() {
        return;
    }
    let dic_dir = Path::new(dic_path).join(nebula_engine::layout::bot_dic_dir_name());
    if let Err(e) = fs::create_dir_all(&dic_dir) {
        log(&format!("创建机器人词库目录失败: {}", e));
        return;
    }
    // 内容优先取自引擎「资源词库」注册表（机器人库全部用词库实现，见 `assets::register_resource_dics`），
    // 未注册时回退插件内嵌资源。
    let name = template_rel.rsplit('/').next().unwrap_or(template_rel);
    let data: Option<Vec<u8>> = nebula_engine::imports::resource_dic(name)
        .map(String::into_bytes)
        .or_else(|| crate::assets::template(template_rel).map(|b| b.to_vec()));
    match data {
        Some(data) => {
            if let Err(e) = fs::write(dic_dir.join("dic.n"), data) {
                log(&format!("写入默认词库失败: {}", e));
            }
        }
        None => log(&format!("资源词库缺失: {}", template_rel)),
    }
    let _ = fs::write(Path::new(dic_path).join("admin.txt"), "");
}
