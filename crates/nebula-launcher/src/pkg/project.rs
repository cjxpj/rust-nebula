//! `nebula.toml` 项目清单：解析 / 渲染 / 与旧 `nebula.ini` 双向兼容。

use std::collections::BTreeMap;
use std::path::Path;

use crate::pkg::dependency::VersionReq;
use crate::pkg::manifest::{looks_like_module, Manifest};

/// 新版 TOML 项目清单文件名。
pub const TOML_MANIFEST_FILE: &str = "nebula.toml";

/// 类型转换策略（`[types] policy`，对应旧清单 `类型策略`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TypesPolicy {
    /// 宽松档：默认，保留现有隐式转换（见 plan §4.3.2）。
    #[default]
    Lenient,
    /// 严格档：仅允许显式转换。
    Strict,
}

impl TypesPolicy {
    /// 写回 TOML 时使用的取值。
    pub fn as_str(self) -> &'static str {
        match self {
            TypesPolicy::Lenient => "lenient",
            TypesPolicy::Strict => "strict",
        }
    }

    /// 解析策略文本；同时接受旧清单的中文写法。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lenient" | "宽松" => Some(TypesPolicy::Lenient),
            "strict" | "严格" => Some(TypesPolicy::Strict),
            _ => None,
        }
    }
}

/// `[package]` 节：静态身份与展示信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageInfo {
    pub name: String,
    pub version: String,
    /// `app` | `lib`。
    pub kind: String,
    pub description: String,
    pub author: String,
    pub icon: String,
    pub address: String,
}

/// `[dependencies]` 里的一条依赖声明。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DependencyDecl {
    pub name: String,
    /// 版本约束原文（`*` 表示任意版本）。
    pub version: String,
    pub address: Option<String>,
    pub path: Option<String>,
    pub optional: bool,
    pub branch: Option<String>,
    pub tag: Option<String>,
}

impl DependencyDecl {
    /// 是否需要进入 `nebula.lock`：有地址或声明了 `path`。
    pub fn lock_required(&self) -> bool {
        self.address.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
            || self.path.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
    }

    /// 把声明转成旧清单 `依赖 = 目标@约束` 的一行文本。
    pub fn to_entry(&self) -> String {
        let target = self
            .address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.name.trim());
        let version = self.version.trim();
        if version.is_empty() || version == "*" {
            target.to_string()
        } else {
            format!("{}@{}", target, version)
        }
    }

    /// 目标（库名 / 地址 / 别名）是否指向本依赖。
    pub fn matches_target(&self, target: &str) -> bool {
        let t = target.trim();
        if t.is_empty() {
            return false;
        }
        if t == self.name.trim() {
            return true;
        }
        if let Some(addr) = self.address.as_deref() {
            let addr = addr.trim();
            if !addr.is_empty() && (t == addr || t.starts_with(&format!("{}/", addr))) {
                return true;
            }
        }
        false
    }
}

/// 解析后的 `nebula.toml` 清单。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectManifest {
    pub package: PackageInfo,
    /// `[engine] adapter`（旧清单 `适配版本`）。
    pub adapter: Option<u32>,
    pub types_policy: TypesPolicy,
    pub dependencies: BTreeMap<String, DependencyDecl>,
    /// `[run] autostart`（旧清单 `自启动`）。
    pub autostart: bool,
    /// `[run] auto_update`（旧清单 `自动更新`）。
    pub auto_update: bool,
}

/// 新项目清单的默认包类型。
pub fn default_kind() -> String {
    "lib".to_string()
}

