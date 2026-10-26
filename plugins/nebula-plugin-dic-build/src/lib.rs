#[cfg(not(feature = "dynamic"))]
mod api;
mod common;
mod compiler;
#[cfg(feature = "dynamic")]
mod dyn_plugin;

#[cfg(not(feature = "dynamic"))]
use nebula_engine::{MenuItem, Plugin, PluginContext, PluginMeta, Result};

#[cfg(not(feature = "dynamic"))]
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new(
    "compile",
    "编译词库",
    "Box",
    "",
    90,
    "compile_ready",
)];

#[cfg(not(feature = "dynamic"))]
pub struct DicBuildPlugin;

#[cfg(not(feature = "dynamic"))]
impl DicBuildPlugin {
    pub fn new() -> Self {
        DicBuildPlugin
    }
}

#[cfg(not(feature = "dynamic"))]
impl Default for DicBuildPlugin {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(feature = "dynamic"))]
impl Plugin for DicBuildPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new(
            "dic-build",
            "0.1.0",
            "词库编译器（打包为静态链接引擎的单文件运行器）",
        )
    }

    fn dependencies(&self) -> &[&'static str] {
        &["opui"]
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        api::register(ctx);
        Ok(())
    }
}
