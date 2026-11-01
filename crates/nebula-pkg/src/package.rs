use std::path::{Path, PathBuf};

use crate::manifest::{read_manifest, Manifest};

/// 一个已安装的库（磁盘上的目录库或单文件库）。
#[derive(Debug, Clone)]
pub struct Package {
    /// 库全名：`作者/库名`，旧式顶层库是裸名。
    pub name: String,
    pub author: String,
    pub short: String,
    /// 目录库为库目录；单文件库为其父目录。
    pub dir: PathBuf,
    /// 入口文件（目录库 `main.n`，单文件库 `.n`）。
    pub entry: PathBuf,
    pub manifest: Manifest,
    pub files: usize,
    pub size: u64,
    /// 旧式顶层 `pkg/<库名>/` 或 `pkg/<库名>.n`。
    pub legacy: bool,
    /// 入口是单个 `.n` 文件。
    pub single_file: bool,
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
            "module": self.manifest.module,
            "source": self.manifest.source,
            "path": self.manifest.path,
            "desc": self.manifest.desc,
            "dir": self.dir.to_string_lossy(),
            "entry": self.entry.to_string_lossy(),
            "count": self.files,
            "size": self.size,
            "legacy": self.legacy,
            "singleFile": self.single_file,
            "autostart": self.manifest.autostart,
            "dependencies": self.manifest.dependencies,
            "builtin": false,
        })
    }
}

/// 扫描库根下的全部库：作者命名空间、旧式顶层目录库与单文件库。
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
        if md.is_dir() {
            if path.join("main.n").is_file() {
                push_dir_package(&mut out, &path, &name, "", true);
            } else {
                scan_author_namespace(&mut out, &path, &name);
            }
        } else if is_n_file(&path) {
            push_file_package(&mut out, &path, &name, "", true);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn scan_author_namespace(out: &mut Vec<Package>, dir: &Path, author: &str) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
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
        if md.is_dir() {
            if path.join("main.n").is_file() {
                push_dir_package(out, &path, &name, author, false);
            }
        } else if is_n_file(&path) {
            push_file_package(out, &path, &name, author, false);
        }
    }
}

fn push_dir_package(out: &mut Vec<Package>, dir: &Path, short: &str, author: &str, legacy: bool) {
    let manifest = read_manifest(dir).unwrap_or_else(|| Manifest {
        name: short.to_string(),
        author: author.to_string(),
        entry: "main.n".to_string(),
        ..Manifest::default()
    });
    let (files, size) = dir_stats(dir);
    let entry = if manifest.entry.is_empty() {
        "main.n".to_string()
    } else {
        manifest.entry.clone()
    };
    out.push(Package {
        name: full_name(author, short),
        author: if author.is_empty() {
            manifest.author.clone()
        } else {
            author.to_string()
        },
        short: short.to_string(),
        dir: dir.to_path_buf(),
        entry: dir.join(entry),
        manifest,
        files,
        size,
        legacy,
        single_file: false,
    });
}

fn push_file_package(out: &mut Vec<Package>, file: &Path, short: &str, author: &str, legacy: bool) {
    let short = short.strip_suffix(".n").unwrap_or(short);
    let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    out.push(Package {
        name: full_name(author, short),
        author: author.to_string(),
        short: short.to_string(),
        dir: file.parent().unwrap_or(file).to_path_buf(),
        entry: file.to_path_buf(),
        manifest: Manifest {
            name: short.to_string(),
            author: author.to_string(),
            entry: file
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ..Manifest::default()
        },
        files: 1,
        size,
        legacy,
        single_file: true,
    });
}

fn full_name(author: &str, short: &str) -> String {
    if author.is_empty() {
        short.to_string()
    } else {
        format!("{}/{}", author, short)
    }
}

fn is_n_file(path: &Path) -> bool {
    path.extension()
        .map(|e| e.eq_ignore_ascii_case("n"))
        .unwrap_or(false)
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

/// 按库名查找：支持 `作者/库名`、旧式裸名，以及作者命名空间内唯一的短名。
pub fn find(root: &Path, name: &str) -> Result<Package, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("缺少库名".to_string());
    }
    let all = scan(root);
    if let Some(p) = all.iter().find(|p| p.name == name) {
        return Ok(p.clone());
    }
    if name.contains(['/', '\\']) {
        return Err(format!("库不存在：{}（根目录：{}）", name, root.display()));
    }
    let hits: Vec<&Package> = all.iter().filter(|p| p.short == name).collect();
    match hits.len() {
        1 => Ok(hits[0].clone()),
        0 => Err(format!("库不存在：{}（根目录：{}）", name, root.display())),
        _ => Err(format!(
            "库名不唯一，请写全「作者/库名」：{}（候选：{}）",
            name,
            hits.iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join("、")
        )),
    }
}

/// 库列表 JSON（`np list --json` / 面板库管理页共用）。
pub fn list_json(root: &Path) -> serde_json::Value {
    let libs = scan(root);
    serde_json::json!({
        "status": "ok",
        "root": root.to_string_lossy(),
        "count": libs.len(),
        "libs": libs.iter().map(Package::json).collect::<Vec<_>>(),
    })
}

/// 启动器自动载入的库：清单里 `启动 = true` 的库全名（按名称排序）。
pub fn autostart(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = scan(root)
        .into_iter()
        .filter(|p| p.manifest.autostart)
        .map(|p| p.name)
        .collect();
    out.sort();
    out.dedup();
    out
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

    /// 作者命名空间、旧式顶层库与单文件库都能被扫描 / 查找。
    #[test]
    fn scans_author_namespace_and_legacy() {
        let base = temp_dir("scan");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(pkg.join("cjxpj").join("演示库")).unwrap();
        std::fs::write(
            pkg.join("cjxpj").join("演示库").join("nebula.ini"),
            "名称 = 演示库\n作者 = cjxpj\n版本 = 1.0.0\n描述 = 作者库\n启动 = true\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("cjxpj").join("演示库").join("main.n"),
            "\n[f]main\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("cjxpj").join("小工具.n"),
            "\n[公开函数]问候\n你好\n",
        )
        .unwrap();
        std::fs::create_dir_all(pkg.join("旧库")).unwrap();
        std::fs::write(pkg.join("旧库").join("main.n"), "\n[f]main\n").unwrap();
        std::fs::write(pkg.join("单文件.n"), "\n[f]main\n").unwrap();

        let all = scan(&pkg);
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["cjxpj/小工具", "cjxpj/演示库", "单文件", "旧库"]
        );

        let p = find(&pkg, "演示库").expect("short name");
        assert_eq!(p.name, "cjxpj/演示库");
        assert_eq!(p.author, "cjxpj");
        assert_eq!(p.manifest.version, "1.0.0");
        assert!(p.manifest.autostart);
        assert!(find(&pkg, "小工具").is_ok());
        assert!(find(&pkg, "不存在").is_err());
        assert_eq!(autostart(&pkg), vec!["cjxpj/演示库".to_string()]);

        let json = list_json(&pkg);
        assert_eq!(json["count"], 4);
        let _ = std::fs::remove_dir_all(&base);
    }
}