/// 解析 `nebula.toml` 文本。
pub fn parse_project_toml(text: &str) -> Result<ProjectManifest, String> {
    let value: toml::Value =
        toml::from_str(text).map_err(|e| format!("nebula.toml 不是有效 TOML：{e}"))?;
    let table = value
        .as_table()
        .ok_or_else(|| "nebula.toml 顶层应为表".to_string())?;
    let mut out = ProjectManifest::default();
    if let Some(pkg) = table.get("package") {
        let p = pkg
            .as_table()
            .ok_or_else(|| "nebula.toml 的 [package] 应为表".to_string())?;
        out.package = PackageInfo {
            name: str_field(p, "name")?,
            version: str_field(p, "version")?,
            kind: {
                let k = str_field(p, "kind")?;
                if k.is_empty() {
                    default_kind()
                } else if k == "app" || k == "lib" {
                    k
                } else {
                    return Err(format!("[package] kind 只能是 app 或 lib：{k}"));
                }
            },
            description: str_field(p, "description")?,
            author: str_field(p, "author")?,
            icon: str_field(p, "icon")?,
            address: str_field(p, "address")?,
        };
    } else {
        out.package.kind = default_kind();
    }
    if let Some(engine) = table.get("engine") {
        let e = engine
            .as_table()
            .ok_or_else(|| "nebula.toml 的 [engine] 应为表".to_string())?;
        out.adapter = uint_field(e, "adapter")?;
    }
    if let Some(types) = table.get("types") {
        let t = types
            .as_table()
            .ok_or_else(|| "nebula.toml 的 [types] 应为表".to_string())?;
        let policy = str_field(t, "policy")?;
        if !policy.is_empty() {
            out.types_policy = TypesPolicy::parse(&policy).ok_or_else(|| {
                format!("[types] policy 只能是 lenient 或 strict：{policy}")
            })?;
        }
    }
    if let Some(deps) = table.get("dependencies") {
        let d = deps
            .as_table()
            .ok_or_else(|| "nebula.toml 的 [dependencies] 应为表".to_string())?;
        for (name, val) in d {
            let decl = parse_dependency_value(name, val)?;
            out.dependencies.insert(name.clone(), decl);
        }
    }
    if let Some(run) = table.get("run") {
        let r = run
            .as_table()
            .ok_or_else(|| "nebula.toml 的 [run] 应为表".to_string())?;
        out.autostart = bool_field(r, "autostart")?;
        out.auto_update = bool_field(r, "auto_update")?;
    }
    Ok(out)
}

/// 渲染 `nebula.toml`：固定字段顺序、依赖排序，保证同内容输出稳定。
pub fn render_project_toml(m: &ProjectManifest) -> String {
    let mut s = String::new();
    s.push_str("[package]\n");
    s.push_str(&format!("name = {}\n", toml_string(&m.package.name)));
    s.push_str(&format!("version = {}\n", toml_string(&m.package.version)));
    let kind = if m.package.kind.trim().is_empty() {
        default_kind()
    } else {
        m.package.kind.trim().to_string()
    };
    s.push_str(&format!("kind = {}\n", toml_string(&kind)));
    s.push_str(&format!(
        "description = {}\n",
        toml_string(&m.package.description)
    ));
    s.push_str(&format!("author = {}\n", toml_string(&m.package.author)));
    s.push_str(&format!("icon = {}\n", toml_string(&m.package.icon)));
    s.push_str(&format!("address = {}\n", toml_string(&m.package.address)));
    s.push('\n');
    s.push_str("[engine]\n");
    if let Some(adapter) = m.adapter {
        s.push_str(&format!("adapter = {}\n", adapter));
    } else {
        s.push_str("# adapter = 7\n");
    }
    s.push('\n');
    s.push_str("[types]\n");
    s.push_str(&format!(
        "policy = {}\n",
        toml_string(m.types_policy.as_str())
    ));
    s.push('\n');
    s.push_str("[dependencies]\n");
    for (name, decl) in &m.dependencies {
        s.push_str(&format!("{} = {}\n", toml_string(name), render_dependency(decl)));
    }
    s.push('\n');
    s.push_str("[run]\n");
    s.push_str(&format!("autostart = {}\n", m.autostart));
    s.push_str(&format!("auto_update = {}\n", m.auto_update));
    s
}

/// 单条依赖值的 TOML 表示：只写版本时用字符串，否则用行内表。
fn render_dependency(d: &DependencyDecl) -> String {
    let simple = d.address.is_none()
        && d.path.is_none()
        && !d.optional
        && d.branch.is_none()
        && d.tag.is_none();
    let version = if d.version.trim().is_empty() {
        "*"
    } else {
        d.version.trim()
    };
    if simple {
        return toml_string(version);
    }
    let mut parts: Vec<String> = Vec::new();
    parts.push(format!("version = {}", toml_string(version)));
    if let Some(a) = d.address.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("address = {}", toml_string(a)));
    }
    if let Some(p) = d.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("path = {}", toml_string(p)));
    }
    if d.optional {
        parts.push("optional = true".to_string());
    }
    if let Some(b) = d.branch.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("branch = {}", toml_string(b)));
    }
    if let Some(t) = d.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("tag = {}", toml_string(t)));
    }
    format!("{{ {} }}", parts.join(", "))
}

/// 读取目录下的 `nebula.toml`；不存在返回 Ok(None)。
pub fn read_project(dir: &Path) -> Result<Option<ProjectManifest>, String> {
    let path = dir.join(TOML_MANIFEST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取清单失败（{}）：{e}", path.display())),
    };
    parse_project_toml(&text).map(Some)
}

