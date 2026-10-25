//! # nebula-plugin-dic-build
//!
//! **词库编译器插件**：把词库编译为「只静态链接引擎」的单文件运行器。原先位于引擎 `pack` 模块与
//! `opui-server` 的 `dic` 域，现整体抽为独立插件（引擎不再承载编译能力）。
//!
//! 已注册的控制面板 API：
//!   - `get_compile_env`   探测本机打包能力与目标平台；
//!   - `dic_build`         启动异步编译任务（返回 taskId）；
//!   - `dic_build_status`  查询编译任务进度。
//!
//! 菜单：顶级菜单项「编译词库」（`when = compile_ready`）。
//!
//! 两种构建形态：
//!   - 默认（rlib）：作为静态宿主 `nebula-host` 的插件，直接使用引擎；
//!   - `--features dynamic`（cdylib）：不链接引擎，通过宿主 ABI（`nebula-plugin-abi`）
//!     注册面板 API 并回调宿主编译词库，供 `nebula-launcher` 动态加载。

#[cfg(not(feature = "dynamic"))]
mod api;
mod common;
mod compiler;
#[cfg(feature = "dynamic")]
mod dyn_plugin;

#[cfg(not(feature = "dynamic"))]
use nebula_engine::{MenuItem, Plugin, PluginContext, PluginMeta, Result};

/// 本插件贡献的菜单项（顶级）。
#[cfg(not(feature = "dynamic"))]
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new(
    "compile",
    "编译词库",
    "Box",
    "",
    90,
    "compile_ready",
)];

/// 词库编译器插件。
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
        // 依赖控制面板基座（注册 OPUI API 需其提供 WS/前端与 API 分派）。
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
