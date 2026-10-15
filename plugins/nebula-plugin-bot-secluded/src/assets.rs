//! 本插件内嵌的机器人词库模板（**编译期内嵌，只读**）。
//!
//! 模板取自 `appfiles` 的 `dic/<Bot>.n`：模板作为内嵌资源常驻程序，
//! 不整体释放到数据目录；机器人启用时按配置拷贝为 `<词库>/dic/dic.n`（见 `ensure_default_dic`）。

use include_dir::{include_dir, Dir};

/// 插件自带的静态资源树（相对 crate 根 `assets/`，内含 `dic/<Bot>.n`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 读取内嵌词库模板（路径相对 `assets/`，如 `dic/SecludedBot.n`）。
pub fn template(rel: &str) -> Option<&'static [u8]> {
    ASSETS
        .get_file(rel.trim_start_matches('/'))
        .map(|f| f.contents())
}

/// 把本插件内嵌的 `assets/dic/**` 词库注册到引擎「资源词库」注册表
/// （注册名去掉 `dic/` 前缀，如 `SecludedBot.n`），供 `@/xxx` 优先引入。
pub fn register_resource_dics() {
    nebula_engine::imports::register_resource_dics_from_dir(&ASSETS, "dic");
}
