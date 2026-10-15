//! HTTP 服务插件。
//!
//! 说明：**服务器实例不再由本插件自行监听**，而是由「启动词库」
//! （`dic/system/start.n` → `$创建服务器$ + $服务器.启动$`）在 opui 插件中创建并启动
//! （端口监听与 WebUI 挂载交由启动词库负责）。
//!
//! 本插件只负责注册少量通用路由；底层监听、连接处理、WebSocket 升级、网页词库与静态回退
//! 由引擎 `nebula_engine::httpd` 统一提供。

use std::sync::Arc;

use nebula_engine::{HttpRequest, HttpResponse, Plugin, PluginContext, PluginMeta, Result};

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
        PluginMeta::new("http", "0.1.0", "HTTP 通用路由（监听由启动词库创建的服务器负责）")
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        ctx.register_route(
            "GET",
            "/api/ping",
            Arc::new(|_req: &HttpRequest| HttpResponse::json(serde_json::json!({ "pong": true }))),
        );
        Ok(())
    }
}
