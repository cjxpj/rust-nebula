//! 库加载器内嵌的**机器人库资产**（**编译期内嵌，只读**）。
//!
//! - `assets/pkg/<库名>/**`：**库**（库名 = 子目录名，如 `bot-qq` / `bot-napcat` / `bot-feishu` / `bot-secluded` / `bot-yunhu`）
//!   - 根下 `*.n`（含内部模块目录，如 `protocol/main.n` / `client/main.n`）：库词库 —— 释放到 `<应用数据目录>/pkg/<库名>/`，词库侧 `$引入 <库名>$` 生效；
//!   - `res/**`：资源词库（默认词库模板，如 `QQBot.n`）—— 注册名去掉 `res/` 前缀，
//!     同时随库释放到磁盘 `pkg/<库名>/res/**`（供库的 `[f]初始化` 读取模板生成用户词库）。
//!
//! 机器人库的内部模块（协议实现 / 用户侧发送类如 `client/`）都放在**各自的库目录内**
//! （`pkg/<库名>/<模块>/main.n`），由库入口按需 `$引入 <库名>/<模块>$`，不再自动并入其它词库。
//! 资产里不再有插件级 `assets/lib`：唯一的 `lib/` 是引擎释放到 `<应用数据目录>/lib` 的
//! **全局自动引入库**（编译任何词库时自动并入）。
//!
//! 各处登记由 [`nebula_engine::imports::register_lib_packages`] 在 `init` 一行完成。
//! **启动时不再把种子释放到本地**：`$引入 <库名>$` 时本地 `pkg/<库名>/` 优先，
//! 本地没有的文件直接用内存种子（引擎 `imports::read_app_bytes`）。
//! [`sync`] 仅保留给测试 / 需要显式落盘的场景。

use std::path::Path;

use include_dir::{include_dir, Dir};

/// 库加载器自带的静态资源树（相对 crate 根 `assets/`，内含 `pkg/<库名>/…`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 把全部库种子**显式**写入**库根目录**（= `<应用数据目录>/pkg`）；返回被更新的库名列表。
///
/// 生产启动流程不再调用（内置库不落盘，见模块文档）；供测试或需要把种子落盘的场景使用。
/// 种子来源：各插件 `init` 经 [`nebula_engine::imports::register_lib_packages`] 登记的
/// `pkg/<库名>/**`（库名 = 子目录名）。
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

/// 是否需要更新：目标缺 `main.n`、`版本` 不同、或源中任一文件在目标中缺失。
///
/// 版本判定只对本级含 `main.n` 的目录生效（内部子库目录按文件级一致性检查）。
fn need_update(files: &[(String, String)], target: &Path) -> bool {
    for (rel, content) in files {
        if !(rel == "main.n" || rel.ends_with("/main.n")) {
            continue;
        }
        let dst_main = target.join(rel);
        if !dst_main.is_file() {
            return true;
        }
        let dst_bytes = std::fs::read(&dst_main).unwrap_or_default();
        match (version_of(content), version_of_bytes(&dst_bytes)) {
            (Some(a), Some(b)) if a != b => return true,
            // 源有版本、目标读不到（如用户删掉了词库信息）→ 更新。
            (Some(_), None) => return true,
            _ => {}
        }
    }
    for (rel, _) in files {
        if !target.join(rel).is_file() {
            return true;
        }
    }
    false
}

/// 读取 `main.n` 词库信息的 `版本`（空视为无版本）。
fn version_of(text: &str) -> Option<String> {
    let dic = nebula_engine::runner::NebulaDic::from_text("main.n", text);
    let info = dic.read_info_all().ok()?;
    let v = info
        .get("版本")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn version_of_bytes(bytes: &[u8]) -> Option<String> {
    version_of(&String::from_utf8_lossy(bytes))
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
