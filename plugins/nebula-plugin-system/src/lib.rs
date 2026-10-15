//! 系统管理插件：开机自启 / 卸载 / 更新 / 健康检查。
//!
//! 骨架：注册控制面板 API；实际平台操作待续。

use std::sync::Arc;

use nebula_engine::{ApiRequest, ApiResponse, Plugin, PluginContext, PluginMeta, Result};

/// 插件自带的静态资源树（`assets/`）：其中 `lib/**` 会在启动时预编译并自动并入任何词库。
static ASSETS: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets");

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
        // 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_plugin_lib(self.meta().name, &ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &ASSETS);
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
