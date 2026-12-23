//! 启动完成后的默认文件处理：只在启动词库执行完毕、数据目录确定之后运行。
//!
//! 规则：
//! - 首次初始化（数据目录里还没有核心 `private/`）：一次性生成全部默认文件；
//! - 已初始化：只校验模板文件是否齐全，缺任何一个直接报错，不补写、不覆盖。

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct DefaultsReport {
    pub working_dir: String,
    pub source: String,
    pub copied: Vec<String>,
    pub kept: usize,
}

impl DefaultsReport {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "workingDir": self.working_dir,
            "source": self.source,
            "copied": self.copied,
            "copiedCount": self.copied.len(),
            "kept": self.kept,
        })
    }
}

/// 首次初始化时生成默认文件，已初始化时校验文件齐全（缺失即报错）。
pub fn load_defaults() -> Result<DefaultsReport, String> {
    let program = nebula::base::paths::program_dir_path();
    let source = default_template_dir(&program);
    let dest = nebula::base::paths::app_dir_path();
    load_defaults_from(&source, &dest)
}

/// 显式指定模板目录与工作目录（测试 / 自定义运行时）。
pub fn load_defaults_from(source: &Path, dest: &Path) -> Result<DefaultsReport, String> {
    if !source.is_dir() {
        return Err(format!("默认文件模板不存在：{}", source.display()));
    }
    let mut report = DefaultsReport {
        working_dir: dest.to_string_lossy().into_owned(),
        source: source.to_string_lossy().into_owned(),
        ..DefaultsReport::default()
    };
    // 数据目录可能在启动词库阶段就被日志 / 数据库 / 库索引写入创建，因此以核心目录
    // `private/system` 判定是否首次初始化：没有才一键全部生成，已有则只校验。
    if !dest.join("private").join("system").is_dir() {
        std::fs::create_dir_all(dest)
            .map_err(|e| format!("创建工作目录失败（{}）：{e}", dest.display()))?;
        copy_missing(source, source, dest, &mut report)?;
        return Ok(report);
    }
    let mut missing = Vec::new();
    collect_missing(source, source, dest, &mut missing, &mut report)?;
    if !missing.is_empty() {
        return Err(format!(
            "数据目录缺少默认文件（{}）：{}",
            dest.display(),
            missing.join("、")
        ));
    }
    Ok(report)
}

fn copy_missing(
    root: &Path,
    dir: &Path,
    dest: &Path,
    report: &mut DefaultsReport,
) -> Result<(), String> {
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("读取默认文件目录失败（{}）：{e}", dir.display()))?;
    for e in rd {
        let e = e.map_err(|e| e.to_string())?;
        let from = e.path();
        let name = e.file_name();
        let md = std::fs::symlink_metadata(&from).map_err(|e| e.to_string())?;
        if md.file_type().is_symlink() {
            continue;
        }
        let to = dest.join(&name);
        if md.is_dir() {
            std::fs::create_dir_all(&to)
                .map_err(|e| format!("创建目录失败（{}）：{e}", to.display()))?;
            copy_missing(root, &from, &to, report)?;
            continue;
        }
        if !md.is_file() {
            continue;
        }
        let rel = from
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| name.to_string_lossy().into_owned());
        match std::fs::symlink_metadata(&to) {
            Ok(tmd) if tmd.is_dir() => {
                return Err(format!(
                    "默认文件与已有文件夹同名，无法写入：{}",
                    to.display()
                ))
            }
            Ok(_) => report.kept += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
                }
                std::fs::copy(&from, &to).map_err(|e| {
                    format!(
                        "复制默认文件失败（{} -> {}）：{e}",
                        from.display(),
                        to.display()
                    )
                })?;
                report.copied.push(rel);
            }
            Err(e) => return Err(format!("检查目标文件失败（{}）：{e}", to.display())),
        }
    }
    Ok(())
}

/// 已初始化的数据目录：逐个模板文件检查是否齐全，缺的收集起来，不做任何写入。
fn collect_missing(
    root: &Path,
    dir: &Path,
    dest: &Path,
    missing: &mut Vec<String>,
    report: &mut DefaultsReport,
) -> Result<(), String> {
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("读取默认文件目录失败（{}）：{e}", dir.display()))?;
    for e in rd {
        let e = e.map_err(|e| e.to_string())?;
        let from = e.path();
        let md = std::fs::symlink_metadata(&from).map_err(|e| e.to_string())?;
        if md.file_type().is_symlink() {
            continue;
        }
        let rel = from
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| e.file_name().to_string_lossy().into_owned());
        let to = dest.join(&rel);
        if md.is_dir() {
            // 目录缺失时继续向下遍历，报出具体缺哪个文件。
            collect_missing(root, &from, dest, missing, report)?;
            continue;
        }
        if !md.is_file() {
            continue;
        }
        if to.is_file() {
            report.kept += 1;
        } else {
            missing.push(rel);
        }
    }
    Ok(())
}

