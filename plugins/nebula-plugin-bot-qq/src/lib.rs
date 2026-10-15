//! 腾讯 QQ 机器人插件（官方开放平台 + NapCat 非官方）。
//!
//! 能力：
//!   - QQ 官方开放平台：获取 token、WebSocket 长连接（鉴权/心跳/事件分发）、HTTP 回调（含签名校验与 op=13 校验）、
//!     消息发送（群聊/C2C/频道/富媒体/Markdown/按钮）、群管理（禁言/踢人/入群审批/撤回）、菜单与指令面板、流式消息。
//!   - NapCat（OneBot11）：正向/反向 WebSocket、HTTP API（带 echo 校验）、事件解析（message/notice/request/meta_event）。
//!   - 事件 → 词库触发（`dic_run_timeout` / `dic_run_event`），解析词库返回的发送动作并回传平台。
//!   - 面板 live API：`qq_sandbox_run`（沙箱运行）、`qq_reload` / `napcat_reload`（重载连接）。

use std::sync::Arc;

use nebula_engine::{ApiRequest, ApiResponse, MenuItem, Plugin, PluginContext, PluginMeta, Result};

pub mod assets;
pub mod config;
pub mod funcs;
pub mod napcat;
pub mod qq;
pub mod runtime;

pub struct QqBotPlugin;

/// 本插件贡献的左侧菜单项（`adapter`/`test` 分组由 opui-server 声明）。
const MENU_ITEMS: &[MenuItem] = &[
    MenuItem::new("adapter-qq", "QQ 官方机器人", "", "adapter", 1, ""),
    MenuItem::new("adapter-napcat", "NapCat", "", "adapter", 2, ""),
    MenuItem::new("qq-sandbox", "机器人测试", "", "test", 1, ""),
];

impl QqBotPlugin {
    pub fn new() -> Self {
        QqBotPlugin
    }
}

impl Default for QqBotPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for QqBotPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new("bot-qq", "0.1.0", "腾讯 QQ 机器人（官方开放平台 / NapCat）")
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
        // 原生侧只注册通用底层原语（业务函数见 `assets/lib/机器人.n`）。
        funcs::ensure();
        // QQ 回调（HTTP 模式）：默认 /qq，另按各账号配置的「访问路径」注册回调路由。
        ctx.register_route("POST", "/qq", Arc::new(qq::callback_entry));
        ctx.register_route("POST", "/qq/*", Arc::new(qq::callback_entry));
        for cfg in config::load_qq() {
            if cfg.path.is_empty() {
                continue;
            }
            let p1 = format!("/{}", cfg.path.trim_matches('/'));
            let p2 = format!("{}/*", p1);
            ctx.register_route("POST", &p1, Arc::new(qq::callback_entry));
            ctx.register_route("POST", &p2, Arc::new(qq::callback_entry));
        }
        // NapCat 回调 + 反向 WebSocket：按配置的「访问路径」注册。
        register_napcat_routes(&ctx.http_registry(), &config::load_napcat().path);
        // 面板 live API（与 opui-server 的配置型 type 区分：只注册实时/调试/沙箱相关）。
        ctx.register_opui_api(&["qq_sandbox_run"], Arc::new(qq_sandbox_handler));
        ctx.register_opui_api(&["qq_status"], Arc::new(qq_status_handler));
        ctx.register_opui_api(&["qq_reload"], Arc::new(qq_reload_handler));
        ctx.register_opui_api(&["napcat_sandbox_run"], Arc::new(napcat_sandbox_handler));
        ctx.register_opui_api(&["napcat_status"], Arc::new(napcat_status_handler));
        ctx.register_opui_api(&["napcat_reload"], Arc::new(napcat_reload_handler));
        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        // 先接入运行期注册表（面板可查看状态 / 热重载 / 移除 / 跑沙箱），再建立连接。
        register_runtime_bots(ctx);
        // 建立连接。
        qq::rt().start_from_config(true);
        napcat::rt().start_from_config(true);
        // `#引入=QQBot` / `#引入=NapCat` 保留为可解析的空注入表：函数本体已随插件词库库
        // （`assets/lib/机器人.n`）自动并入任何词库，旧词库里的 `#引入` 写法照常可用。
        nebula_engine::imports::register_bot_funcs("QQBot", std::collections::HashMap::new());
        nebula_engine::imports::register_bot_funcs("NapCat", std::collections::HashMap::new());
        ctx.log("bot-qq", "已注册 QQ/NapCat 回调、反向 WS、面板 live API 与 #引入=QQBot/NapCat 主动函数");
        Ok(())
    }

    fn stop(&self, ctx: &PluginContext) -> Result<()> {
        qq::rt().stop();
        napcat::rt().stop();
        ctx.log("bot-qq", "已停止 QQ/NapCat 连接");
        Ok(())
    }
}

