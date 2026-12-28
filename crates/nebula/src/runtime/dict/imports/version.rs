//! 引入版本约束：与库管理器 `pkg/dependency.rs` 相同的 `^` / `~` / 精确 / 区间语义。
//!
//! 引擎不依赖启动器 crate，这里保留一份等价实现，供 `$引入 库名@^1.2$` 校验
//! `nebula.lock` 中的解析版本。

use std::cmp::Ordering;

/// 版本约束算子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VersionOp {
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
pub(crate) struct VersionReq {
    pub op: VersionOp,
    pub version: String,
    precision: usize,
}

impl VersionReq {
    /// `*` / 空字符串表示任意版本。
    pub(crate) fn any() -> Self {
        Self {
            op: VersionOp::Any,
            version: String::new(),
            precision: 0,
        }
    }

    /// 解析约束文本；空 / `*` 为任意版本。
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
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

    /// 已解析版本是否满足约束；没有版本（空串）只满足 `*`。
    pub(crate) fn matches(&self, version: &str) -> bool {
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

    /// 面向用户的约束展示。
    pub(crate) fn display(&self) -> String {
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

/// 把 `$引入` 目标拆成（目标, 版本约束）；`@/` 相对目标不拆。
pub(crate) fn split_target_constraint(target: &str) -> (String, Option<String>) {
    let t = target.trim();
    if t.is_empty() || t.starts_with("@/") || t.contains("://") {
        return (t.to_string(), None);
    }
    match t.rsplit_once('@') {
        Some((base, raw)) if !base.trim().is_empty() && !base.trim().starts_with('@') => {
            let constraint = raw.trim();
            if constraint.is_empty() {
                (base.trim().to_string(), None)
            } else {
                (base.trim().to_string(), Some(constraint.to_string()))
            }
        }
        _ => (t.to_string(), None),
    }
}

/// 去掉目标末尾的版本约束，返回纯库名 / 地址。
pub fn strip_version_constraint(target: &str) -> String {
    split_target_constraint(target).0
}

/// 规范化类型策略文本：`lenient` | `strict`（兼容中文写法）。
pub(crate) fn parse_policy(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lenient" | "宽松" => Some("lenient".to_string()),
        "strict" | "严格" => Some("strict".to_string()),
        _ => None,
    }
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

    /// 与库管理器一致的约束语义：精确 / ^ / ~ / 区间 / 任意。
    #[test]
    fn version_constraint_semantics() {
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

        assert!(VersionReq::parse(">=1.0.0").unwrap().matches("2.0.0"));
        assert!(!VersionReq::parse(">=1.0.0").unwrap().matches("0.9.0"));
        assert!(VersionReq::parse("*").unwrap().matches(""));
        assert_eq!(VersionReq::parse("^1.2").unwrap().display(), "^1.2");
        assert!(VersionReq::parse("abc").is_err());
    }
}
