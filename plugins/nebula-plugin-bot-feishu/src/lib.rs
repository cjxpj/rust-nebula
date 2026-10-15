//! 飞书机器人插件。
//!
//! 通过飞书开放平台「事件订阅」的 HTTP 回调接收群聊 / 单聊消息：解密 / 校验 / 去重后
//! 按规则构造触发词并逐个执行词库，把词库输出回发到对应会话。
//!
//! 组成的模块：
//!   - `config`：`private/system/config.yaml`「飞书」节的最小 YAML 读写；
//!   - `lark`：飞书开放平台 HTTP API（令牌 / 消息 / 图片 / 群信息）；
//!   - `handler`：回调入口（签名校验 / 解密 / URL 验证 / 事件解析 / 去重 / 分发）；
//!   - `dicrun`：遍历词库、注入全局变量、执行与动作回传；
//!   - `funcs`：飞书词库函数（`群单发` / `私聊` / `回复` / `上传图片` 等）注册；
//!   - `api`：面板（live）状态与调试发送 API。

pub mod assets;
mod api;
mod config;
mod dicrun;
mod handler;
mod lark;

/// 「调试打印」（`调试打印: true`）开启时的调试日志（关闭时为空操作）。
pub fn dbg(on: bool, msg: &str) {
    if on {
        nebula_engine::log_plugin("bot-feishu", msg);
    }
}

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use nebula_engine::{
    ApiRequest, HttpRequest, MenuItem, Plugin, PluginContext, PluginMeta, Result,
};

/// 飞书机器人插件。
pub struct FeiShuBotPlugin;

impl FeiShuBotPlugin {
    pub fn new() -> Self {
        FeiShuBotPlugin
    }
}

impl Default for FeiShuBotPlugin {
    fn default() -> Self {
        Self::new()
    }
}

/// 配置热重载监听线程是否已启动（进程级一次）。
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

/// 本插件贡献的左侧菜单项（`adapter` 分组由 opui-server 声明）。
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new("adapter-feishu", "飞书", "", "adapter", 4, "")];

impl Plugin for FeiShuBotPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new("bot-feishu", "0.1.0", "飞书机器人")
    }

    fn dependencies(&self) -> &[&'static str] {
        &["opui"]
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        // 0) 机器人库全部用词库实现：把内嵌 `assets/dic/**` 注册为引擎「资源词库」，供 `@/xxx` 优先引入。
        assets::register_resource_dics();

        // 0b) 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_plugin_lib(self.meta().name, &assets::ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &assets::ASSETS);

        // 1) 本插件不注册任何自建原语：全部能力由 `assets/lib/飞书.n` 用引擎内置函数实现。

        // 2) 事件回调路由：按配置的「访问路径」注册（精确匹配）。
        let cfg = config::load();
        let path = cfg.route_path();
        ctx.register_route(
            "POST",
            &path,
            Arc::new(|req: &HttpRequest| handler::handle(req)),
        );

        // 3) 面板 live 控制 API（配置型 get_feishu/save_feishu 由 opui-server 注册，此处不重复）。
        ctx.register_opui_api(
            &["feishu_status", "feishu_bot_status", "feishu_bot_send"],
            Arc::new(|req: &ApiRequest| api::handle(req)),
        );
        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        let cfg = config::load();
        // 首次初始化默认词库。
        if cfg.open {
            ensure_default_dic(&cfg);
        }
        ctx.log(
            "bot-feishu",
            &format!(
                "回调路由 {}（启用={} 凭据={} 加密={}）",
                cfg.route_path(),
                cfg.open,
                cfg.has_credentials(),
                !cfg.encrypt_key.is_empty()
            ),
        );
        for p in cfg.validate() {
            ctx.log("bot-feishu", &format!("配置校验：{}", p));
        }

        // 接入运行期注册表（面板可查看状态 / 热重载 / 移除）。
        register_runtime_bot(ctx, &cfg);

        // 配置热重载：面板 save_feishu 保存后自动感知（含回调路径变更）。
        if !WATCHER_STARTED.swap(true, Ordering::SeqCst) {
            let registry = ctx.http_registry();
            spawn_config_watcher(registry, cfg.route_path());
        }
        Ok(())
    }
}

