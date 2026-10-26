mod api;
pub mod assets;
pub mod async_class;
pub mod bot_class;
pub mod event_class;
mod func_class;
mod loader;
mod meta;
mod package;

use std::sync::Arc;

use nebula_engine::{ApiRequest, MenuItem, Plugin, PluginContext, PluginMeta, Result};

const MENU_ITEMS: &[MenuItem] = &[MenuItem::new(
    "package-manager",
    "库管理",
    "Box",
    "",
    77,
    "",
)];

/// 登记内嵌的机器人库资产（assets/pkg/<库名>/）： - pkg/<库名>/ → 库种子（供 start 释放到 pkg/<库名>/…
pub fn register_packages() -> usize {
    bot_class::register();
    async_class::register();
    event_class::register();
    func_class::register();
    nebula_engine::imports::register_lib_packages(&assets::ASSETS)
}

pub struct DicLoaderPlugin;

impl DicLoaderPlugin {
    pub fn new() -> Self {
        DicLoaderPlugin
    }
}

impl Default for DicLoaderPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for DicLoaderPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new(
            "dic-loader",
            "0.1.0",
            "库管理（pkg/）与库登记（内嵌 assets/pkg/<库名> → pkg/<库名>）",
        )
    }

    fn dependencies(&self) -> &[&'static str] {
        &["opui"]
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        register_packages();
        let updated = crate::assets::sync(&nebula_engine::layout::pkg_root());
        if !updated.is_empty() {
            ctx.log(
                "dic-loader",
                &format!(
                    "内置库已更新 {} 个（{}）：{}",
                    updated.len(),
                    nebula_engine::layout::pkg_root().display(),
                    updated.join("、")
                ),
            );
        }
        ctx.register_opui_api(
            &[
                "pkg_imported",
                "pkg_reload",
                "pkg_list",
                "pkg_install",
                "pkg_remove",
            ],
            Arc::new(|req: &ApiRequest| api::handle(req)),
        );
        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        let pkg_root = package::root();
        let (_ok, errs) = loader::register_imported();
        if !errs.is_empty() {
            ctx.log(
                "dic-loader",
                &format!(
                    "库登记失败 {} 个（目录 {}）",
                    errs.len(),
                    pkg_root.display()
                ),
            );
        }
        for e in errs {
            ctx.log("dic-loader", &format!("库登记失败：{}", e));
        }
        Ok(())
    }
}
