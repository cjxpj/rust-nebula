//! 机器人运行时公共设施：连接状态表、沙箱、上下文注册表、遍历词库执行、账号目录辅助。
//!
//! 平台相关的东西只有两处，均由插件在调用时传入 / 自行封装：
//!   - `platform`：运行期注册表里的平台名（`qq` / `napcat` …）；
//!   - `BotContext`：各插件自己的**消息上下文类型**（`BotCtx`），此处只按 `Any` 存取。

use std::any::Any;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::{InjectableFunc, NasFunc};
use nebula_engine::value::Value;
use nebula_engine::{dic_run_timeout, NebulaDic};

/// 一条消息的上下文：各插件自己的上下文类型（`BotCtx`），此处不关心其具体字段。
pub type BotContext = Arc<dyn Any + Send + Sync>;

// ===================== 连接 / 调试状态 =====================

/// 一个账号的连接状态，供面板 `*_status` 查询。
#[derive(Clone, Debug, Default)]
pub struct ConnStatus {
    /// 是否已建立可用连接。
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

/// 读取某账号的状态副本。
pub fn get_status(key: &str) -> ConnStatus {
    status_registry()
        .lock()
        .unwrap()
        .get(key)
        .cloned()
        .unwrap_or_default()
}

/// 设置连接状态，并同步到运行期注册表（面板可见）。
pub fn status_set_connected(platform: &str, key: &str, connected: bool) {
    status_registry()
        .lock()
        .unwrap()
        .entry(key.to_string())
        .or_default()
        .connected = connected;
    nebula_engine::runtime_bus::set_bot_status(platform, key, connected, "", "", "");
}

/// 同步机器人自身信息（昵称/头像）到运行期注册表，供控制面板展示。
pub fn status_set_bot_info(platform: &str, key: &str, nickname: &str, avatar: &str) {
    if nickname.is_empty() && avatar.is_empty() {
        return;
    }
    nebula_engine::runtime_bus::set_bot_status(platform, key, true, nickname, avatar, "");
}

/// 标记收到一条事件（更新最近事件时间与计数），并同步在线状态。
pub fn status_mark_event(platform: &str, key: &str) {
    let mut g = status_registry().lock().unwrap();
    let e = g.entry(key.to_string()).or_default();
    e.last_event_ms = now_ms();
    e.events += 1;
    e.connected = true;
    drop(g);
    nebula_engine::runtime_bus::set_bot_status(platform, key, true, "", "", "");
}

/// 记录一条错误（更新最近错误与其时间），并同步到运行期注册表。
pub fn status_mark_error(platform: &str, key: &str, err: &str) {
    let online = {
        let mut g = status_registry().lock().unwrap();
        let e = g.entry(key.to_string()).or_default();
        e.last_error = err.to_string();
        e.last_error_ms = now_ms();
        e.connected
    };
    nebula_engine::runtime_bus::set_bot_status(platform, key, online, "", "", err);
}

/// 复位某账号的状态（重载/停止时调用）。
pub fn status_reset(key: &str) {
    status_registry().lock().unwrap().remove(key);
}

/// 该账号是否有已建立的连接。
pub fn status_connected(key: &str) -> bool {
    status_registry()
        .lock()
        .unwrap()
        .get(key)
        .map(|s| s.connected)
        .unwrap_or(false)
}

// ===================== 沙箱 =====================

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

/// 按状态键取（或首次创建）沙箱实例。
pub fn sandbox_for(key: &str) -> Arc<Sandbox> {
    fn registry() -> &'static Mutex<HashMap<String, Arc<Sandbox>>> {
        static R: OnceLock<Mutex<HashMap<String, Arc<Sandbox>>>> = OnceLock::new();
        R.get_or_init(|| Mutex::new(HashMap::new()))
    }
    if let Some(s) = registry().lock().unwrap().get(key) {
        return s.clone();
    }
    let s = Sandbox::new();
    registry()
        .lock()
        .unwrap()
        .insert(key.to_string(), s.clone());
    s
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

// ===================== 上下文注册表 =====================

/// 上下文存放于词库全局变量表的原始键名（前后带下划线，须用 `set_raw`/`get_raw` 绕过线程变量路由）。
pub const CTX_KEY: &str = "_nebula_bot_ctx_";

fn ctx_registry() -> &'static Mutex<HashMap<u64, BotContext>> {
    static R: OnceLock<Mutex<HashMap<u64, BotContext>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ctx_seq() -> &'static AtomicU64 {
    static S: OnceLock<AtomicU64> = OnceLock::new();
    S.get_or_init(|| AtomicU64::new(1))
}

/// 登记上下文，返回其唯一 ID。
pub fn register_ctx(ctx: BotContext) -> u64 {
    let id = ctx_seq().fetch_add(1, Ordering::Relaxed);
    ctx_registry().lock().unwrap().insert(id, ctx);
    id
}

