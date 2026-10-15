//! 云湖机器人插件。
//!
//! - HTTP 回调入口按配置的「访问路径」注册；
//! - 事件解析、词库触发、消息回发见 [`bot`]；
//! - 配置读写见 [`config`]（`private/system/config.yaml` 的 `云湖` 节）。
//!
//! 面板配置 API（`get_yunhu`/`save_yunhu`）已由 `nebula-plugin-opui-server` 注册，此处不重复注册；
//! 仅注册连接/调试类 live API（`yunhu_status`）。配置变更通过后台监听线程热重载。

pub mod assets;
mod bot;
mod config;

/// 「调试打印」（`调试打印: true`）开启时的调试日志（关闭时为空操作）。
pub fn dbg(on: bool, msg: &str) {
    if on {
        nebula_engine::log_plugin("bot-yunhu", msg);
    }
}

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use nebula_engine::{
    ApiRequest, ApiResponse, HttpRequest, MenuItem, Plugin, PluginContext, PluginMeta, Result,
};

pub struct YunHuBotPlugin;

impl YunHuBotPlugin {
    pub fn new() -> Self {
        YunHuBotPlugin
    }
}

impl Default for YunHuBotPlugin {
    fn default() -> Self {
        Self::new()
    }
}

/// 配置热重载监听线程是否已启动（进程级一次）。
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

/// 回调处理：记录事件类型，随后交给 [`bot::bot_message`]（内部再异步执行词库）。
fn handle_callback(req: &HttpRequest) -> nebula_engine::HttpResponse {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&req.body) {
        if let Some(t) = v.pointer("/header/eventType").and_then(|x| x.as_str()) {
            bot::record_event(t);
        }
    }
    bot::bot_message(&req.body)
}

/// 本插件贡献的左侧菜单项（`adapter` 分组由 opui-server 声明）。
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new("adapter-yunhu", "云湖", "", "adapter", 3, "")];

impl Plugin for YunHuBotPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new("bot-yunhu", "0.1.0", "云湖机器人")
    }

    fn dependencies(&self) -> &[&'static str] {
        &["opui"]
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        // 机器人库全部用词库实现：把内嵌 `assets/dic/**` 注册为引擎「资源词库」，供 `@/xxx` 优先引入。
        assets::register_resource_dics();

        // 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_plugin_lib(self.meta().name, &assets::ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &assets::ASSETS);
        let mut path = config::load().addr();
        if path.is_empty() {
            path = "/yunhu".to_string();
        }
        ctx.register_route("POST", &path, Arc::new(|req: &HttpRequest| handle_callback(req)));

        // 连接/调试类 live API（云湖仅有 get_yunhu/save_yunhu，均已在 opui-server 注册；
        // 此处补充运行期状态查询，命名沿用 snake_case 约定）。
        ctx.register_opui_api(
            &["yunhu_status", "get_yunhu_status"],
            Arc::new(|_req: &ApiRequest| {
                let cfg = config::load();
                ApiResponse::ok(serde_json::json!({
                    "open": cfg.open,
                    "addr": cfg.addr(),
                    "dic": cfg.dic,
                    "secretConfigured": cfg.has_secret(),
                    // 云湖为 HTTP 回调模式，无长连接概念
                    "connected": false,
                    "lastEvent": bot::last_event(),
                    "lastEventAt": bot::last_event_at(),
                    "lastError": bot::last_error(),
                    "eventCount": bot::event_count(),
                    "problems": cfg.validate(),
                }))
            }),
        );

        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        let cfg = config::load();
        // 首次初始化默认词库。
        if cfg.open {
            ensure_default_dic(&cfg);
        }
        if cfg.open {
            ctx.log(
                "bot-yunhu",
                &format!("已启用，回调路径 {}，词库 {}", cfg.addr(), cfg.dic),
            );
        } else {
            ctx.log("bot-yunhu", "未启用（配置 private/system/config.yaml 的「云湖」节）");
        }
        for p in cfg.validate() {
            ctx.log("bot-yunhu", &format!("配置校验：{}", p));
        }

        // 接入运行期注册表（面板可查看状态 / 热重载 / 移除）。
        register_runtime_bot(ctx);

        // 配置热重载：面板 save_yunhu 保存后自动感知（含回调路径变更）。
        if !WATCHER_STARTED.swap(true, Ordering::SeqCst) {
            let mut initial = config::load().addr();
            if initial.is_empty() {
                initial = "/yunhu".to_string();
            }
            spawn_config_watcher(ctx.http_registry(), initial);
        }
        Ok(())
    }
}

