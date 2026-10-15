//! 系统管理插件：开机自启 / 卸载 / 更新 / 健康检查。
//!
//! 骨架：注册控制面板 API；实际平台操作待续。

use std::sync::Arc;

use nebula_engine::{ApiRequest, ApiResponse, Plugin, PluginContext, PluginMeta, Result};

pub struct SystemPlugin;

impl SystemPlugin {
    pub fn new() -> Self {
        SystemPlugin
    }
}

impl Default for SystemPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SystemPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new("system", "0.1.0", "系统管理：自启/卸载/更新/健康检查")
    }

    fn dependencies(&self) -> &[&'static str] {
        &["opui"]
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        ctx.register_opui_api(
            &["health"],
            Arc::new(|_req: &ApiRequest| {
                ApiResponse::ok(serde_json::json!({
                    "status": "ok",
                    "version": nebula_engine::VERSION,
                }))
            }),
        );
        ctx.register_opui_api(
            &["autostart", "noautostart", "uninstall", "update_check"],
            Arc::new(|req: &ApiRequest| {
                ApiResponse::ok(serde_json::json!({
                    "status": "ok",
                    "type": req.type_name,
                }))
            }),
        );
        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        ctx.log("system", "已注册系统管理面板 API（平台操作待续）");
        Ok(())
    }
}
