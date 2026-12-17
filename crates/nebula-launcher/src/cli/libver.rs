//! 库版本文档一致性检查。
//!
//! `nebula.ini` 的 `版本` 是唯一权威，库根 `README.md` 与 `管理面板/文档/总览.md`
//! 头部的「版本：x.y.z」是给人看的副本。bump 库版本时漏改副本会让用户
//! 装到新库却读到旧版本号，所以把三处一致性纳入 `doc --check`。
//!
//! 只在仓库源码树里做这件事（cwd 下存在本地 `cloud-pkg/` 或 `assets/pkg` 时）；
//! 用户机器上没有这些目录，检查直接跳过，不影响 `doc --check` 的常规用法。
//! 本地 `cloud-pkg/<库名>` 各自是独立 Git 仓库，不入主仓，但与内置库一样参与版本一致性检查。

use std::path::{Path, PathBuf};

/// 参与扫描的库根目录（相对仓库根）。
const LIB_ROOTS: &[&str] = &["cloud-pkg", "crates/nebula-launcher/assets/pkg"];

/// 需要对齐的文档及其显示名。
const DOCS: &[&str] = &["README.md", "管理面板/文档/总览.md"];

/// 一条漂移：某库的某份文档版本与清单不一致。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub lib_dir: PathBuf,
    pub doc: String,
    pub expected: String,
    pub actual: String,
}

/// 扫描结果：检查过的库目录数与漂移列表。
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub checked_libs: usize,
    pub mismatches: Vec<Mismatch>,
}

impl Report {
    pub fn has_drift(&self) -> bool {
        !self.mismatches.is_empty()
    }

    pub fn text(&self) -> String {
        let mut out = format!("库版本文档：检查 {} 个库，", self.checked_libs);
        if self.mismatches.is_empty() {
            out.push_str("三处一致\n");
            return out;
        }
        out.push_str(&format!("发现 {} 处漂移\n", self.mismatches.len()));
        for m in &self.mismatches {
            out.push_str(&format!(
                "  {}（{}）：nebula.ini 是 {}，文档写 {}\n",
                m.lib_dir.display(),
                m.doc,
                m.expected,
                m.actual
            ));
        }
        out.push_str("  提示：升级库版本时同步改 README.md 与 管理面板/文档/总览.md 头部的「版本」行。\n");
        out
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "checked_libs": self.checked_libs,
            "mismatches": self.mismatches.iter().map(|m| serde_json::json!({
                "lib": m.lib_dir.display().to_string(),
                "doc": m.doc,
                "expected": m.expected,
                "actual": m.actual,
            })).collect::<Vec<_>>(),
        })
    }
}

/// 扫描 cwd 下的源码树；不在仓库根（两个库根都不存在）时返回空报告。
pub fn scan(cwd: &Path) -> Report {
    let roots: Vec<PathBuf> = LIB_ROOTS
        .iter()
        .map(|r| cwd.join(r))
        .filter(|p| p.is_dir())
        .collect();
    if roots.is_empty() {
        return Report::default();
    }

    let mut report = Report::default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Ok(rd) = std::fs::read_dir(&root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && p.join("nebula.ini").is_file() {
                    dirs.push(p);
                }
            }
        }
    }
    dirs.sort();

    for dir in dirs {
        let Some(expected) = ini_version(&dir.join("nebula.ini")) else {
            continue;
        };
        report.checked_libs += 1;
        for doc in DOCS {
            let path = dir.join(doc);
            // 文档不存在不算漂移：有些库没写 README 或总览。
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Some((actual, _line_no)) = doc_version(&text) else {
                // 没写版本行也不算漂移：不能要求所有库都用同一套头部格式。
                continue;
            };
            if actual != expected {
                report.mismatches.push(Mismatch {
                    lib_dir: dir.clone(),
                    doc: (*doc).to_string(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }
    }
    report
}

/// 从 nebula.ini 读 `版本 = x.y.z`（取第一个匹配）。
fn ini_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "版本" {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// 从文档头部读「- 版本：x.y.z」/「版本: x.y.z」，返回（版本，行号）。
fn doc_version(text: &str) -> Option<(String, usize)> {
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("- 版本").or_else(|| line.strip_prefix("版本")) else {
            continue;
        };
        let rest = rest.trim_start_matches(['：', ':']).trim();
        // 只认以版本号开头（数字 + 点），避免把「版本说明」之类的行当版本。
        let mut chars = rest.chars();
        if !chars.next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        let v: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if !v.is_empty() {
            return Some((v, i + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ini_and_doc_versions() {
        let dir = std::env::temp_dir().join(format!("nebula-libver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("管理面板/文档")).unwrap();
        std::fs::write(
            dir.join("nebula.ini"),
            "名称 = 演示\n版本 = 1.2.3\n适配版本 = 1\n",
        )
        .unwrap();
        assert_eq!(ini_version(&dir.join("nebula.ini")).as_deref(), Some("1.2.3"));
        assert_eq!(
            doc_version("- 版本：1.2.3\n- 地址：x\n"),
            Some(("1.2.3".to_string(), 1))
        );
        assert_eq!(
            doc_version("版本: 0.9.0\n"),
            Some(("0.9.0".to_string(), 1))
        );
        assert!(doc_version("- 版本说明：见下文\n").is_none());
    }

    #[test]
    fn scan_reports_only_mismatched_docs() {
        let root = std::env::temp_dir().join(format!("nebula-libver-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let libs = root.join("cloud-pkg");
        let docs = root.join("crates/nebula-launcher/assets/pkg");
        std::fs::create_dir_all(libs.join("一致")).unwrap();
        std::fs::create_dir_all(libs.join("漂移/管理面板/文档")).unwrap();
        std::fs::create_dir_all(docs.join("另一库")).unwrap();

        std::fs::write(libs.join("一致/nebula.ini"), "版本 = 1.0.0\n").unwrap();
        std::fs::write(libs.join("一致/README.md"), "- 版本：1.0.0\n").unwrap();
        std::fs::write(libs.join("漂移/nebula.ini"), "版本 = 2.0.0\n").unwrap();
        std::fs::write(libs.join("漂移/README.md"), "- 版本：1.9.0\n").unwrap();
        std::fs::write(libs.join("漂移/管理面板/文档/总览.md"), "- 版本：2.0.0\n").unwrap();
        std::fs::write(docs.join("另一库/nebula.ini"), "版本 = 3.0.0\n").unwrap();
        // 没写 README 的库只计入 checked_libs，不算漂移。

        let report = scan(&root);
        assert_eq!(report.checked_libs, 3);
        assert_eq!(report.mismatches.len(), 1);
        assert_eq!(report.mismatches[0].actual, "1.9.0");
        assert_eq!(report.mismatches[0].expected, "2.0.0");
        assert!(report.text().contains("三处一致") == false);
    }

    #[test]
    fn outside_repo_is_skipped() {
        let dir = std::env::temp_dir().join(format!("nebula-libver-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!scan(&dir).has_drift());
        assert_eq!(scan(&dir).checked_libs, 0);
    }
}