/// 写出 `nebula.toml`（覆盖已有文件）。
pub fn write_project(dir: &Path, manifest: &ProjectManifest) -> Result<(), String> {
    write_text_atomic(&dir.join(TOML_MANIFEST_FILE), &render_project_toml(manifest))
}

/// 写出文本文件：先写同目录临时文件再替换，避免半截文件。
pub(crate) fn write_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("路径没有父目录：{}", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
    let tmp = parent.join(format!(
        ".nebula-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&tmp, text.as_bytes())
        .map_err(|e| format!("写入临时文件失败（{}）：{e}", tmp.display()))?;
    if let Err(first) = std::fs::rename(&tmp, path) {
        // Windows 上目标已存在时 rename 会失败：删掉旧文件再试一次。
        if std::fs::remove_file(path).is_ok() {
            if let Err(second) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("写入文件失败（{}）：{second}", path.display()));
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("写入文件失败（{}）：{first}", path.display()));
        }
    }
    Ok(())
}

/// 旧 `nebula.ini` 清单转成新版 TOML 清单结构。
pub fn legacy_to_project(m: &Manifest) -> ProjectManifest {
    let mut deps = BTreeMap::new();
    for raw in &m.dependencies {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match crate::pkg::dependency::parse_entry(trimmed) {
            Ok(spec) => {
                let target = spec.target.trim();
                let (name, address) = if looks_like_module(target) {
                    let short = target.rsplit('/').next().unwrap_or(target).to_string();
                    (short, Some(target.to_string()))
                } else {
                    (target.to_string(), None)
                };
                if name.is_empty() {
                    continue;
                }
                let decl = DependencyDecl {
                    name: name.clone(),
                    version: spec.req.display(),
                    address,
                    path: None,
                    optional: false,
                    branch: None,
                    tag: None,
                };
                deps.insert(name, decl);
            }
            Err(_) => {
                // 非法旧依赖原样保留成无约束依赖，交给后续校验提示。
                let name = trimmed.split('@').next().unwrap_or(trimmed).trim().to_string();
                if !name.is_empty() {
                    deps.entry(name.clone()).or_insert_with(|| DependencyDecl {
                        name,
                        version: "*".to_string(),
                        ..DependencyDecl::default()
                    });
                }
            }
        }
    }
    ProjectManifest {
        package: PackageInfo {
            name: m.name.clone(),
            version: m.version.clone(),
            kind: if m.kind.trim().is_empty() {
                default_kind()
            } else {
                m.kind.clone()
            },
            description: m.desc.clone(),
            author: m.author.clone(),
            icon: m.icon.clone(),
            address: m.address.clone(),
        },
        adapter: m.adapter,
        types_policy: m.types_policy,
        dependencies: deps,
        autostart: m.autostart,
        auto_update: m.auto_update,
    }
}

/// 新版 TOML 清单转成统一 `Manifest` 视图（保持旧调用方无改动）。
pub fn project_to_manifest(p: &ProjectManifest, fallback_name: &str) -> Manifest {
    let name = if p.package.name.trim().is_empty() {
        fallback_name.to_string()
    } else {
        p.package.name.trim().to_string()
    };
    let dependencies: Vec<String> = p.dependencies.values().map(|d| d.to_entry()).collect();
    let dep_decls: Vec<DependencyDecl> = p.dependencies.values().cloned().collect();
    Manifest {
        name,
        author: p.package.author.clone(),
        version: p.package.version.clone(),
        desc: p.package.description.clone(),
        icon: p.package.icon.clone(),
        address: p.package.address.clone(),
        dependencies,
        kind: if p.package.kind.trim().is_empty() {
            default_kind()
        } else {
            p.package.kind.clone()
        },
        adapter: p.adapter,
        types_policy: p.types_policy,
        autostart: p.autostart,
        auto_update: p.auto_update,
        dep_decls,
    }
}

