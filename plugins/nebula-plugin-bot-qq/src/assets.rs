//! 本插件内嵌的机器人词库模板（**编译期内嵌，只读**）。
//!
//! `dic/<Bot>.n` 模板：模板作为内嵌资源常驻程序，
//! 不整体释放到数据目录；机器人启用时按配置拷贝为 `<词库>/dic/dic.n`（见 `runtime::ensure_bot_dic`）。

use include_dir::{include_dir, Dir};

/// 插件自带的静态资源树（相对 crate 根 `assets/`，内含 `dic/<Bot>.n`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 读取内嵌词库模板（路径相对 `assets/`，如 `dic/QQBot.n`）。
pub fn template(rel: &str) -> Option<&'static [u8]> {
    ASSETS
        .get_file(rel.trim_start_matches('/'))
        .map(|f| f.contents())
}

/// 把本插件内嵌的 `assets/dic/**` 词库注册到引擎「资源词库」注册表
/// （注册名去掉 `dic/` 前缀，如 `QQBot.n` / `NapCatBot.n`），供 `@/xxx` 优先引入。
pub fn register_resource_dics() {
    nebula_engine::imports::register_resource_dics_from_dir(&ASSETS, "dic");
}

/// 确保本插件词库库（`assets/lib/**`）已预编译并登记为「自动引入库」（进程内幂等）。
///
/// 插件 `init` 会调用一次 [`nebula_engine::imports::register_plugin_lib`]；
/// 此处再兜底一次，覆盖未经过 `init` 的执行路径（如插件自身的单元测试）。
pub fn ensure_plugin_lib() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        // 词库库依赖引擎内置函数（`$插件变量$` / `$JSON存$` / `$访问$` 等）；
        // 未创建 `Engine` 的调用路径（如插件自身的单元测试）需显式初始化（幂等）。
        nebula_engine::init();
        nebula_engine::imports::register_plugin_lib("bot-qq", &ASSETS);
    });
}
