//! Secluded 机器人插件（WebSocket 客户端模式）。
//!
//! - WebSocket 连接/鉴权/心跳/重连退避见 [`ws`]；
//! - 消息解析、词库触发、回复见 [`message`]；
//! - 词库内置函数见 [`funcs`]；
//! - 配置读写见 [`config`]（`private/system/config.yaml` 的 `Secluded` 节）。
//!
//! 面板配置 API（`get_secluded`/`save_secluded`）已由 `nebula-plugin-opui-server` 注册，
//! 此处不重复注册；补充 `secluded_status` / `toggle_secluded_debug`。
//! 配置变更通过后台监听线程调用 [`ws::reload`] 热重载（切换地址/令牌/开关）。

pub mod assets;
mod config;
mod funcs;
mod message;
mod ws;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use nebula_engine::{
    ApiRequest, ApiResponse, MenuItem, Plugin, PluginContext, PluginMeta, Result,
};

pub struct SecludedBotPlugin;

impl SecludedBotPlugin {
    pub fn new() -> Self {
        SecludedBotPlugin
    }
}

impl Default for SecludedBotPlugin {
    fn default() -> Self {
        Self::new()
    }
}

/// 配置热重载监听线程是否已启动（进程级一次）。
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

/// 本插件贡献的左侧菜单项（`adapter` 分组由 opui-server 声明）。
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new("adapter-secluded", "Secluded", "", "adapter", 5, "")];

