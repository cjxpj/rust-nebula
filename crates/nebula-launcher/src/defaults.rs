//! 启动完成后的默认文件加载：只在 `start.n` 执行完毕、工作目录确定之后运行。
//!
//! 模板来源是 `<程序目录>/pkg/cjxpj/初始化/资源/默认/`；按**文件**补齐，已存在的文件保留
//! 用户改动。这样即使 `<工作目录>/private` / `public` 已存在但缺文件，也会补齐，
//! 而不是像旧的整目录判断那样跳过。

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

/// 从程序目录的模板库加载默认文件到当前应用数据目录（`数据目录` 系统变量的落点）。
pub fn load_defaults() -> Result<DefaultsReport, String> {
    let program = nebula::layout::program_dir_path();
    let source = program
        .join("pkg")
        .join("cjxpj")
        .join("初始化")
        .join("资源")
        .join("默认");
    let dest = nebula::layout::app_dir_path();
    load_defaults_from(&source, &dest)
}

/// 显式指定模板目录与工作目录（测试 / 自定义运行时）。
pub fn load_defaults_from(source: &Path, dest: &Path) -> Result<DefaultsReport, String> {
    if !source.is_dir() {
        return Err(format!("默认文件模板不存在：{}", source.display()));
    }
    std::fs::create_dir_all(dest)
        .map_err(|e| format!("创建工作目录失败（{}）：{e}", dest.display()))?;
    let mut report = DefaultsReport {
        working_dir: dest.to_string_lossy().into_owned(),
        source: source.to_string_lossy().into_owned(),
        ..DefaultsReport::default()
    };
    copy_missing(source, source, dest, &mut report)?;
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

/// 默认模板目录（程序目录下的 `pkg/cjxpj/初始化/资源/默认`）。
pub fn default_template_dir(program_dir: &Path) -> PathBuf {
    program_dir
        .join("pkg")
        .join("cjxpj")
        .join("初始化")
        .join("资源")
        .join("默认")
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

    /// 已存在的文件夹不会阻止缺失文件补齐；已存在的文件保留用户改动。
    #[test]
    fn fills_missing_files_inside_existing_dirs() {
        let base = temp_dir("merge");
        let src = base.join("defaults");
        let dest = base.join("NebulaData");
        std::fs::create_dir_all(src.join("private/system")).unwrap();
        std::fs::create_dir_all(src.join("public")).unwrap();
        std::fs::write(src.join("private/system/config.yaml"), "模板\n").unwrap();
        std::fs::write(src.join("private/system/router.n"), "路由\n").unwrap();
        std::fs::write(src.join("public/index.wn"), "首页\n").unwrap();
        std::fs::write(src.join("start.n"), "启动\n").unwrap();

        std::fs::create_dir_all(dest.join("private/system")).unwrap();
        std::fs::write(dest.join("private/system/router.n"), "用户路由\n").unwrap();

        let report = load_defaults_from(&src, &dest).expect("load");
        assert!(dest.join("private/system/config.yaml").is_file());
        assert!(dest.join("public/index.wn").is_file());
        assert!(dest.join("start.n").is_file());
        assert_eq!(
            std::fs::read_to_string(dest.join("private/system/router.n")).unwrap(),
            "用户路由\n",
            "用户改动应保留"
        );
        assert!(report
            .copied
            .iter()
            .any(|p| p == "private/system/config.yaml"));
        assert!(report.kept >= 1);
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