/// 云湖配置节名（与 opui-server `get_yunhu` / `save_yunhu` 一致），兼作运行期注册表的 account。
const SECTION: &str = "云湖";

/// 向运行期注册表登记云湖机器人（platform=`yunhu`，account=`云湖`）。
fn register_runtime_bot(ctx: &PluginContext) {
    use nebula_engine::runtime_bus::{register_bot, ReloadFn, StopFn};
    let registry = ctx.http_registry();
    let reload: ReloadFn = Arc::new(move |_v| {
        let cfg = config::load();
        // 首次初始化默认词库。
        if cfg.open {
            ensure_default_dic(&cfg);
        }
        let path = cfg.addr();
        if !path.is_empty() {
            registry.register("POST", &path, Arc::new(|req: &HttpRequest| handle_callback(req)));
        }
        report_status();
        Ok(())
    });
    let stop: StopFn = Arc::new(|| {
        nebula_engine::runtime_bus::set_bot_status("yunhu", SECTION, false, "", "", "");
    });
    register_bot("yunhu", SECTION, config::load().open, reload, stop, None);
    report_status();
}

/// 按当前配置向运行期注册表上报云湖机器人状态（HTTP 回调模式，`online` 取「启用且已配置密钥」）。
pub fn report_status() {
    let cfg = config::load();
    let online = cfg.open && cfg.has_secret();
    nebula_engine::runtime_bus::set_bot_status("yunhu", SECTION, online, "", "", &bot::last_error());
}

/// 首次初始化默认词库文件：
/// 云湖「词库」为**单文件**路径，文件不存在时写入内嵌 `dic/YunHuBot.n`。
fn ensure_default_dic(cfg: &config::YunHuConfig) {
    let p = cfg.dic.trim();
    if p.is_empty() {
        return;
    }
    let path = std::path::Path::new(p);
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 内容优先取自引擎「资源词库」注册表（机器人库全部用词库实现，见 `assets::register_resource_dics`），
    // 未注册时回退插件内嵌资源。
    let data: Option<Vec<u8>> = nebula_engine::imports::resource_dic("YunHuBot.n")
        .map(String::into_bytes)
        .or_else(|| assets::template("dic/YunHuBot.n").map(|b| b.to_vec()));
    match data {
        Some(data) => {
            let _ = std::fs::write(path, data);
        }
        None => nebula_engine::log_plugin("bot-yunhu", "资源词库缺失: YunHuBot.n"),
    }
}

/// 启动配置监听线程：检测 `config.yaml` 变更并日志提示；回调路径变更时补注册新路由。
fn spawn_config_watcher(registry: Arc<nebula_engine::RouteRegistry>, initial_path: String) {
    std::thread::spawn(move || {
        let mut last_sig = config::config_signature();
        let mut last_path = initial_path;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let sig = config::config_signature();
            if sig == last_sig {
                continue;
            }
            last_sig = sig;
            let cfg = config::load();
            for p in cfg.validate() {
                nebula_engine::log_plugin("bot-yunhu", &format!("配置热重载校验：{}", p));
            }
            let path = cfg.addr();
            if path != last_path {
                nebula_engine::log_plugin(
                    "bot-yunhu",
                    &format!("回调路径变更：{} → {}，已注册新路由", last_path, path),
                );
                registry.register("POST", &path, Arc::new(|req: &HttpRequest| handle_callback(req)));
                last_path = path;
            } else {
                nebula_engine::log_plugin("bot-yunhu", "配置已热重载");
            }
        }
    });
}