/// 默认模板目录（程序目录下的 `pkg/初始化/资源/默认`）。
pub fn default_template_dir(program_dir: &Path) -> PathBuf {
    program_dir.join("pkg").join("初始化").join("资源").join("默认")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_defaults_{}_{}_{}",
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

    fn write_template(base: &Path) -> PathBuf {
        let src = base.join("defaults");
        std::fs::create_dir_all(src.join("private/system")).unwrap();
        std::fs::create_dir_all(src.join("public")).unwrap();
        std::fs::write(src.join("private/system/router.n"), "路由\n").unwrap();
        std::fs::write(src.join("public/index.wn"), "首页\n").unwrap();
        src
    }

    /// 首次初始化：核心目录不存在时一次性生成全部默认文件。
    #[test]
    fn creates_all_files_on_first_init() {
        let base = temp_dir("first");
        let src = write_template(&base);
        let dest = base.join("Nebula");

        let report = load_defaults_from(&src, &dest).expect("首次初始化应生成默认文件");
        assert!(dest.join("private/system/router.n").is_file());
        assert!(dest.join("public/index.wn").is_file());
        assert_eq!(report.copied.len(), 2, "{report:?}");
        assert_eq!(report.kept, 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 已初始化：缺文件直接报错，不生成、不覆盖已有文件。
    #[test]
    fn missing_files_after_init_is_error() {
        let base = temp_dir("missing_files");
        let src = write_template(&base);
        let dest = base.join("Nebula");
        std::fs::create_dir_all(dest.join("private/system")).unwrap();
        std::fs::write(dest.join("private/system/router.n"), "用户路由\n").unwrap();

        let err = load_defaults_from(&src, &dest).expect_err("缺文件应报错");
        assert!(err.contains("public/index.wn"), "{err}");
        assert!(
            !dest.join("public/index.wn").exists(),
            "缺文件不应被生成：{err}"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("private/system/router.n")).unwrap(),
            "用户路由\n",
            "已有文件不应被覆盖"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 已初始化且文件齐全：只校验，不写入。
    #[test]
    fn complete_dir_is_kept() {
        let base = temp_dir("complete");
        let src = write_template(&base);
        let dest = base.join("Nebula");
        std::fs::create_dir_all(dest.join("private/system")).unwrap();
        std::fs::create_dir_all(dest.join("public")).unwrap();
        std::fs::write(dest.join("private/system/router.n"), "用户路由\n").unwrap();
        std::fs::write(dest.join("public/index.wn"), "用户首页\n").unwrap();

        let report = load_defaults_from(&src, &dest).expect("齐全时不应报错");
        assert!(report.copied.is_empty());
        assert_eq!(report.kept, 2);
        assert_eq!(
            std::fs::read_to_string(dest.join("public/index.wn")).unwrap(),
            "用户首页\n"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 启动前只写了 private/库索引.json（还没有 private/system）：仍按首次初始化生成默认文件，保留已有索引。
    #[test]
    fn index_only_private_still_initializes_defaults() {
        let base = temp_dir("index_only");
        let src = write_template(&base);
        let dest = base.join("Nebula");
        std::fs::create_dir_all(dest.join("private")).unwrap();
        std::fs::write(dest.join("private/库索引.json"), "{\"version\":1}").unwrap();

        let report = load_defaults_from(&src, &dest).expect("应仍按首次初始化生成默认文件");
        assert!(dest.join("private/system/router.n").is_file());
        assert!(dest.join("public/index.wn").is_file());
        assert_eq!(report.copied.len(), 2, "{report:?}");
        assert_eq!(
            std::fs::read_to_string(dest.join("private/库索引.json")).unwrap(),
            "{\"version\":1}",
            "已有索引不应被覆盖"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 模板不存在时给出明确错误（启动器只提示，不阻断服务）。
    #[test]
    fn missing_template_is_error() {
        let base = temp_dir("missing");
        assert!(load_defaults_from(&base.join("nope"), &base.join("data")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
