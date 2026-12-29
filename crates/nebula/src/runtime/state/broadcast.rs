//! 全局广播函数：`[广播函数]名称` 注册后，`广播 $名称 数据$` 异步调用全部同名函数。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::runtime::dict::runner::NebulaDic;
use crate::runtime::core::value::Value;

/// 启动广播名：`start.n` 用它把服务器对象发给各库，各库在这期间编译词库、注册路由。
const STARTUP_BROADCAST: &str = "服务器启动";

/// 启动广播里仍在执行的处理器数。
///
/// 处理器各自起线程、要先把词库编译完才注册路由（大库首次编译要数秒），
/// 这段时间服务器已经在监听，先打开 WebUI 的请求会全部落到 404。
/// HTTP 侧据此在启动期等待路由注册完成（见 `httpd::wait_startup_route`）。
static STARTUP_INFLIGHT: AtomicUsize = AtomicUsize::new(0);

/// 启动窗口：从执行启动词库 `main` 开始，到启动广播的处理器全部结束。
/// 服务器在 `main` 里就监听，此时路由一条都还没注册，所以要先把窗口前移到执行前。
static STARTUP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 启动词库的 `main` 是否已执行完：用来区分「广播还没开始」与「广播已经结束」。
static STARTUP_MAIN_DONE: AtomicBool = AtomicBool::new(false);

/// 启动等待窗口上限：HTTP 侧为「等待路由注册」最多阻塞这么久。
/// 全局变量 `STARTUP_ROUTE_WAIT_MS` 可覆盖，便于按部署环境或测试调整。
pub fn startup_route_wait() -> Duration {
    Duration::from_millis(crate::host::settings::startup_route_wait_ms())
}

/// 进入启动窗口的时刻。等待窗口按它全局收口，而不是每个请求各自重新计时。
///
/// 启动广播允许常驻处理器（目录监视、长连接、终端监听等），它们可能永远不返回，
/// `startup_pending()` 会一直为真；若每个请求都从自己到达时数 10 秒，
/// 未注册路由的路径（例如由路由函数兜底的站点首页）就会每次访问都卡满 10 秒。
static STARTUP_START: Mutex<Option<Instant>> = Mutex::new(None);

fn is_startup(name: &str) -> bool {
    name.trim() == STARTUP_BROADCAST
}

/// 进入启动窗口：执行启动词库前调用。
pub fn begin_startup_phase() {
    *STARTUP_START.lock().unwrap() = Some(Instant::now());
    STARTUP_MAIN_DONE.store(false, Ordering::Release);
    STARTUP_ACTIVE.store(true, Ordering::Release);
}

/// 启动等待的全局截止时间；未进入启动窗口时返回 None（无需等待）。
pub fn startup_wait_deadline() -> Option<Instant> {
    STARTUP_START
        .lock()
        .unwrap()
        .map(|start| start + startup_route_wait())
}

/// 离开启动窗口：启动词库的 `main` 执行完时调用；启动广播还在跑就等它自己结束。
pub fn end_startup_phase() {
    STARTUP_MAIN_DONE.store(true, Ordering::Release);
    if STARTUP_INFLIGHT.load(Ordering::Acquire) == 0 {
        STARTUP_ACTIVE.store(false, Ordering::Release);
    }
}

/// 启动是否仍在进行（启动词库 / 各库注册路由尚未完成）。
pub fn startup_pending() -> bool {
    STARTUP_ACTIVE.load(Ordering::Acquire) || STARTUP_INFLIGHT.load(Ordering::Acquire) > 0
}

/// 归还一个在途计数：饱和减，异常路径下也不会减成负数、让进程一直停在「启动中」。
fn leave_startup() {
    let mut n = STARTUP_INFLIGHT.load(Ordering::Acquire);
    while n > 0 {
        match STARTUP_INFLIGHT.compare_exchange_weak(n, n - 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                if n == 1 && STARTUP_MAIN_DONE.load(Ordering::Acquire) {
                    STARTUP_ACTIVE.store(false, Ordering::Release);
                }
                return;
            }
            Err(cur) => n = cur,
        }
    }
}

static OWNER_INFLIGHT: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

