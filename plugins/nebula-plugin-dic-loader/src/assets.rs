//! 库加载器内嵌的**机器人库资产**（**编译期内嵌，只读**）。
//!
//! - `assets/pkg/<库名>/**`：**库**（库名 = 子目录名，如 `QQ官方机器人` / `NapCat机器人` / `飞书机器人` / `Secluded机器人` / `云湖机器人`）
//!   - 根下 `*.n`（含内部模块目录，如 `协议/main.n` / `用户端/main.n`）：库词库 —— 释放到 `<应用数据目录>/pkg/<库名>/`，词库侧 `$引入 <库名>$` 生效；
//!   - `资源/**`：资源词库（默认词库模板，如 `QQ默认词库.n`）—— 注册名去掉 `资源/` 前缀，
//!     同时随库释放到磁盘 `pkg/<库名>/资源/**`（供库的 `[f]初始化` 读取模板生成用户词库）。
//!
//! 机器人库的内部模块（协议实现 / 用户侧发送类如 `用户端/`）都放在**各自的库目录内**
//! （`pkg/<库名>/<模块>/main.n`），由库入口按需 `$引入 <库名>/<模块>$`，不再自动并入其它词库。
//! 资产里不再有插件级 `assets/lib`：唯一的 `lib/` 是引擎释放到 `<应用数据目录>/lib` 的
//! **全局自动引入库**（编译任何词库时自动并入）。
//!
//! 各处登记由 [`nebula_engine::imports::register_lib_packages`] 在 `init` 一行完成。
//!
//! **启动时把种子释放到全局库根 `<程序目录>/pkg`**（[`sync`]，由
//! [`crate::DicLoaderPlugin::init`] 调用，早于任何插件 `start`，因此启动词库里的
//! `$引入 <库名>$` 直接命中磁盘）。运行期**不再回退内存种子**：`pkg/` 只读磁盘。
//! 版本号相同则保留本地内容（用户改动不会被覆盖），版本不同或文件缺失才整体更新。

use std::path::Path;

use include_dir::{include_dir, Dir};

/// 库加载器自带的静态资源树（相对 crate 根 `assets/`，内含 `pkg/<库名>/…`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 把全部库种子写入**全局库根** `<程序目录>/pkg`；返回被更新（新建或版本变化）的库名列表。
///
/// 由插件 `init` 调用一次。种子来源：各插件 `init` 经
/// [`nebula_engine::imports::register_lib_packages`] 登记的 `pkg/<库名>/**`（库名 = 子目录名）。
/// 版本号相同且文件齐全时保留本地内容。
pub fn sync(root: &Path) -> Vec<String> {
    let items = nebula_engine::imports::lib_seed_files();

    let mut updated: Vec<String> = Vec::new();
    for (name, files) in items {
        if name.is_empty() || files.is_empty() {
            continue;
        }
        let target = root.join(&name);
        if need_update(&files, &target) {
            let _ = std::fs::create_dir_all(&target);
            write_all(&files, &target);
            if !updated.contains(&name) {
                updated.push(name);
            }
        }
    }
    updated
}

/// 是否需要更新：目标缺 `nebula.ini`、`版本` 不同、或源中任一文件在目标中缺失。
fn need_update(files: &[(String, String)], target: &Path) -> bool {
    for (rel, content) in files {
        // 库清单：版本不同 / 目标缺失即整体更新。
        if rel == crate::meta::MANIFEST_FILE {
            let dst = target.join(rel);
            if !dst.is_file() {
                return true;
            }
            let dst_bytes = std::fs::read(&dst).unwrap_or_default();
            let dst_text = String::from_utf8_lossy(&dst_bytes);
            match (
                crate::meta::manifest_version(content),
                crate::meta::manifest_version(&dst_text),
            ) {
                (Some(a), Some(b)) if a != b => return true,
                (Some(_), None) => return true,
                _ => {}
            }
        }
    }
    for (rel, _) in files {
        if !target.join(rel).is_file() {
            return true;
        }
    }
    false
}

/// 把一批文件整棵写入目标目录（覆盖）。
fn write_all(files: &[(String, String)], target: &Path) {
    for (rel, content) in files {
        let p = target.join(rel);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&p, content);
    }
}
