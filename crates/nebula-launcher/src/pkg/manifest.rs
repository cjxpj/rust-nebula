use std::collections::HashMap;
use std::path::Path;

/// 目录库旁的清单文件名。
pub const MANIFEST_FILE: &str = "nebula.ini";

/// `nebula.ini` 的内容：只放身份与展示信息，不参与运行时。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub author: String,
    pub version: String,
    pub desc: String,
    /// 库内图标图片的相对路径（如 `资源/图标.svg`），供面板卡片展示。
    pub icon: String,
    /// 安装 / 更新地址（如 `github.com/cjxpj/rust-nebula/管理面板`）。
    /// 留空表示只跟本地库：不写模块锁，也不去远程更新。
    pub address: String,
    /// `依赖 = ...` 行（原始文本，可由 `dependency::parse_entry` 解析）。
    pub dependencies: Vec<String>,
}

pub(crate) fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut m: HashMap<String, String> = HashMap::new();
    let mut last: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        // 缩进行是上一个字段的续行（描述写成多行时用）。
        if raw.starts_with([' ', '\t']) {
            if let Some(key) = &last {
                if let Some(value) = m.get_mut(key) {
                    if !value.is_empty() {
                        value.push('\n');
                    }
                    value.push_str(line);
                    continue;
                }
            }
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        m.insert(k.to_string(), v.trim().to_string());
        last = Some(k.to_string());
    }
    m
}

fn parse_dependencies(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let is_dep = matches!(
            key,
            "依赖" | "依赖项" | "dependencies" | "depends" | "requires"
        ) || key.starts_with("依赖.")
            || key.starts_with("依赖[");
        if !is_dep {
            continue;
        }
        for part in value.split([',', '，', ';']) {
            let part = part.trim();
            if !part.is_empty() && !out.iter().any(|x| x == part) {
                out.push(part.to_string());
            }
        }
    }
    out
}

/// 解析清单文本；`fallback_name` 是 `名称` 缺省值。
pub fn parse_manifest(text: &str, fallback_name: &str) -> Manifest {
    let m = parse_ini(text);
    let pick = |k: &str| m.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let name = pick("名称");
    Manifest {
        name: if name.is_empty() {
            fallback_name.to_string()
        } else {
            name
        },
        author: pick("作者"),
        version: pick("版本"),
        desc: pick("描述"),
        icon: pick("图标"),
        address: pick("地址"),
        dependencies: parse_dependencies(text),
    }
}

/// 读取目录库清单；目录没有 `nebula.ini` 时返回 None。
pub fn read_manifest(dir: &Path) -> Option<Manifest> {
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).ok()?;
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(parse_manifest(&text, &fallback))
}

/// 读取任意位置的清单；`fallback_name` 用于缺省名称。
pub fn read_manifest_file(path: &Path, fallback_name: &str) -> Option<Manifest> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(parse_manifest(&text, fallback_name))
}

/// 清单里的版本（空视为无版本），供同步比对。
pub fn manifest_version(text: &str) -> Option<String> {
    let v = parse_ini(text).remove("版本")?.trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 首段含点且不是路径前缀，视为模块路径（如 `github.com/...`）。
pub fn looks_like_module(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.starts_with('.') || s.starts_with('/') || s.starts_with("pkg/") {
        return false;
    }
    let first = s.split('/').next().unwrap_or("");
    first.contains('.') && !first.contains("://")
}

/// 目录名 / 库名是否可安全落盘：不允许多级路径、盘符、通配符与控制字符；`@` 保留给引擎语法。
pub fn is_safe_segment(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '@'])
        && !s.chars().any(|c| c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_fields() {
        let m = parse_manifest(
            "名称 = 演示库\n作者 = alice\n版本 = 1.2.3\n图标 = 资源/图标.svg\n描述 = 第一行\n     第二行\n地址 = github.com/acme/demo/演示库\n依赖 = bob/工具@1.0.0\n依赖 = github.com/acme/demo/libs/面板@^1.2.3\n",
            "fallback",
        );
        assert_eq!(m.name, "演示库");
        assert_eq!(m.author, "alice");
        assert_eq!(m.version, "1.2.3");
        assert_eq!(m.icon, "资源/图标.svg");
        assert_eq!(m.desc, "第一行\n第二行");
        assert_eq!(m.address, "github.com/acme/demo/演示库");
        assert_eq!(
            m.dependencies,
            vec![
                "bob/工具@1.0.0".to_string(),
                "github.com/acme/demo/libs/面板@^1.2.3".to_string()
            ]
        );
        assert_eq!(
            parse_manifest("名称 = X\n模块 = github.com/acme/x\n", "X").address,
            "",
            "旧 `模块` 字段不再解析"
        );
        assert_eq!(parse_manifest("", "fallback").name, "fallback");
    }

    #[test]
    fn rejects_unsafe_segments() {
        for s in ["", ".", "..", "a/b", "a\\b", "a:b", "a*", "a\nb", "@scope"] {
            assert!(!is_safe_segment(s), "应拒绝：{s:?}");
        }
        assert!(is_safe_segment("cjxpj"));
        assert!(is_safe_segment("演示库"));
    }
}