/// 面板 API：QQ 沙箱运行。
fn qq_sandbox_handler(req: &ApiRequest) -> ApiResponse {
    let data = req.data.get("data").cloned().unwrap_or_else(|| req.data.clone());
    match qq::sandbox_run(&data) {
        Ok(v) => ApiResponse::ok(v),
        Err(e) => ApiResponse::error(400, e),
    }
}

/// 面板 API：QQ 连接状态。
fn qq_status_handler(_req: &ApiRequest) -> ApiResponse {
    ApiResponse::ok(qq::status_report())
}

/// 面板 API：重载 QQ 连接。
fn qq_reload_handler(_req: &ApiRequest) -> ApiResponse {
    qq::rt().stop();
    qq::rt().start_from_config(true);
    ApiResponse::ok(serde_json::json!({ "status": "ok" }))
}

/// 面板 API：NapCat 沙箱运行。
fn napcat_sandbox_handler(req: &ApiRequest) -> ApiResponse {
    let data = req.data.get("data").cloned().unwrap_or_else(|| req.data.clone());
    match napcat::sandbox_run(&data) {
        Ok(v) => ApiResponse::ok(v),
        Err(e) => ApiResponse::error(400, e),
    }
}

/// 面板 API：NapCat 连接状态。
fn napcat_status_handler(_req: &ApiRequest) -> ApiResponse {
    ApiResponse::ok(napcat::status_report())
}

/// 面板 API：重载 NapCat 连接。
fn napcat_reload_handler(_req: &ApiRequest) -> ApiResponse {
    napcat::rt().stop();
    napcat::rt().start_from_config(true);
    ApiResponse::ok(serde_json::json!({ "status": "ok" }))
}

/// 按 NapCat「访问路径」注册回调路由（HTTP 与反向 WebSocket）。
/// 路径为空时回退 `/napcat`（历史默认）。
fn register_napcat_routes(registry: &Arc<nebula_engine::RouteRegistry>, path: &str) {
    let p = path.trim().trim_matches('/');
    let base = if p.is_empty() {
        "/napcat".to_string()
    } else {
        format!("/{}", p)
    };
    registry.register("POST", &base, Arc::new(napcat::handle_callback));
    registry.register("POST", &format!("{}/*", base), Arc::new(napcat::handle_callback));
    registry.register_ws(&base, Arc::new(napcat::handle_reverse_ws));
    registry.register_ws(&format!("{}/*", base), Arc::new(napcat::handle_reverse_ws));
}

