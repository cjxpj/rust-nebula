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

use nebula_engine::{MenuItem, Plugin, PluginContext, PluginMeta, Result};

mod api;
mod compiler;

/// 插件自带的静态资源树（`assets/`）：其中 `lib/**` 会在启动时预编译并自动并入任何词库。
static ASSETS: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 本插件贡献的菜单项（顶级）。
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new(
    "compile",
    "编译词库",
    "Box",
    "",
    90,
    "compile_ready",
)];

/// 词库编译器插件。
pub struct DicBuildPlugin;

impl DicBuildPlugin {
    pub fn new() -> Self {
        DicBuildPlugin
    }
}

impl Default for DicBuildPlugin {
    fn default() -> Self {
        Self::new()
    }
}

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
        // 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_plugin_lib(self.meta().name, &ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &ASSETS);
        api::register(ctx);
        Ok(())
    }
}
