//! 文件发现：递归收集 `.n` / `.wn`，统一跳过构建与依赖目录。

use std::path::{Path, PathBuf};

/// 递归收集词库文件；目录名命中 `.git` / `target` / `dist`（构建产物）或
/// `模糊测试/corpus`（模糊测试语料，按设计允许语法错误）时整棵跳过。
pub(super) fn collect_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}：{e}", path.display()))?;
    if meta.is_file() {
        if is_supported(path) {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    if !meta.is_dir() {
        return Ok(());
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let in_fuzz_corpus = name == "corpus"
        && path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some("模糊测试");
    if matches!(name, ".git" | "target" | "dist") || name.starts_with("target-") || in_fuzz_corpus {
        return Ok(());
    }
    let rd = std::fs::read_dir(path).map_err(|e| format!("{}：{e}", path.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("{}：{e}", path.display()))?;
        collect_files(&entry.path(), out)?;
    }
    Ok(())
}

/// 只接受 `.n` 词库与 `.wn` 网页词库（扩展名不区分大小写）。
pub(super) fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("n") || e.eq_ignore_ascii_case("wn"))
        .unwrap_or(false)
}
