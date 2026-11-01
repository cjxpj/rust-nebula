//! `nebula.ini` 依赖声明与版本约束。
//!
//! 清单里用重复的 `依赖 = ...` 行声明依赖：
//!
//! ```text
//! 依赖 = cjxpj/初始化@1.2.3
//! 依赖 = github.com/acme/demo/libs/面板@^1.2.3
//! ```
//!
//! 目标可以是本地库全名（`作者/库名`）或全局模块路径。版本约束支持精确版本、
//! `^` / `~` / `>=` / `>` / `<=` / `<` / `=` 与 `*`。`np install` 负责把远程
//! 依赖装到同一个库根；本地依赖只校验已安装版本，不存在时给出安装提示。

use std::cmp::Ordering;
use std::path::Path;

use crate::lock::LockFile;
use crate::manifest::is_safe_segment;
use crate::package::{scan, Package};

/// 一条已解析的依赖声明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencySpec {
    /// 本地全名或模块路径。
    pub target: String,
    /// 版本约束。
    pub req: VersionReq,
    /// 原始声明，用于错误信息。
    pub raw: String,
}

/// 版本约束算子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionOp {
    Any,
    Exact,
    Caret,
    Tilde,
    Gte,
    Gt,
    Lte,
    Lt,
}

/// 版本约束：算子 + 版本文本 + 原始版本段数（`^1` / `^1.2` 的判断需要）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq {
    pub op: VersionOp,
    pub version: String,
    precision: usize,
}

impl VersionReq {
    /// `*` / 空字符串表示任意版本。
    pub fn any() -> Self {
        Self {
            op: VersionOp::Any,
            version: String::new(),
            precision: 0,
        }
    }

    /// 解析约束文本；空 / `*` 为任意版本。
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() || s == "*" || s == "任意" {
            return Ok(Self::any());
        }
        let (op, rest) = if let Some(v) = s.strip_prefix(">=") {
            (VersionOp::Gte, v)
        } else if let Some(v) = s.strip_prefix("<=") {
            (VersionOp::Lte, v)
        } else if let Some(v) = s.strip_prefix('>') {
            (VersionOp::Gt, v)
        } else if let Some(v) = s.strip_prefix('<') {
            (VersionOp::Lt, v)
        } else if let Some(v) = s.strip_prefix('^') {
            (VersionOp::Caret, v)
        } else if let Some(v) = s.strip_prefix('~') {
            (VersionOp::Tilde, v)
        } else if let Some(v) = s.strip_prefix('=') {
            (VersionOp::Exact, v)
        } else {
            (VersionOp::Exact, s)
        };
        let version = rest.trim();
        if version.is_empty() {
            return Err("版本约束缺少版本号".to_string());
        }
        let precision = version
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .filter(|p| !p.is_empty())
            .count();
        parse_version(version).ok_or_else(|| format!("无法解析版本号：{}", version))?;
        Ok(Self {
            op,
            version: version.to_string(),
            precision,
        })
    }

    /// 已安装版本是否满足约束；没有版本（空串）只满足 `*`。
    pub fn matches(&self, version: &str) -> bool {
        if self.op == VersionOp::Any {
            return true;
        }
        if version.trim().is_empty() {
            return false;
        }
        let Some(cmp) = cmp_version(version, &self.version) else {
            return false;
        };
        match self.op {
            VersionOp::Any => true,
            VersionOp::Exact => cmp == Ordering::Equal,
            VersionOp::Gte => cmp != Ordering::Less,
            VersionOp::Gt => cmp == Ordering::Greater,
            VersionOp::Lte => cmp != Ordering::Greater,
            VersionOp::Lt => cmp == Ordering::Less,
            VersionOp::Caret => {
                if cmp == Ordering::Less {
                    return false;
                }
                let c = parse_version(&self.version).expect("已校验");
                let i = parse_version(version).expect("调用方保证版本可解析");
                match self.precision {
                    0 | 1 => i.0 < c.0.saturating_add(1),
                    2 if c.0 > 0 => i.0 < c.0.saturating_add(1),
                    2 => i.0 == 0 && i.1 < c.1.saturating_add(1),
                    _ if c.0 > 0 => i.0 < c.0.saturating_add(1),
                    _ if c.1 > 0 => i.0 == 0 && i.1 < c.1.saturating_add(1),
                    _ => i.0 == 0 && i.1 == 0 && i.2 < c.2.saturating_add(1),
                }
            }
            VersionOp::Tilde => {
                if cmp == Ordering::Less {
                    return false;
                }
                let c = parse_version(&self.version).expect("已校验");
                let i = parse_version(version).expect("调用方保证版本可解析");
                i.0 == c.0 && (self.precision <= 1 || i.1 < c.1.saturating_add(1))
            }
        }
    }

    /// 只有精确版本才能直接转成远程安装参数。
    pub fn exact_version(&self) -> Option<&str> {
        (self.op == VersionOp::Exact).then_some(self.version.as_str())
    }

    /// 面向用户的约束展示。
    pub fn display(&self) -> String {
        match self.op {
            VersionOp::Any => "*".to_string(),
            VersionOp::Exact => self.version.clone(),
            VersionOp::Caret => format!("^{}", self.version),
            VersionOp::Tilde => format!("~{}", self.version),
            VersionOp::Gte => format!(">={}", self.version),
            VersionOp::Gt => format!(">{}", self.version),
            VersionOp::Lte => format!("<={}", self.version),
            VersionOp::Lt => format!("<{}", self.version),
        }
    }
}

