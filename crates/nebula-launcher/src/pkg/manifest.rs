//! 目录库清单读写：`nebula.toml` 优先，兼容旧 `nebula.ini`。

use std::collections::HashMap;
use std::path::Path;

use crate::pkg::project::{self, DependencyDecl, TypesPolicy, TOML_MANIFEST_FILE};

/// 目录库旁的清单文件名。
pub const MANIFEST_FILE: &str = "nebula.ini";

/// 目录库清单的统一视图：旧 `nebula.ini` 与新 `nebula.toml` 都解析成它。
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
    /// 包类型：`app` | `lib`（旧清单无此字段时为 `lib`）。
    pub kind: String,
    /// 引擎适配号：`[engine]` adapter / 旧清单 `适配版本`。
    pub adapter: Option<u32>,
    /// 类型转换策略：`[types]` policy / 旧清单 `类型策略`。
    pub types_policy: TypesPolicy,
    /// `[run]` autostart / 旧清单 `自启动`。
    pub autostart: bool,
    /// `[run]` auto_update / 旧清单 `自动更新`。
    pub auto_update: bool,
    /// `nebula.toml` 中 `[dependencies]` 的完整声明（旧清单为空）。
    pub dep_decls: Vec<DependencyDecl>,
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

fn parse_bool(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "yes" | "on" | "是" | "开"
    )
}

/// 文本是否像 TOML 项目清单（含 `[package]` 等已知节）。
pub fn looks_like_toml_manifest(text: &str) -> bool {
    text.lines().any(|raw| {
        let line = raw.trim();
        line == "[package]"
            || line == "[dependencies]"
            || line == "[engine]"
            || line == "[types]"
            || line == "[run]"
    })
}

/// 解析清单文本；`fallback_name` 是 `名称` / `package.name` 缺省值。
/// 自动识别 `nebula.toml`（TOML）与旧 `nebula.ini`。
pub fn parse_manifest(text: &str, fallback_name: &str) -> Manifest {
    if looks_like_toml_manifest(text) {
        if let Ok(p) = project::parse_project_toml(text) {
            return project::project_to_manifest(&p, fallback_name);
        }
    }
    parse_manifest_ini(text, fallback_name)
}

/// 按旧 `nebula.ini` 语法解析清单。
pub fn parse_manifest_ini(text: &str, fallback_name: &str) -> Manifest {
    let m = parse_ini(text);
    let pick = |k: &str| m.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let name = pick("名称");
    let adapter_raw = pick("适配版本");
    let adapter = if adapter_raw.is_empty() {
        None
    } else {
        adapter_raw.parse::<u32>().ok()
    };
    let types_policy = TypesPolicy::parse(&pick("类型策略")).unwrap_or_default();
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
        kind: project::default_kind(),
        adapter,
        types_policy,
        autostart: parse_bool(&pick("自启动")),
        auto_update: parse_bool(&pick("自动更新")),
        dep_decls: Vec::new(),
    }
}

/// 读取目录库清单：优先 `nebula.toml`，其次 `nebula.ini`；都没有返回 None。
pub fn read_manifest(dir: &Path) -> Option<Manifest> {
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let toml_path = dir.join(TOML_MANIFEST_FILE);
    if toml_path.is_file() {
        if let Ok(text) = std::fs::read_to_string(&toml_path) {
            if let Ok(project) = project::parse_project_toml(&text) {
                return Some(project::project_to_manifest(&project, &fallback));
            }
        }
    }
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).ok()?;
    Some(parse_manifest_ini(&text, &fallback))
}

/// 读取任意位置的清单；`fallback_name` 用于缺省名称。
pub fn read_manifest_file(path: &Path, fallback_name: &str) -> Option<Manifest> {
    let text = std::fs::read_to_string(path).ok()?;
    let is_toml = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(".toml"))
        .unwrap_or(false);
    if is_toml {
        return project::parse_project_toml(&text)
            .ok()
            .map(|p| project::project_to_manifest(&p, fallback_name));
    }
    Some(parse_manifest(&text, fallback_name))
}

/// 清单里的版本（空视为无版本），供同步比对；支持 TOML 与旧 ini 文本。
pub fn manifest_version(text: &str) -> Option<String> {
    if looks_like_toml_manifest(text) {
        if let Ok(p) = project::parse_project_toml(text) {
            let v = p.package.version.trim().to_string();
            return if v.is_empty() { None } else { Some(v) };
        }
    }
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
        assert_eq!(m.kind, "lib");
    }

    /// 旧清单新增字段：适配版本 / 类型策略 / 自启动 / 自动更新。
    #[test]
    fn parses_legacy_extended_fields() {
        let m = parse_manifest(
            "名称 = 演示库\n版本 = 1.0.0\n适配版本 = 7\n类型策略 = 严格\n自启动 = true\n自动更新 = 是\n",
            "x",
        );
        assert_eq!(m.adapter, Some(7));
        assert_eq!(m.types_policy, TypesPolicy::Strict);
        assert!(m.autostart);
        assert!(m.auto_update);
    }

    /// `parse_manifest` 自动识别 TOML 清单文本并映射到统一字段。
    #[test]
    fn parses_toml_manifest_text() {
        let text = "[package]\nname = \"订单\"\nversion = \"0.1.0\"\nkind = \"app\"\ndescription = \"描述\"\nauthor = \"alice\"\naddress = \"\"\n\n[engine]\nadapter = 7\n\n[types]\npolicy = \"strict\"\n\n[dependencies]\n\"工具\" = { version = \"^2.0\", address = \"github.com/acme/tools/工具\" }\n";
        let m = parse_manifest(text, "fallback");
        assert_eq!(m.name, "订单");
        assert_eq!(m.version, "0.1.0");
        assert_eq!(m.kind, "app");
        assert_eq!(m.adapter, Some(7));
        assert_eq!(m.types_policy, TypesPolicy::Strict);
        assert_eq!(m.dependencies, vec!["github.com/acme/tools/工具@^2.0".to_string()]);
        assert_eq!(manifest_version(text), Some("0.1.0".to_string()));
        assert_eq!(manifest_version("名称 = x\n版本 = 2.0.0\n"), Some("2.0.0".to_string()));
    }

    /// 目录内 `nebula.toml` 优先于 `nebula.ini`，不一致时给出一致性提示。
    #[test]
    fn toml_takes_precedence_over_ini() {
        let base = std::env::temp_dir().join(format!("nebula_pkg_manifest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("nebula.ini"), "名称 = 旧名\n版本 = 1.0.0\n").unwrap();
        assert_eq!(read_manifest(&base).unwrap().name, "旧名");
        std::fs::write(
            base.join("nebula.toml"),
            "[package]\nname = \"新名\"\nversion = \"2.0.0\"\nkind = \"lib\"\n",
        )
        .unwrap();
        let m = read_manifest(&base).unwrap();
        assert_eq!(m.name, "新名");
        assert_eq!(m.version, "2.0.0");
        let w = project::consistency_warning(&base).expect("应提示不一致");
        assert!(w.contains("新名") && w.contains("旧名"), "{w}");
        let _ = std::fs::remove_dir_all(&base);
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