fn owner_inflight() -> &'static Mutex<HashMap<String, usize>> {
    OWNER_INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn owner_add(owner: &str, delta: isize) {
    let mut m = owner_inflight().lock().unwrap_or_else(|e| e.into_inner());
    let cur = m.get(owner).copied().unwrap_or(0);
    let next = if delta >= 0 {
        cur.saturating_add(delta as usize)
    } else {
        cur.saturating_sub(delta.unsigned_abs())
    };
    if next == 0 {
        m.remove(owner);
    } else {
        m.insert(owner.to_string(), next);
    }
}

/// 指定库的启动广播处理器是否仍在执行。
pub fn owner_startup_pending(owner: &str) -> bool {
    owner_inflight()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(owner)
        .copied()
        .unwrap_or(0)
        > 0
}

/// 等待指定库的启动广播处理器全部结束（用于保证管理面板路由注册优先完成）。
pub fn wait_startup_owner(owner: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while owner_startup_pending(owner) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// 处理器退出（含提前返回 / panic）时归还启动广播的在途计数。
struct StartupGuard {
    owner: Option<String>,
}

impl Drop for StartupGuard {
    fn drop(&mut self) {
        leave_startup();
        if let Some(owner) = &self.owner {
            owner_add(owner, -1);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Handler {
    name: String,
    file: String,
    trigger: String,
    owner: Option<String>,
}

#[derive(Default)]
struct BroadcastState {
    handlers: Vec<Handler>,
    /// 启动广播是否已派发过；派发后运行期引入的库注册 `服务器启动` 时补发一次。
    startup_emitted: bool,
    /// 最近一次启动广播的参数（服务器对象），供补发使用。
    startup_payload: Option<Value>,
}

static STATE: OnceLock<Mutex<BroadcastState>> = OnceLock::new();

fn state() -> &'static Mutex<BroadcastState> {
    STATE.get_or_init(|| Mutex::new(BroadcastState::default()))
}

/// 注销某个库登记的全部广播函数（运行期卸载库用）。
///
/// 只移除注册表里的处理器，不打断已经在执行的业务线程：那些线程持有快照，
/// 会正常跑完并自行归还启动在途计数。与 `unregister_owner` 等清理原语配套，
/// 让库关闭后不再被后续广播触发。
pub fn unregister_owner(owner: &str) {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.handlers.retain(|h| h.owner.as_deref() != Some(owner));
}

/// 清空注册表（启动词库重新执行前调用，避免旧进程状态残留）。
pub fn clear() {
    let mut st = state().lock().unwrap();
    st.handlers.clear();
    st.startup_emitted = false;
    st.startup_payload = None;
    drop(st);
    // 启动窗口随新的启动词库重置；上一轮还在跑的处理线程仍计入在途，不会提前结束窗口。
    *STARTUP_START.lock().unwrap() = None;
    STARTUP_ACTIVE.store(false, Ordering::Release);
    STARTUP_MAIN_DONE.store(false, Ordering::Release);
    owner_inflight().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// 派发单个广播处理器：启动广播先计入在途，线程启动失败时归还名额。
fn spawn_handler(h: Handler, data: Value) {
    let startup = is_startup(&h.name);
    let owner = h.owner.clone();
    if startup {
        STARTUP_INFLIGHT.fetch_add(1, Ordering::AcqRel);
        if let Some(o) = &owner {
            owner_add(o, 1);
        }
    }
    let name = h.name.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("nebula-broadcast-{}", name))
        .spawn(move || run_handler(h, data));
    if spawned.is_err() && startup {
        leave_startup();
        if let Some(o) = &owner {
            owner_add(o, -1);
        }
    }
}

/// 注册一个广播函数；同一 (名称, 文件, 词条, 库) 只保留一次。
/// 启动广播已派发后注册的 `服务器启动` 处理器用最近一次参数补发，运行期引入的库也能注册路由。
pub fn register(name: &str, file: &str, trigger: &str, owner: Option<&str>) {
    let name = name.trim();
    let trigger = trigger.trim();
    if name.is_empty() || trigger.is_empty() || file.trim().is_empty() {
        return;
    }
    let h = Handler {
        name: name.to_string(),
        file: file.to_string(),
        trigger: trigger.to_string(),
        owner: owner.map(str::to_string),
    };
    let late = {
        let mut st = state().lock().unwrap();
        if st.handlers.contains(&h) {
            return;
        }
        st.handlers.push(h.clone());
        if is_startup(&h.name) && st.startup_emitted {
            st.startup_payload.clone()
        } else {
            None
        }
    };
    if let Some(data) = late {
        spawn_handler(h, data);
    }
}

/// 从已编译词库登记全部 `[广播函数]`。优先按库名找 `imported_libs` 的入口文件。
pub fn register_from_dic(dic: &NebulaDic) -> usize {
    let Some(list) = dic.data.dic_funcs.get("广播函数") else {
        return 0;
    };
    let imported = crate::runtime::dict::imports::imported_libs();
    let mut n = 0usize;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for entry in list {
        let name = entry.trigger.as_str();
        let owner = entry.owner.as_deref().or(entry.source_lib.as_deref());
        // 嵌套引入的库词条 owner 会被外层库覆盖，但 source_path 仍指向它自己的入口文件；
        // 优先用它定位广播函数，外层库引入多个子库时各子库广播才能分别注册。
        let source = entry.source_path.trim();
        let file = if source.ends_with(".n")
            && (std::path::Path::new(source).is_file()
                || crate::runtime::dict::imports::read_app_bytes(source).is_some())
        {
            Some(source.to_string())
        } else {
            match owner {
                Some(lib) => imported
                    .iter()
                    .find(|(name, _)| name == lib)
                    .map(|(_, path)| path.clone())
                    .or_else(|| {
                        Some(
                            crate::base::paths::lib_dir(lib)
                                .to_string_lossy()
                                .replace('\\', "/"),
                        )
                    }),
                None => Some(dic.path.clone()),
            }
        };
        let Some(file) = file else {
            continue;
        };
        // 同一入口文件经不同引入链重复带入时只注册一次，避免重复触发。
        if !seen.insert((name.to_string(), file.clone())) {
            continue;
        }
        register(name, &file, &entry.trigger, owner);
        n += 1;
    }
    n
}

/// 广播：对全部同名处理函数各起一个线程，立即返回投递数量。
/// 数据按值传给处理函数，`%参数1%` 保留原类型（如服务器对象）。
pub fn emit(name: &str, data: &Value) -> usize {
    let list: Vec<Handler> = {
        let mut st = state().lock().unwrap();
        let list: Vec<Handler> = st
            .handlers
            .iter()
            .filter(|h| h.name == name)
            .cloned()
            .collect();
        if is_startup(name) {
            st.startup_emitted = true;
            st.startup_payload = Some(data.clone());
        }
        list
    };
    for h in &list {
        // 启动广播先在投递处计数：`广播` 返回后 `startup_pending()` 必须已为真，
        // 否则启动期的请求会在这段空档里被判成 404。
        spawn_handler(h.clone(), data.clone());
    }
    list.len()
}

fn run_handler(h: Handler, data: Value) {
    // 计数在 emit 里加，这里只负责退出时归还。
    let _inflight = if is_startup(&h.name) {
        Some(StartupGuard { owner: h.owner.clone() })
    } else {
        None
    };
    // 库内文件的广播词条按整个库包加载，保证同包其他成员文件里的函数（私有函数 / 引用）可见；
    // 非库文件（如启动文件夹）仍按单文件加载。
    let prefer = h.file.clone();
    let load_path = crate::runtime::dict::imports::lib_root_of(&prefer).unwrap_or_else(|| prefer.clone());
    let Ok(dic) = NebulaDic::from_file(&load_path) else {
        return;
    };
    let seed = crate::runtime::core::value::Val::arc();
    let text = crate::runtime::core::value::convert::any_to_string(&data);
    seed.set("数据", Value::Str(text.clone()));
    seed.set("广播数据", Value::Str(text));
    let _ = crate::runtime::dict::runner::call_broadcast_func_value_at(
        &dic,
        &h.trigger,
        &data,
        seed,
        &prefer,
    );
}

/// 供诊断：广播函数总数。
pub fn count() -> usize {
    state().lock().unwrap().handlers.len()
}

/// 清空 `imported_libs` 后广播表也通常需要重建；这里只暴露路径判断辅助。
pub fn is_empty() -> bool {
    state().lock().unwrap().handlers.is_empty()
}
