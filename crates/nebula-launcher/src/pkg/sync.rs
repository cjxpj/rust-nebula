//! 把运行时自带的 `pkg/` 种子同步到程序目录：只同步平铺库。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
        // 平铺库：<pkg>/<库名>/ 含顶层成员 .n
        if !crate::pkg::package::is_package_dir(&from) {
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

/// 归一化仓库地址：去协议、`.git`、尾部斜杠并转小写，用于识别同仓库的旧副本。
pub fn normalize_address(address: &str) -> String {
    let s = address.trim();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.strip_suffix(".git").unwrap_or(s);
    s.trim_end_matches('/').to_ascii_lowercase()
}

fn tight(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 两个库目录是否是同一库的重复副本：文件夹名仅差空白，或同地址且清单名称仅差空白。
fn is_duplicate_pair(a: &Path, a_manifest: &Manifest, b: &Path, b_manifest: &Manifest) -> bool {
    let a_dir = tight(&folder_name(a));
    let b_dir = tight(&folder_name(b));
    if !a_dir.is_empty() && a_dir == b_dir {
        return true;
    }
    let addr_a = normalize_address(&a_manifest.address);
    if addr_a.is_empty() || addr_a != normalize_address(&b_manifest.address) {
        return false;
    }
    let a_name = tight(&a_manifest.name);
    !a_name.is_empty() && a_name == tight(&b_manifest.name)
}

struct DuplicateCandidate {
    path: PathBuf,
    folder: String,
    manifest: Manifest,
    canonical: bool,
    mtime: Option<SystemTime>,
}

fn better_candidate(a: &DuplicateCandidate, b: &DuplicateCandidate) -> bool {
    if a.canonical != b.canonical {
        return a.canonical;
    }
    if a.manifest.version != b.manifest.version {
        return crate::bundle::version_newer(&a.manifest.version, &b.manifest.version);
    }
    a.mtime > b.mtime
}

fn remove_tree_force(path: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            remove_tree_force(&entry.path())?;
        }
        std::fs::remove_dir(path)
    } else {
        if let Err(first) = std::fs::remove_file(path) {
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                if meta.permissions().readonly() {
                    let mut perms = meta.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    let _ = std::fs::set_permissions(path, perms);
                }
            }
            if path.exists() {
                std::fs::remove_file(path)?;
            } else {
                return Err(first);
            }
        }
        Ok(())
    }
}

/// 找出 `keep_dir` 在 `pkg` 根下的重复旧副本（旧目录名带空白、旧安装残留等）。
pub fn stale_duplicate_dirs(pkg_root: &Path, keep_dir: &Path) -> Vec<PathBuf> {
    let Some(keep_manifest) = read_manifest(keep_dir) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(pkg_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let keep_name = folder_name(keep_dir);
    for entry in rd.flatten() {
        let path = entry.path();
        if entry.file_name().to_string_lossy() == keep_name {
            continue;
        }
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_dir() || !crate::pkg::package::is_package_dir(&path) {
            continue;
        }
        let Some(manifest) = read_manifest(&path) else {
            continue;
        };
        if is_duplicate_pair(keep_dir, &keep_manifest, &path, &manifest) {
            out.push(path);
        }
    }
    out
}

/// 清理 `pkg` 下同一库的重复副本，保留规范目录（优先无空白目录名 / 更高版本）；返回被删除目录名。
pub fn cleanup_duplicate_libs(pkg_root: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(pkg_root) else {
        return Vec::new();
    };
    let mut libs: Vec<DuplicateCandidate> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_dir() || !crate::pkg::package::is_package_dir(&path) {
            continue;
        }
        let Some(manifest) = read_manifest(&path) else {
            continue;
        };
        let folder = folder_name(&path);
        let canonical = folder == tight(&manifest.name);
        libs.push(DuplicateCandidate {
            path,
            folder,
            manifest,
            canonical,
            mtime: md.modified().ok(),
        });
    }
    let n = libs.len();
    let mut keep = vec![true; n];
    let mut removed = Vec::new();
    for i in 0..n {
        if !keep[i] {
            continue;
        }
        let mut best = i;
        for j in (i + 1)..n {
            if !keep[j] {
                continue;
            }
            if !is_duplicate_pair(
                &libs[i].path,
                &libs[i].manifest,
                &libs[j].path,
                &libs[j].manifest,
            ) {
                continue;
            }
            if better_candidate(&libs[j], &libs[best]) {
                best = j;
            }
        }
        for j in (i + 1)..n {
            if !keep[j] || j == best {
                continue;
            }
            if !is_duplicate_pair(
                &libs[i].path,
                &libs[i].manifest,
                &libs[j].path,
                &libs[j].manifest,
            ) {
                continue;
            }
            if remove_tree_force(&libs[j].path).is_ok() {
                keep[j] = false;
                removed.push(libs[j].folder.clone());
            }
        }
        if best != i
            && remove_tree_force(&libs[i].path).is_ok() {
                keep[i] = false;
                removed.push(libs[i].folder.clone());
            }
    }
    removed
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
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.starts_with('_') {
                continue;
            }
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
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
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

    /// 旧目录名带空格的副本会被清理，保留规范目录名（无空白）的新版本库。
    #[test]
    fn cleanup_removes_whitespace_duplicate() {
        let base = temp_dir("dup");
        let pkg = base.join("pkg");
        let old = pkg.join("QQ 官方机器人");
        let new = pkg.join("QQ官方机器人");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(
            old.join("nebula.ini"),
            "名称 = QQ 官方机器人\n版本 = 3.0.0\n地址 = github.com/cjxpj/nebula-qq\n",
        )
        .unwrap();
        std::fs::write(old.join("main.n"), "\n[f]main\n").unwrap();
        std::fs::write(
            new.join("nebula.ini"),
            "名称 = QQ 官方机器人\n版本 = 3.5.26\n地址 = github.com/cjxpj/nebula-qq\n",
        )
        .unwrap();
        std::fs::write(new.join("main.n"), "\n[f]main\n").unwrap();

        let removed = cleanup_duplicate_libs(&pkg);
        assert_eq!(removed, vec!["QQ 官方机器人".to_string()]);
        assert!(!old.exists());
        assert!(new.exists());

        // 同名副本已被清理后再次执行不产生变更。
        assert!(cleanup_duplicate_libs(&pkg).is_empty());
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

    /// `_` 前缀目录（如库的 `_测试/`）不随内置库释放到用户数据目录。
    #[test]
    fn sync_skips_underscore_test_dir() {
        let base = temp_dir("underscore");
        let src = base.join("src-pkg");
        let dst = base.join("dst-pkg");
        let dir = src.join("演示库");
        let tests = dir.join("_测试");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(dir.join("nebula.ini"), "名称 = 演示库\n版本 = 1.0.0\n").unwrap();
        std::fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
        std::fs::write(tests.join("模块.n"), "\n[测试]甲\n$断言 相等 1 1$\n").unwrap();

        assert_eq!(sync_packages(&src, &dst), vec!["演示库"]);
        assert!(dst.join("演示库").join("main.n").is_file());
        assert!(
            !dst.join("演示库").join("_测试").exists(),
            "_测试 不应被释放到目标 pkg"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
