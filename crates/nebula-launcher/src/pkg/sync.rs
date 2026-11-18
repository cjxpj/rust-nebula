//! 把运行时自带的 `pkg/` 种子同步到程序目录：只同步平铺库。

use std::path::{Path, PathBuf};

use crate::pkg::manifest::{read_manifest, Manifest};

/// 把源目录里的平铺库同步到目标 `pkg/`：目标缺失 / 版本变化 / 文件缺失时整库覆盖。
/// 返回被更新的库名。源与目标是同一目录时为空操作。
pub fn sync_packages(src: &Path, dst: &Path) -> Vec<String> {
    if !src.is_dir() {
        return Vec::new();
    }
    if same_dir(src, dst) {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(src) else {
        return Vec::new();
    };
    let mut updated = Vec::new();
    for e in rd.flatten() {
        let from = e.path();
        let Ok(md) = std::fs::symlink_metadata(&from) else {
            continue;
        };
        if !md.is_dir() {
            continue;
        }
        let Some(name) = from.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if name.starts_with('.') || name.starts_with('@') {
            continue;
        }
        // 平铺库：<pkg>/<库名>/main.n
        if !from.join("main.n").is_file() {
            continue;
        }
        let Some(manifest) = read_manifest(&from) else {
            continue;
        };
        let to = dst.join(&name);
        if need_sync(&from, &to, &manifest) && copy_tree(&from, &to).is_ok() {
            updated.push(name);
        }
    }
    updated
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn need_sync(src: &Path, dst: &Path, manifest: &Manifest) -> bool {
    let Some(dst_manifest) = read_manifest(dst) else {
        return true;
    };
    if !manifest.version.is_empty() && manifest.version != dst_manifest.version {
        return true;
    }
    if manifest.version.is_empty() && manifest.name != dst_manifest.name {
        return true;
    }
    collect_files(src)
        .iter()
        .any(|rel| !dst.join(rel).is_file())
}

fn collect_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(md) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if md.file_type().is_symlink() {
                continue;
            }
            if md.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(dir) {
                out.push(rel.to_path_buf());
            }
        }
    }
    out
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let from = e.path();
        let to = dst.join(e.file_name());
        let md = std::fs::symlink_metadata(&from)?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_sync_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 旧式作者目录（嵌套目录）不再同步。
    #[test]
    fn sync_ignores_nested_author_directory() {
        let base = temp_dir("nested");
        let src = base.join("src-pkg");
        let dst = base.join("dst-pkg");
        let lib = src.join("old").join("演示库");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("nebula.ini"), "名称 = 演示库\n版本 = 1.0.0\n").unwrap();
        std::fs::write(lib.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();

        assert!(sync_packages(&src, &dst).is_empty());
        assert!(!dst.join("old").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 平铺库按目标目录结构同步。
    #[test]
    fn sync_flat_package() {
        let base = temp_dir("flat");
        let src = base.join("src-pkg");
        let dst = base.join("dst-pkg");
        let dir = src.join("演示库");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nebula.ini"), "名称 = 演示库\n版本 = 1.0.0\n").unwrap();
        std::fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();

        let updated = sync_packages(&src, &dst);
        assert_eq!(updated, vec!["演示库"]);
        assert!(dst.join("演示库").join("main.n").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 源与目标同一目录时不做任何事（避免自我覆盖）。
    #[test]
    fn sync_same_dir_is_noop() {
        let base = temp_dir("same");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(pkg.join("演示库")).unwrap();
        std::fs::write(
            pkg.join("演示库").join("nebula.ini"),
            "名称 = 演示库\n版本 = 1.0.0\n",
        )
        .unwrap();
        std::fs::write(pkg.join("演示库").join("main.n"), "\n[f]main\n").unwrap();
        assert!(sync_packages(&pkg, &pkg).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
