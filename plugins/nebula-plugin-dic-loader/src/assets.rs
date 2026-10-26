use std::path::Path;

use include_dir::{include_dir, Dir};

pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 把全部库种子写入全局库根 <程序目录>/pkg；返回被更新（新建或版本变化）的库名列表。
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

/// 是否需要更新：目标缺 nebula.ini、版本 不同、或源中任一文件在目标中缺失。
fn need_update(files: &[(String, String)], target: &Path) -> bool {
    for (rel, content) in files {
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
