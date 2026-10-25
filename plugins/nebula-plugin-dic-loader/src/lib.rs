//! 库管理（pkg/）与「按已引入的库登记 菜单 / 路由 / 接口」。
//!
//! 应用数据目录下的分工：
//!   - `private/dic_plugins/`：**已下线** —— 原来做成「词库插件」的东西统一改为「库 + `$引入`」；
//!   - `lib/`（与 `private/` 同级）：全局库，**自动引入**（引擎自带库也释放于此）；
//!   - `pkg/<库名>/`（与 `private/` 同级）：**库**，需在词库里写 `$引入 <库名>$` 才生效
//!     （引擎在引入时执行库入口的 `[f]初始化`），见 [`crate::package`] / [`crate::loader`]。
//!
//! 库目录内容来自**本插件内嵌的机器人库资产** `assets/pkg/<库名>/**`
//! （库名 = 子目录名，如 `QQ官方机器人` / `NapCat机器人` / `云湖机器人`，见 [`crate::assets`]），
//! 由 [`nebula_engine::imports::register_lib_packages`] 登记、按版本号释放。用户也可手动放库，
//! 或用「库管理」页从 GitHub 仓库拉入。
//!
//! 与 Rust 插件（编译期由宿主编入）不同，库由**词库自己决定是否引入**；引入后其入口词库可
//! `$create_server$` / `$create_ws$` / 注册路由等，从而用**纯词库**实现插件级功能（机器人即按此形态提供）。
//!
//! 面板能力：
//!   - API：`pkg_imported`（列出**已引入的库**，供前端并入左侧导航）/ `pkg_reload`；
//!   - API：`pkg_list` / `pkg_install`（从 GitHub 拉入）/ `pkg_remove`；
//!   - 页面：控制面板左侧菜单「库管理」（前端 `views/PackageManager.vue`，走上面的 API）。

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

/// 本插件贡献的菜单项。
const MENU_ITEMS: &[MenuItem] = &[MenuItem::new(
    "package-manager",
    "库管理",
    "Box",
    "",
    77,
    "",
)];

/// 登记**内嵌的机器人库资产**（`assets/pkg/<库名>/**`）：
///   - `pkg/<库名>/**` → 库种子（供 `start` 释放到 `pkg/<库名>/`，词库侧 `$引入 <库名>$` 生效）；
///   - `pkg/<库名>/资源/**` → 资源词库（默认词库模板，如 `QQ默认词库.n`），同时随库释放到磁盘，
///     供库的 `[f]初始化` 读取并生成账号的默认词库；
///   - `pkg/<库名>/<模块>/**` → 库内模块（如 `协议/` / `用户端/` / `回调/`），由库入口 `$引入 <库名>/<模块>$`，
///     **不再**平铺到插件级 `lib/` 自动并入所有词库。
///
/// 同时登记**插件注入的原生类**：`机器人`（`$机:$new 机器人$` → `$机.注册/状态/移除 …$`，
/// 取代引擎已删除的 `注册机器人` / `机器人状态` / `机器人移除` 全局内置函数）、
/// `异步执行`（`$执:$new 异步$` → `$执.执行 …$`，取代引擎已删除的 `异步执行` 内置）与
/// `事件`（`$事:$new 事件$` → `$事.监听/发送/取消 …$`，游戏引擎式事件订阅）。
///
/// 供 [`DicLoaderPlugin::init`]（及其它无插件运行时）调用。返回登记的库数。
pub fn register_packages() -> usize {
    bot_class::register();
    async_class::register();
    event_class::register();
    func_class::register();
    nebula_engine::imports::register_lib_packages(&assets::ASSETS)
}

/// 库管理（pkg/）+ 已引入库的登记。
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
        // 依赖控制面板基座（注册 OPUI API 与路由需其提供 WS/前端与 API 分派）。
        &["opui"]
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        // 登记内嵌机器人库资产（须在其它插件的 `start` 之前完成 —— 全部插件的 `init` 早于任何
        // `start`，故这里登记即可满足启动词库里的 `$引入 <库名>$`）。
        register_packages();
        // 内置库落盘到全局 `<程序目录>/pkg`：版本不同 / 文件缺失才覆盖，版本一致保留本地改动。
        // 必须放在 `init`（而不是 `start`）：opui 的 `start` 会先跑启动词库并 `$引入` 这些库。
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
        // 面板 API：已引入库列表 / 重载；库管理：列表 / 从 GitHub 拉入 / 删除。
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
        // 库根目录 = `<程序目录>/pkg`（用户可手动放库或从 GitHub 拉入）。
        // 内嵌 `assets/pkg/<库名>/**` 已在 `init` 按版本号落盘到该目录；这里只做已引入库的登记。
        let pkg_root = package::root();
        // 登记**已引入的库**（启动词库里的 `$引入 <库名>$` 已执行完，引擎记录了引入过的库）：
        // 读库入口的 `词库信息` → 菜单（列表）/ 路由（全局路由表）/ 监听（事件订阅）。
        // 库是静态声明的，登记成功无需逐个输出日志，只在失败时提示。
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