/// 解析一条 `依赖 = ...` 的值。
pub fn parse_entry(raw: &str) -> Result<DependencySpec, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("依赖为空".to_string());
    }
    if s.contains("://") {
        return Err("依赖不能用 URL；请写模块路径或 作者/库名".to_string());
    }
    let (target, req_raw) = match s.rsplit_once('@') {
        Some((t, v)) if !v.trim().is_empty() => (t.trim(), v.trim()),
        Some((t, _)) => (t.trim(), ""),
        None => (s, ""),
    };
    if target.is_empty() {
        return Err("依赖缺少目标库".to_string());
    }
    if target.chars().any(|c| c.is_whitespace()) {
        return Err("依赖目标不能包含空白".to_string());
    }
    for seg in target.split('/') {
        if !is_safe_segment(seg) {
            return Err(format!("依赖目标包含非法路径段：{}", target));
        }
    }
    let req = VersionReq::parse(req_raw)?;
    Ok(DependencySpec {
        target: target.to_string(),
        req,
        raw: s.to_string(),
    })
}

/// 扫描库根，找出依赖 `target` 的库（不含 target 自身）。
pub fn dependents(root: &Path, target: &Package) -> Vec<String> {
    let lock = LockFile::read(root);
    let mut out = Vec::new();
    for p in scan(root) {
        if p.name == target.name {
            continue;
        }
        for raw in &p.manifest.dependencies {
            let Ok(dep) = parse_entry(raw) else {
                continue;
            };
            let target_module = target.manifest.module.trim();
            let matches = dep.target == target.name
                || dep.target == target.short
                || (!target_module.is_empty() && dep.target == target_module)
                || lock
                    .resolve(&dep.target)
                    .map(|(entry, _)| entry.local == target.name)
                    .unwrap_or(false);
            if matches {
                out.push(p.name.clone());
                break;
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn parse_version(raw: &str) -> Option<(u64, u64, u64, String)> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    if s.is_empty() {
        return None;
    }
    let core = s.split('+').next().unwrap_or(s);
    let (core, pre) = match core.split_once('-') {
        Some((c, p)) => (c, p.to_string()),
        None => (core, String::new()),
    };
    let mut nums = [0u64; 3];
    let mut seen = false;
    for (i, part) in core.split('.').take(3).enumerate() {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            if i == 0 {
                return None;
            }
            break;
        }
        nums[i] = digits.parse().ok()?;
        seen = true;
    }
    seen.then_some((nums[0], nums[1], nums[2], pre))
}

fn cmp_version(a: &str, b: &str) -> Option<Ordering> {
    let a = parse_version(a)?;
    let b = parse_version(b)?;
    let ord = a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2));
    if ord != Ordering::Equal {
        return Some(ord);
    }
    Some(match (a.3.is_empty(), b.3.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.3.cmp(&b.3),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_and_module_dependencies() {
        let d = parse_entry("cjxpj/初始化@1.2.3").expect("local");
        assert_eq!(d.target, "cjxpj/初始化");
        assert_eq!(d.req.exact_version(), Some("1.2.3"));
        let d = parse_entry("github.com/acme/demo/libs/面板@^1.2.3").expect("module");
        assert_eq!(d.target, "github.com/acme/demo/libs/面板");
        assert_eq!(d.req.op, VersionOp::Caret);
        let d = parse_entry("cjxpj/初始化").expect("any");
        assert_eq!(d.req.op, VersionOp::Any);
        assert!(parse_entry("https://x/y").is_err());
        assert!(parse_entry("a b").is_err());
    }

    #[test]
    fn version_constraints_match() {
        let exact = VersionReq::parse("1.2.3").unwrap();
        assert!(exact.matches("1.2.3"));
        assert!(exact.matches("v1.2.3"));
        assert!(!exact.matches("1.2.4"));
        assert!(!exact.matches(""));

        let caret = VersionReq::parse("^1.2.3").unwrap();
        assert!(caret.matches("1.2.3"));
        assert!(caret.matches("1.9.0"));
        assert!(!caret.matches("2.0.0"));
        assert!(!caret.matches("1.2.2"));

        let caret0 = VersionReq::parse("^0.2.3").unwrap();
        assert!(caret0.matches("0.2.9"));
        assert!(!caret0.matches("0.3.0"));

        let tilde = VersionReq::parse("~1.2.3").unwrap();
        assert!(tilde.matches("1.2.9"));
        assert!(!tilde.matches("1.3.0"));

        let gte = VersionReq::parse(">=1.0.0").unwrap();
        assert!(gte.matches("1.0.0"));
        assert!(gte.matches("2.0.0"));
        assert!(!gte.matches("0.9.0"));

        let any = VersionReq::parse("*").unwrap();
        assert!(any.matches(""));
        assert!(any.matches("1.0.0"));
    }

    #[test]
    fn prepatch_versions_compare_lower_than_release() {
        let req = VersionReq::parse(">=1.0.0").unwrap();
        assert!(!req.matches("1.0.0-beta"));
        assert!(req.matches("1.0.0"));
    }
}