/// 向运行期注册表登记全部 QQ 账号（platform=`qq`，account=`节名`）与 NapCat（platform=`napcat`，account=`NapCat`）。
fn register_runtime_bots(ctx: &PluginContext) {
    use nebula_engine::runtime_bus::{register_bot, ReloadFn, SandboxFn, StopFn};

    for cfg in config::load_qq() {
        let section = cfg.section.clone();
        let reload: ReloadFn = {
            let section = section.clone();
            std::sync::Arc::new(move |v| reload_qq_account(&section, v))
        };
        let stop: StopFn = {
            let section = section.clone();
            std::sync::Arc::new(move || qq::rt().stop_account(&section))
        };
        let sandbox: Option<SandboxFn> = Some(std::sync::Arc::new(|v| qq::sandbox_run(v)));
        register_bot("qq", &section, cfg.open, reload, stop, sandbox);
    }

    let nap = config::load_napcat();
    let registry = ctx.http_registry();
    let reload: ReloadFn = std::sync::Arc::new(move |v| {
        let cfg = apply_napcat_config(v);
        // 访问路径可能变更：补注册新路由（同路径为幂等覆盖）。
        register_napcat_routes(&registry, &cfg.path);
        napcat::rt().stop();
        napcat::rt().start_one(cfg, true);
        Ok(())
    });
    let stop: StopFn = std::sync::Arc::new(|| napcat::rt().stop());
    let sandbox: Option<SandboxFn> = Some(std::sync::Arc::new(|v| napcat::sandbox_run(v)));
    register_bot("napcat", "NapCat", nap.open, reload, stop, sandbox);
}

/// 热重载单个 QQ 账号：应用传入配置（为空则重读 `private/system/config.yaml`）并重连。
fn reload_qq_account(section: &str, v: &serde_json::Value) -> std::result::Result<(), String> {
    let cfg = apply_qq_config(section, v);
    qq::rt().stop_account(section);
    qq::rt().start_one(cfg, true, true);
    Ok(())
}

/// 以「配置文件中的该账号」为基线，叠加传入 JSON（`{"section":..,"config":{..}}` 或直接的配置对象）。
fn apply_qq_config(section: &str, v: &serde_json::Value) -> config::QqCfg {
    let mut cfg = config::load_qq()
        .into_iter()
        .find(|c| c.section == section)
        .unwrap_or_else(|| {
            let mut c = config::QqCfg::default();
            c.section = section.to_string();
            c
        });
    let src = v
        .get("config")
        .filter(|x| x.is_object())
        .or_else(|| if v.is_object() { Some(v) } else { None });
    if let Some(o) = src.and_then(|x| x.as_object()) {
        let gs = |k: &str| o.get(k).and_then(|x| x.as_str()).map(|s| s.to_string());
        let gb = |k: &str| o.get(k).and_then(|x| x.as_bool());
        let gi = |k: &str| o.get(k).and_then(|x| x.as_i64());
        if let Some(x) = gb("open") {
            cfg.open = x;
        }
        if let Some(x) = gs("dic") {
            cfg.dic = x;
        }
        if let Some(x) = gs("path") {
            cfg.path = x;
        }
        if let Some(x) = gs("appid") {
            cfg.appid = x;
        }
        if let Some(x) = gs("secret") {
            cfg.secret = x;
        }
        if let Some(x) = gb("at_compat") {
            cfg.at_compat = x;
        }
        if let Some(x) = gb("filter_slash") {
            cfg.filter_slash = x;
        }
        if let Some(x) = gb("debug") {
            cfg.debug = x;
        }
        if let Some(x) = gb("ws") {
            cfg.ws = x;
        }
        if let Some(x) = gi("ws_intents") {
            cfg.ws_intents = x;
        }
        if let Some(x) = gs("remark") {
            cfg.remark = x;
        }
        if let Some(x) = gs("robot") {
            cfg.robot = x;
        }
    }
    cfg
}

/// 以配置文件为基线，叠加传入 JSON 的 NapCat 配置字段。
fn apply_napcat_config(v: &serde_json::Value) -> config::NapCatCfg {
    let mut cfg = config::load_napcat();
    if let Some(o) = v.as_object() {
        let gs = |k: &str| o.get(k).and_then(|x| x.as_str()).map(|s| s.to_string());
        let gb = |k: &str| o.get(k).and_then(|x| x.as_bool());
        if let Some(x) = gb("open") {
            cfg.open = x;
        }
        if let Some(x) = gs("dic") {
            cfg.dic = x;
        }
        if let Some(x) = gs("path") {
            cfg.path = x;
        }
        if let Some(x) = gs("api") {
            cfg.api = x;
        }
        if let Some(x) = gs("secret") {
            cfg.secret = x;
        }
        if let Some(x) = gb("debug") {
            cfg.debug = x;
        }
    }
    cfg
}