/// 两个清单文件并存且关键字段不一致时返回提示文案（运行时以 `nebula.toml` 为准）。
pub fn consistency_warning(dir: &Path) -> Option<String> {
    let toml_path = dir.join(TOML_MANIFEST_FILE);
    let ini_path = dir.join(crate::pkg::manifest::MANIFEST_FILE);
    if !toml_path.is_file() || !ini_path.is_file() {
        return None;
    }
    let Ok(toml_text) = std::fs::read_to_string(&toml_path) else {
        return None;
    };
    let Ok(ini_text) = std::fs::read_to_string(&ini_path) else {
        return None;
    };
    let Ok(project) = parse_project_toml(&toml_text) else {
        return None;
    };
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let legacy = crate::pkg::manifest::parse_manifest(&ini_text, &fallback);
    let mut diffs: Vec<String> = Vec::new();
    if project.package.name.trim() != legacy.name.trim() {
        diffs.push(format!(
            "name（toml={}，ini={}）",
            project.package.name, legacy.name
        ));
    }
    if project.package.version.trim() != legacy.version.trim() {
        diffs.push(format!(
            "version（toml={}，ini={}）",
            project.package.version, legacy.version
        ));
    }
    if project.package.address.trim() != legacy.address.trim() {
        diffs.push(format!(
            "address（toml={}，ini={}）",
            project.package.address, legacy.address
        ));
    }
    if project.adapter != legacy.adapter {
        diffs.push(format!(
            "engine.adapter（toml={:?}，ini={:?}）",
            project.adapter, legacy.adapter
        ));
    }
    let toml_deps: Vec<String> = project.dependencies.values().map(|d| d.to_entry()).collect();
    let mut ini_deps = legacy.dependencies.clone();
    let mut t = toml_deps;
    t.sort();
    ini_deps.sort();
    if t != ini_deps {
        diffs.push(format!("dependencies（toml={:?}，ini={:?}）", t, ini_deps));
    }
    if diffs.is_empty() {
        return None;
    }
    Some(format!(
        "清单不一致（{} 同时存在 nebula.toml 与 nebula.ini，运行时以 nebula.toml 为准）：{}",
        dir.display(),
        diffs.join("；")
    ))
}

/// 版本约束文本是否合法（空 / `*` 也合法）。
pub fn valid_constraint(raw: &str) -> bool {
    VersionReq::parse(raw).is_ok()
}

fn parse_dependency_value(name: &str, val: &toml::Value) -> Result<DependencyDecl, String> {
    let mut decl = DependencyDecl {
        name: name.to_string(),
        version: "*".to_string(),
        ..DependencyDecl::default()
    };
    match val {
        toml::Value::String(s) => {
            let v = s.trim();
            if !v.is_empty() {
                VersionReq::parse(v)
                    .map_err(|e| format!("依赖「{name}」版本约束无效：{e}"))?;
                decl.version = v.to_string();
            }
        }
        toml::Value::Table(t) => {
            let version = str_field(t, "version")?;
            if !version.is_empty() {
                VersionReq::parse(&version)
                    .map_err(|e| format!("依赖「{name}」版本约束无效：{e}"))?;
                decl.version = version;
            }
            let non_empty = |k: &str| -> Result<Option<String>, String> {
                let v = str_field(t, k)?;
                Ok(if v.is_empty() { None } else { Some(v) })
            };
            decl.address = non_empty("address")?;
            decl.path = non_empty("path")?;
            decl.branch = non_empty("branch")?;
            decl.tag = non_empty("tag")?;
            decl.optional = bool_field(t, "optional")?;
        }
        _ => {
            return Err(format!(
                "依赖「{name}」取值应为版本字符串或表（{{ version, address, path, ... }}）"
            ))
        }
    }
    Ok(decl)
}

fn str_field(table: &toml::Table, key: &str) -> Result<String, String> {
    match table.get(key) {
        None => Ok(String::new()),
        Some(toml::Value::String(s)) => Ok(s.trim().to_string()),
        Some(_) => Err(format!("字段 {key} 应为字符串")),
    }
}

fn uint_field(table: &toml::Table, key: &str) -> Result<Option<u32>, String> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Integer(i)) if *i >= 0 => Ok(Some(*i as u32)),
        Some(toml::Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() {
                Ok(None)
            } else {
                s.parse::<u32>()
                    .map(Some)
                    .map_err(|_| format!("字段 {key} 应为非负整数：{s}"))
            }
        }
        Some(_) => Err(format!("字段 {key} 应为非负整数")),
    }
}

fn bool_field(table: &toml::Table, key: &str) -> Result<bool, String> {
    match table.get(key) {
        None => Ok(false),
        Some(toml::Value::Boolean(b)) => Ok(*b),
        Some(_) => Err(format!("字段 {key} 应为布尔值")),
    }
}

