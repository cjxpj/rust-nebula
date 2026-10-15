//! 本插件内嵌的静态资源（**编译期内嵌**）。
//!
//! 归属控制面板的部分：控制面板前端（`dic/public/opui/**`）与管理面板
//! 启动所需的模板文件（`dic/system/**`、`dic/websocket/**`、`dic/public/**`）。
//! 发布时不再需要外部 `assets/` 目录：前端由内存直接托管，模板在启动时释放到应用/数据目录。

use include_dir::{include_dir, Dir};
use std::path::Path;

/// 插件自带的静态资源树（相对 crate 根 `assets/`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 读取内嵌文件（路径相对 `assets/`，以 `/` 分隔）。
pub fn read(rel: &str) -> Option<&'static [u8]> {
    ASSETS
        .get_file(rel.trim_start_matches('/'))
        .map(|f| f.contents())
}

/// 控制面板前端资源（`dic/public/opui/<rel>`）。
pub fn frontend(rel: &str) -> Option<&'static [u8]> {
    read(&format!("dic/public/opui/{}", rel.trim_start_matches('/')))
}

/// 缺失时把内嵌文件释放到 `dest`（自动创建父目录）。
pub fn release_if_missing(embedded: &str, dest: &str) {
    if Path::new(dest).exists() {
        return;
    }
    let Some(data) = read(embedded) else {
        return;
    };
    if let Some(parent) = Path::new(dest).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(dest, data);
}
