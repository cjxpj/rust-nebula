//! HTTP 服务插件。
//!
//! 说明：**服务器实例不再由本插件自行监听**，而是由「启动词库」
//! （`dic/system/start.n` → `$create_server$ + $服务器.启动$`）在 opui 插件中创建并启动
//! （端口监听与 WebUI 挂载交由启动词库负责）。
//!
//! 本插件只负责注册少量通用路由；底层监听、连接处理、WebSocket 升级、网页词库与静态回退
//! 由引擎 `nebula_engine::httpd` 统一提供。

use std::sync::Arc;

use nebula_engine::{HttpRequest, HttpResponse, Plugin, PluginContext, PluginMeta, Result};

/// 插件自带的静态资源树（`assets/`）：其中 `lib/**` 会在启动时预编译并自动并入任何词库。
static ASSETS: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets");

/// HTTP 服务插件。
pub struct HttpPlugin;

impl HttpPlugin {
    pub fn new() -> Self {
        HttpPlugin
    }
}

impl Default for HttpPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for HttpPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new(
            "http",
            "0.1.0",
            "HTTP 通用路由（监听由启动词库创建的服务器负责）",
        )
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        // 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_lib_seed(self.meta().name, &ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_lib_seed(self.meta().name, &ASSETS);
        ctx.register_route(
            "GET",
            "/api/ping",
            Arc::new(|_req: &HttpRequest| HttpResponse::json(serde_json::json!({ "pong": true }))),
        );
        Ok(())
    }
}
