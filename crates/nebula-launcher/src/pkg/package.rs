use std::path::{Path, PathBuf};

use crate::pkg::manifest::{read_manifest, Manifest};

/// 目录是否为词库包：含至少一个顶层成员 .n（目录即包，无固定入口文件）。
pub fn is_package_dir(dir: &Path) -> bool {
    nebula::runtime::dict::imports::is_package_dir(&dir.to_string_lossy())
}

/// 一个已安装的库（磁盘上的目录库）。
#[derive(Debug, Clone)]
pub struct Package {
    /// 库名：文件夹名。
    pub name: String,
    /// 清单里的作者元信息；平铺库没有作者目录。
    pub author: String,
    pub short: String,
    /// 库目录。
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub files: usize,
    pub size: u64,
}

impl Package {
    /// 面板 / CLI 使用的 JSON 表示。
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "author": self.author,
            "short": self.short,
            "title": if self.manifest.name.is_empty() { &self.short } else { &self.manifest.name },
            "version": self.manifest.version,
            "address": self.manifest.address,
            "desc": self.manifest.desc,
            "icon": self.manifest.icon,
            "dir": self.dir.to_string_lossy(),
            "count": self.files,
            "size": self.size,
            "dependencies": self.manifest.dependencies,
            "builtin": false,
        })
    }
}

/// 扫描库根下的全部库：只认顶层含成员 .n 的目录。其它目录（含 `@` 开头）与散落 `.n` 一律忽略。
pub fn scan(root: &Path) -> Vec<Package> {
    let mut out: Vec<Package> = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_dir() {
            continue;
        }
        if name.starts_with('@') {
            // `@` 保留给引擎语法，不作库目录。
            continue;
        }
        if is_package_dir(&path) {
            push_dir_package(&mut out, &path, &name);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn push_dir_package(out: &mut Vec<Package>, dir: &Path, name: &str) {
    let manifest = read_manifest(dir).unwrap_or_else(|| Manifest {
        name: name.to_string(),
        ..Manifest::default()
    });
    let (files, size) = dir_stats(dir);
    out.push(Package {
        name: name.to_string(),
        author: manifest.author.clone(),
        short: name.to_string(),
        dir: dir.to_path_buf(),
        manifest,
        files,
        size,
    });
}

fn dir_stats(dir: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut size = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.starts_with('_') {
                continue;
            }
            let p = e.path();
            let Ok(md) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if md.file_type().is_symlink() {
                continue;
            }
            if md.is_dir() {
                stack.push(p);
            } else if md.is_file() {
                files += 1;
                size = size.saturating_add(md.len());
            }
        }
    }
    (files, size)
}

/// 按库名查找：库名就是文件夹名。
pub fn find(root: &Path, name: &str) -> Result<Package, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("缺少库名".to_string());
    }
    if name.contains(['/', '\\']) {
        return Err(format!("库名不能包含路径分隔符：{name}"));
    }
    let all = scan(root);
    let found = all.into_iter().find(|p| p.name == name);
    found.ok_or_else(|| format!("库不存在：{}（根目录：{}）", name, root.display()))
}

/// 库列表 JSON（`list --json` / 面板库管理页共用）。
pub fn list_json(root: &Path) -> serde_json::Value {
    let libs = scan(root);
    serde_json::json!({
        "status": "ok",
        "root": root.to_string_lossy(),
        "count": libs.len(),
        "libs": libs.iter().map(Package::json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_scan_{}_{}_{}",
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

    /// 只扫描平铺目录库；散落 `.n` 与嵌套作者目录都不再识别。
    #[test]
    fn scans_flat_directories_only() {
        let base = temp_dir("scan");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(pkg.join("演示库")).unwrap();
        std::fs::write(
            pkg.join("演示库").join("nebula.ini"),
            "名称 = 演示库\n作者 = cjxpj\n版本 = 1.0.0\n描述 = 示例\n",
        )
        .unwrap();
        std::fs::write(pkg.join("演示库").join("main.n"), "\n[f]main\n").unwrap();
        std::fs::write(pkg.join("单文件.n"), "\n[f]main\n").unwrap();
        // 旧式作者目录不再参与扫描。
        std::fs::create_dir_all(pkg.join("old").join("旧库")).unwrap();
        std::fs::write(
            pkg.join("old").join("旧库").join("main.n"),
            "\n[f]main\n",
        )
        .unwrap();
        std::fs::create_dir_all(pkg.join("普通目录")).unwrap();

        let all = scan(&pkg);
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["演示库"]);

        let p = find(&pkg, "演示库").unwrap();
        assert_eq!(p.author, "cjxpj");
        assert_eq!(p.short, "演示库");
        assert!(find(&pkg, "单文件").is_err());
        assert!(find(&pkg, "旧库").is_err());
        assert!(find(&pkg, "old/旧库").is_err());
        assert!(find(&pkg, "不存在").is_err());

        let json = list_json(&pkg);
        assert_eq!(json["count"], 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 目录即包：只有普通 `.n` 成员、没有 main.n 的目录也识别为库。
    #[test]
    fn scans_library_without_main_n() {
        let base = temp_dir("nomain");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(pkg.join("无入口库")).unwrap();
        std::fs::write(pkg.join("无入口库").join("工具.n"), "\n[公开函数]问候\n你好\n").unwrap();
        // 只有 `_` 开头成员的文件不算库。
        std::fs::create_dir_all(pkg.join("仅私有")).unwrap();
        std::fs::write(pkg.join("仅私有").join("_隐藏.n"), "\n[f]main\n").unwrap();
        std::fs::create_dir_all(pkg.join("空目录")).unwrap();

        let all = scan(&pkg);
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["无入口库"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `@` 开头的目录保留给引擎语法，不参与库扫描。
    #[test]
    fn ignores_at_prefixed_directory() {
        let base = temp_dir("at");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(pkg.join("@bob").join("演示库")).unwrap();
        std::fs::write(
            pkg.join("@bob").join("演示库").join("main.n"),
            "\n[f]main\n",
        )
        .unwrap();

        assert!(scan(&pkg).is_empty());
        assert!(find(&pkg, "@bob/演示库").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
