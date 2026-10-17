//! 本插件内嵌的静态资源（**编译期内嵌，只读**）。
//!
//! 归属控制面板业务侧的部分：内置文档（`docs/**`）、AI 技能（`skills/**`）、
//! 内置字体（`font.ttf.gz`）与示例词库（`dic/utils`、`dic/cloudtool`）。
//!
//! `docs`/`skills`/`dic` 一律**从内嵌资源直接读取**，不释放到数据目录；
//! 仅字体（`font.ttf.gz`）在启动时解压为 `<数据目录>/private/ttf/font.ttf`（引擎 `$画布$` 按路径加载）。

use std::io::Read as _;
use std::path::Path;

use include_dir::{include_dir, Dir};

/// 插件自带的静态资源树（相对 crate 根 `assets/`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 读取内嵌文件（路径相对 `assets/`，以 `/` 分隔）。
pub fn read(rel: &str) -> Option<&'static [u8]> {
    ASSETS
        .get_file(rel.trim_start_matches('/'))
        .map(|f| f.contents())
}

/// 列出 `prefix` 目录下（含各级子目录）的全部文件，返回相对 `assets/` 根的路径（以 `/` 分隔），按路径排序。
pub fn list(prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(dir) = ASSETS.get_dir(prefix.trim_matches('/')) {
        collect(dir, &mut out);
    }
    out.sort();
    out
}

fn collect(dir: &Dir, out: &mut Vec<String>) {
    for f in dir.files() {
        out.push(f.path().to_string_lossy().replace('\\', "/"));
    }
    for d in dir.dirs() {
        collect(d, out);
    }
}

/// 解压内嵌 `font.ttf.gz` 为 `<root>/private/ttf/font.ttf`。
pub fn ensure_font(root: &Path) {
    let dest = root.join("private/ttf/font.ttf");
    if dest.exists() {
        return;
    }
    let Some(gz) = read("font.ttf.gz") else {
        return;
    };
    let mut out = Vec::new();
    if flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut out)
        .is_err()
    {
        return;
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&dest, &out);
}