impl Plugin for SecludedBotPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new("bot-secluded", "0.1.0", "Secluded 机器人（WebSocket 对接）")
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
        // 注册「插件变量通道」提供者（`$插件变量 secluded.xxx …$`），供词库读取运行期数据。
        funcs::ensure();
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &assets::ASSETS);
        // 连接/调试类 live API（Secluded 仅有 get_secluded/save_secluded，
        // 均已在 opui-server 注册；此处补充运行期状态查询与调试开关）。
        ctx.register_opui_api(
            &["secluded_status", "get_secluded_status"],
            Arc::new(|_req: &ApiRequest| {
                let cfg = config::load();
                ApiResponse::ok(serde_json::json!({
                    "open": ws::is_open(),
                    "connected": ws::is_connected(),
                    "account": ws::account(),
                    "debug": ws::is_debug(),
                    "address": cfg.address,
                    "dic": cfg.dic,
                    "lastEventAt": ws::last_event_at(),
                    "lastError": ws::last_error(),
                    "problems": cfg.validate(),
                }))
            }),
        );

        ctx.register_opui_api(
            &["toggle_secluded_debug"],
            Arc::new(|req: &ApiRequest| {
                let debug = req
                    .data
                    .get("debug")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                ws::set_debug(debug);
                ApiResponse::ok(serde_json::json!({ "status": "ok", "debug": debug }))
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
        ws::set_debug(cfg.debug);
        ws::set_open(cfg.open);
        if !cfg.open {
            ctx.log("bot-secluded", "未启用（配置 private/system/config.yaml 的「Secluded」节）");
        } else if !cfg.has_address() {
            ctx.log("bot-secluded", "已启用但未配置「对接地址」，跳过连接");
        } else {
            ctx.log("bot-secluded", &format!(
                "连接 {}（词库 {}）",
                cfg.address, cfg.dic
            ));
            ws::start(cfg.address.clone(), cfg.token.clone());
        }
        for p in cfg.validate() {
            ctx.log("bot-secluded", &format!("配置校验：{}", p));
        }

        // 接入运行期注册表（面板可查看状态 / 热重载 / 移除）。
        register_runtime_bot();

        // 配置热重载：面板 save_secluded 保存后自动切换地址/令牌/开关。
        if !WATCHER_STARTED.swap(true, Ordering::SeqCst) {
            spawn_config_watcher();
        }
        Ok(())
    }

    fn stop(&self, _ctx: &PluginContext) -> Result<()> {
        ws::stop();
        Ok(())
    }
}

/// Secluded 配置节名（与 opui-server `get_secluded` / `save_secluded` 一致），兼作运行期注册表的 account。
const SECTION: &str = "Secluded";

/// 向运行期注册表登记 Secluded 机器人（platform=`secluded`，account=`Secluded`）。
fn register_runtime_bot() {
    use nebula_engine::runtime_bus::{register_bot, ReloadFn, StopFn};
    let reload: ReloadFn = Arc::new(|v| {
        reload_secluded(v);
        Ok(())
    });
    let stop: StopFn = Arc::new(|| {
        ws::stop();
        nebula_engine::runtime_bus::set_bot_status("secluded", SECTION, false, "", "", "");
    });
    register_bot("secluded", SECTION, config::load().open, reload, stop, None);
    report_status();
}

/// 应用传入配置（非对象或空对象则重读 `private/system/config.yaml`）并热重载连接。
fn reload_secluded(v: &serde_json::Value) {
    let mut cfg = config::load();
    if let Some(o) = v.as_object() {
        if let Some(x) = o.get("open").and_then(|x| x.as_bool()) {
            cfg.open = x;
        }
        if let Some(x) = o.get("dic").and_then(|x| x.as_str()) {
            cfg.dic = x.to_string();
        }
        if let Some(x) = o.get("address").and_then(|x| x.as_str()) {
            cfg.address = x.to_string();
        }
        if let Some(x) = o.get("token").and_then(|x| x.as_str()) {
            cfg.token = x.to_string();
        }
        if let Some(x) = o.get("debug").and_then(|x| x.as_bool()) {
            cfg.debug = x;
        }
    }
    ws::set_debug(cfg.debug);
    if cfg.open {
        ensure_default_dic(&cfg);
    }
    ws::reload(cfg.address.clone(), cfg.token.clone(), cfg.open);
    report_status();
}

/// 按当前运行状态向运行期注册表上报（在线状态取自 `ws`）。
pub fn report_status() {
    nebula_engine::runtime_bus::set_bot_status(
        "secluded",
        SECTION,
        ws::is_connected(),
        "",
        "",
        &ws::last_error(),
    );
}

/// 首次初始化机器人词库目录与主人文件：
///   - `<词库>/<词库目录名>/dic.n` ← 内嵌 `dic/SecludedBot.n`（词库目录不存在时）
///   - `<词库>/admin.txt` ← 空（主人列表，逗号分隔；文件不存在时）
fn ensure_default_dic(cfg: &config::SecludedConfig) {
    let dic = cfg.dic.trim();
    if dic.is_empty() {
        return;
    }
    let base = std::path::Path::new(dic);
    if !base.is_dir() {
        let dic_dir = base.join(nebula_engine::layout::bot_dic_dir_name());
        if std::fs::create_dir_all(&dic_dir).is_ok() {
            // 内容优先取自引擎「资源词库」注册表（机器人库全部用词库实现，见 `assets::register_resource_dics`），
            // 未注册时回退插件内嵌资源。
            let data: Option<Vec<u8>> = nebula_engine::imports::resource_dic("SecludedBot.n")
                .map(String::into_bytes)
                .or_else(|| assets::template("dic/SecludedBot.n").map(|b| b.to_vec()));
            match data {
                Some(data) => {
                    let _ = std::fs::write(dic_dir.join("dic.n"), data);
                }
                None => nebula_engine::log_plugin("bot-secluded", "资源词库缺失: SecludedBot.n"),
            }
        }
    }
    let admin = base.join("admin.txt");
    if !admin.exists() {
        let _ = std::fs::write(admin, "");
    }
}

/// 启动配置监听线程：检测 `config.yaml` 变更并调用 [`ws::reload`] 热重载。
fn spawn_config_watcher() {
    std::thread::spawn(move || {
        let mut last_sig = config::config_signature();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let sig = config::config_signature();
            if sig == last_sig {
                continue;
            }
            last_sig = sig;
            let cfg = config::load();
            ws::set_debug(cfg.debug);
            for p in cfg.validate() {
                nebula_engine::log_plugin("bot-secluded", &format!("配置热重载校验：{}", p));
            }
            nebula_engine::log_plugin("bot-secluded", &format!(
                "配置已热重载（启用={} 地址={}）",
                cfg.open, cfg.address
            ));
            ws::reload(cfg.address.clone(), cfg.token.clone(), cfg.open);
        }
    });
}