/// TOML 基本字符串转义。
pub fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ProjectManifest {
        let mut deps = BTreeMap::new();
        deps.insert(
            "官方HTTP".to_string(),
            DependencyDecl {
                name: "官方HTTP".to_string(),
                version: "^1.0".to_string(),
                ..DependencyDecl::default()
            },
        );
        deps.insert(
            "工具".to_string(),
            DependencyDecl {
                name: "工具".to_string(),
                version: "^2.0".to_string(),
                address: Some("github.com/acme/nebula-tools/工具".to_string()),
                ..DependencyDecl::default()
            },
        );
        deps.insert(
            "本地模块".to_string(),
            DependencyDecl {
                name: "本地模块".to_string(),
                version: "*".to_string(),
                path: Some("../共享库".to_string()),
                ..DependencyDecl::default()
            },
        );
        ProjectManifest {
            package: PackageInfo {
                name: "订单编排".to_string(),
                version: "0.1.0".to_string(),
                kind: "app".to_string(),
                description: "示例项目".to_string(),
                author: "alice".to_string(),
                icon: "资源/图标.svg".to_string(),
                address: String::new(),
            },
            adapter: Some(7),
            types_policy: TypesPolicy::Strict,
            dependencies: deps,
            autostart: true,
            auto_update: false,
        }
    }

    /// 渲染 → 解析往返保持字段一致（含中文依赖键与表形式依赖）。
    #[test]
    fn toml_roundtrip() {
        let m = sample();
        let text = render_project_toml(&m);
        assert!(text.contains("\"官方HTTP\" = \"^1.0\""));
        assert!(text.contains("address = \"github.com/acme/nebula-tools/工具\""));
        let back = parse_project_toml(&text).expect("parse");
        assert_eq!(back, m);
    }

    /// 计划 §7.2 的草案文本可直接解析。
    #[test]
    fn parses_plan_draft() {
        let draft = r#"
[package]
name = "订单编排"
version = "0.1.0"
kind = "app"
description = "示例项目"
author = "alice"
icon = "资源/图标.svg"
address = ""

[engine]
adapter = 7

[types]
policy = "lenient"

[dependencies]
"官方HTTP" = "^1.0"
"官方数据库" = "^1.0"
"工具" = { version = "^2.0", address = "github.com/acme/nebula-tools/工具" }
"本地模块" = { path = "../共享库", version = "*" }

[run]
autostart = true
auto_update = false
"#;
        let m = parse_project_toml(draft).expect("parse draft");
        assert_eq!(m.package.name, "订单编排");
        assert_eq!(m.package.kind, "app");
        assert_eq!(m.adapter, Some(7));
        assert_eq!(m.types_policy, TypesPolicy::Lenient);
        assert_eq!(m.dependencies["工具"].address.as_deref(), Some("github.com/acme/nebula-tools/工具"));
        assert_eq!(m.dependencies["本地模块"].path.as_deref(), Some("../共享库"));
        assert!(m.autostart);
        assert!(!m.auto_update);
    }

    /// 非法策略 / 类型给出明确错误。
    #[test]
    fn rejects_invalid_policy_and_kind() {
        let bad = "[package]\nname = \"x\"\nkind = \"bin\"\n";
        assert!(parse_project_toml(bad).unwrap_err().contains("kind"));
        let bad = "[types]\npolicy = \"loose\"\n";
        assert!(parse_project_toml(bad).unwrap_err().contains("policy"));
        let bad = "[dependencies]\n\"工具\" = { version = \"^1.0\", optional = \"yes\" }\n";
        assert!(parse_project_toml(bad).unwrap_err().contains("optional"));
    }

    /// 与旧 `nebula.ini` 互转：字段映射一致。
    #[test]
    fn legacy_manifest_maps_to_project() {
        let ini = "名称 = 演示库\n作者 = alice\n版本 = 1.2.3\n图标 = 资源/图标.svg\n描述 = 第一行\n     第二行\n地址 = github.com/acme/demo/演示库\n依赖 = bob/工具@1.0.0\n依赖 = github.com/acme/demo/libs/面板@^1.2.3\n适配版本 = 7\n类型策略 = 严格\n自启动 = true\n";
        let legacy = crate::pkg::manifest::parse_manifest(ini, "fallback");
        assert_eq!(legacy.types_policy, TypesPolicy::Strict);
        let p = legacy_to_project(&legacy);
        assert_eq!(p.package.name, "演示库");
        assert_eq!(p.package.version, "1.2.3");
        assert_eq!(p.package.description, "第一行\n第二行");
        assert_eq!(p.adapter, Some(7));
        assert!(p.autostart);
        assert_eq!(
            p.dependencies["面板"].address.as_deref(),
            Some("github.com/acme/demo/libs/面板")
        );
        assert_eq!(p.dependencies["面板"].version, "^1.2.3");
        let back = project_to_manifest(&p, "fallback");
        assert_eq!(back.name, "演示库");
        assert_eq!(back.version, "1.2.3");
        assert!(back.dependencies.iter().any(|d| d == "github.com/acme/demo/libs/面板@^1.2.3"));
    }
}