/// 注销上下文。
pub fn unregister_ctx(id: u64) {
    ctx_registry().lock().unwrap().remove(&id);
}

/// 从词库入参中取回当前上下文（未登记 / 类型不符时为 `None`）。
pub fn ctx_from_inputs(d: &DicInputs) -> Option<BotContext> {
    let v = d.v.g.get_raw(CTX_KEY)?;
    let id = match v {
        Value::Str(s) => Some(s.parse::<u64>().ok()?),
        Value::Int(n) => Some(n as u64),
        _ => None,
    }?;
    ctx_registry().lock().unwrap().get(&id).cloned()
}

/// 把公共上下文（`Any`）转回插件自己的上下文类型（类型不符时为 `None`）。
pub fn ctx_downcast<T: Any + Send + Sync>(ctx: &BotContext) -> Option<Arc<T>> {
    ctx.clone().downcast::<T>().ok()
}

/// 从词库入参中取回当前上下文，并转成插件自己的上下文类型。
pub fn ctx_of<T: Any + Send + Sync>(d: &DicInputs) -> Option<Arc<T>> {
    ctx_from_inputs(d).and_then(|c| ctx_downcast::<T>(&c))
}

/// 读取机器人**库入口**（`main.n`）与内容（`(路径, 内容)`），供原生按触发词执行库里的编排词库。
///
/// 机器人库由库加载器（`nebula-plugin-dic-loader`）提供：优先读**已释放到磁盘**的库入口
/// `<应用数据目录>/package/<库名>/main.n`（返回真实绝对路径，库内相对引入照常按磁盘解析）；
/// 未释放时回退引擎「资源词库」注册表里的库词库，路径取 `pkg/<库名>/main.n`
/// （其相对引入同样由注册表命中）。库不存在时为 `None`。
pub fn lib_entry(lib: &str) -> Option<(String, String)> {
    let p = nebula_engine::layout::app_dir_path()
        .join(nebula_engine::layout::PACKAGE_DIR_NAME)
        .join(lib)
        .join("main.n");
    if let Ok(s) = fs::read_to_string(&p) {
        return Some((p.to_string_lossy().into_owned(), s));
    }
    let key = format!("pkg/{}/main.n", lib);
    nebula_engine::imports::resource_dic(&key).map(|s| (key, s))
}

/// 运行一段「隐式回复词库」并返回其输出。
///
/// 隐式回复（词库正文输出的文本 / 图片）不由原生直接发往平台，而是转交插件库入口
/// （`<应用数据目录>/package/<库名>/main.n` 里的触发词，词库用插件库 `lib/**` 的类发送）；
/// 入口路径由 [`lib_entry`] 给出。这里把 `ctx` 临时登记，供词库经「插件变量通道」读取运行期数据，
/// 执行完即注销。
pub fn run_reply_dic(
    ctx: BotContext,
    path: &str,
    src: &str,
    trigger: &str,
    globals: &[(&str, String)],
) -> String {
    let id = register_ctx(ctx);
    let dic = NebulaDic::from_text(path, src);
    dic.val.g.set_raw(CTX_KEY, Value::Str(id.to_string()));
    for (k, v) in globals {
        dic.val.g.set(k, Value::Str(v.clone()));
    }
    let out = nebula_engine::dic_run(&dic, trigger);
    unregister_ctx(id);
    out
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
    pub ctx: BotContext,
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
        .map(|p| DicSource {
            path: p,
            real: None,
        })
        .collect();
    if !single_file {
        for (virtual_path, real) in nebula_engine::runtime_bus::extra_dics(dic_root) {
            out.push(DicSource {
                path: virtual_path,
                real: Some(real),
            });
        }
    }
    out
}

/// 遍历词库并逐个执行，返回各词库的输出文本（已就绪交给上层送达）。
///
/// `ensure_lib` 由插件传入：确保本插件的插件库（`assets/lib/**`）已预编译并登记为
/// 「自动引入库」、以及本插件「插件变量通道」提供者已注册（幂等，插件 `init` 已做过一次）。
pub fn run_dic_files(spec: &RunSpec, ensure_lib: fn()) -> Vec<String> {
    ensure_lib();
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
            nebula_engine::log_plugin("bot-common", &format!("注入函数「{}」失败: {}", name, e));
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
                nebula_engine::log_plugin("bot-common", "调用：延迟回调触发时词库句柄尚未就绪");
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
        nebula_engine::log_plugin("bot-common", &format!("注入「调用」失败: {}", e));
    }
    holder
}

// ===================== 账号目录辅助 =====================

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
/// 注意配合 `ensure_groups_file` 兜底创建，避免「文件缺失即拦截」把默认配置的群消息误挡。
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
        nebula_engine::log_plugin("bot-common", &format!("写入 groups.txt 失败: {}", e));
    }
}