/// 向运行期注册表登记飞书机器人（platform=`feishu`，account=配置节名 `飞书`）。
fn register_runtime_bot(ctx: &PluginContext, cfg: &config::FeishuConfig) {
    use nebula_engine::runtime_bus::{register_bot, ReloadFn, StopFn};
    let registry = ctx.http_registry();
    let reload: ReloadFn = Arc::new(move |_v| {
        let c = config::load();
        // 首次初始化默认词库。
        if c.open {
            ensure_default_dic(&c);
        }
        // 路径可能变更，补注册回调路由（重复注册同路径为幂等覆盖）。
        registry.register(
            "POST",
            &c.route_path(),
            Arc::new(|req: &HttpRequest| handler::handle(req)),
        );
        report_status();
        Ok(())
    });
    let stop: StopFn = Arc::new(|| {
        nebula_engine::runtime_bus::set_bot_status("feishu", config::SECTION, false, "", "", "");
    });
    register_bot("feishu", config::SECTION, cfg.open, reload, stop, None);
    report_status();
}

/// 按当前配置向运行期注册表上报飞书机器人状态（无长连接，`online` 取「启用且凭据完整」）。
pub fn report_status() {
    let cfg = config::load();
    let online = cfg.open && cfg.has_credentials();
    nebula_engine::runtime_bus::set_bot_status(
        "feishu",
        config::SECTION,
        online,
        "",
        "",
        &handler::last_error(),
    );
}

/// 首次初始化机器人词库目录：目录不存在时写入默认词库与主人文件。
///
///   - `<词库>/<词库目录名>/dic.n` ← 内嵌 `dic/FeiShuBot.n`
///   - `<词库>/admin.txt` ← 空（管理员 open_id 列表，逗号分隔）
///
/// 目录已存在时不做任何事（不覆盖用户词库）。
fn ensure_default_dic(cfg: &config::FeishuConfig) {
    let root = cfg.dic_root();
    if root.is_empty() {
        return;
    }
    let base = config::app_dir().join(&root);
    if base.is_dir() {
        return;
    }
    let dic_dir = base.join(nebula_engine::layout::bot_dic_dir_name());
    if std::fs::create_dir_all(&dic_dir).is_err() {
        return;
    }
    // 内容优先取自引擎「资源词库」注册表（机器人库全部用词库实现，见 `assets::register_resource_dics`），
    // 未注册时回退插件内嵌资源。
    let data: Option<Vec<u8>> = nebula_engine::imports::resource_dic("FeiShuBot.n")
        .map(String::into_bytes)
        .or_else(|| assets::template("dic/FeiShuBot.n").map(|b| b.to_vec()));
    match data {
        Some(data) => {
            let _ = std::fs::write(dic_dir.join("dic.n"), data);
        }
        None => nebula_engine::log_plugin("bot-feishu", "资源词库缺失: FeiShuBot.n"),
    }
    let _ = std::fs::write(base.join("admin.txt"), "");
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
                nebula_engine::log_plugin("bot-feishu", &format!("配置热重载校验：{}", p));
            }
            let path = cfg.route_path();
            if path != last_path {
                nebula_engine::log_plugin(
                    "bot-feishu",
                    &format!("回调路径变更：{} → {}，已注册新路由", last_path, path),
                );
                registry.register(
                    "POST",
                    &path,
                    Arc::new(|req: &HttpRequest| handler::handle(req)),
                );
                last_path = path;
            } else {
                nebula_engine::log_plugin("bot-feishu", "配置已热重载");
            }
        }
    });
}
