//! 引擎侧只读项目清单（`nebula.toml` / `nebula.ini`）与 `nebula.lock`：不联网、不写文件。
//!
//! 解析顺序见 plan §7.4：`@/` 库内相对 → 项目清单依赖经锁映射到项目本地 `pkg/` →
//! 运行目录自带的本地库 → 明确错误（提示 `np add` / `np install`）。锁缺失时对纯本地库放行，
//! 对带版本约束 / 完整地址引入报错。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::*;

/// 首段含点且带多段路径，视为模块地址（如 `github.com/owner/repo/库`）；单文件 `.n` 不算。
pub(crate) fn looks_like_module(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty()
        || s.starts_with('.')
        || s.starts_with('/')
        || s.starts_with("pkg/")
        || s.ends_with(".n")
        || !s.contains('/')
    {
        return false;
    }
    let first = s.split('/').next().unwrap_or("");
    first.contains('.') && !first.contains("://")
}

/// 锁文件名。
pub(crate) const LOCK_FILE: &str = "nebula.lock";
/// 新版 TOML 清单文件名。
pub(crate) const TOML_MANIFEST_FILE: &str = "nebula.toml";
/// 旧 INI 清单文件名。
pub(crate) const INI_MANIFEST_FILE: &str = "nebula.ini";

/// 一条锁记录（只读视图）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LockedPackage {
    pub version: String,
    pub source: String,
    pub address: String,
    pub checksum: String,
    pub dependencies: Vec<String>,
    pub path: String,
}

/// `nebula.lock` v1 只读视图。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProjectLock {
    pub version: u32,
    pub engine_adapter: Option<u32>,
    pub packages: BTreeMap<String, LockedPackage>,
}

impl ProjectLock {
    /// 解析锁文本；顶层必须有 `version = 1`。
    pub(crate) fn parse(text: &str) -> std::result::Result<Self, String> {
        let value: toml::Value =
            toml::from_str(text).map_err(|e| format!("nebula.lock 不是有效 TOML：{e}"))?;
        let table = value
            .as_table()
            .ok_or_else(|| "nebula.lock 顶层应为表".to_string())?;
        let version = match table.get("version") {
            Some(toml::Value::Integer(v)) if *v >= 0 => *v as u32,
            Some(_) => return Err("nebula.lock 的 version 应为整数".to_string()),
            None => return Err("nebula.lock 缺少 version".to_string()),
        };
        if version != 1 {
            return Err(format!(
                "不支持的 nebula.lock 版本：{version}（当前支持 1）"
            ));
        }
        let engine_adapter = match table.get("engine_adapter") {
            Some(toml::Value::Integer(v)) if *v >= 0 => Some(*v as u32),
            _ => None,
        };
        let mut packages = BTreeMap::new();
        if let Some(pkgs) = table.get("packages").and_then(|v| v.as_table()) {
            for (name, val) in pkgs {
                let Some(t) = val.as_table() else {
                    continue;
                };
                let s = |k: &str| -> String {
                    t.get(k)
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default()
                };
                let dependencies = t
                    .get("dependencies")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                packages.insert(
                    name.clone(),
                    LockedPackage {
                        version: s("version"),
                        source: s("source"),
                        address: s("address"),
                        checksum: s("checksum"),
                        dependencies,
                        path: s("path"),
                    },
                );
            }
        }
        Ok(Self {
            version,
            engine_adapter,
            packages,
        })
    }

    /// 按安装地址查找锁记录。
    pub(crate) fn find_by_address(&self, address: &str) -> Option<(&String, &LockedPackage)> {
        let target = address.trim().trim_end_matches('/');
        if target.is_empty() {
            return None;
        }
        self.packages
            .iter()
            .find(|(_, p)| p.address.trim().trim_end_matches('/') == target)
    }

    /// 按本地库名 / 地址 / 本地路径末段查找锁记录。
    pub(crate) fn find_for_lib(&self, name: &str, address: &str) -> Option<(&String, &LockedPackage)> {
        if let Some(p) = self.packages.get_key_value(name) {
            return Some(p);
        }
        if let Some(found) = self.find_by_address(address) {
            return Some(found);
        }
        let suffix = format!("/{}", name.trim());
        self.packages.iter().find(|(k, p)| {
            k.ends_with(&suffix)
                || p.path
                    .trim()
                    .replace('\\', "/")
                    .rsplit('/')
                    .next()
                    .map(|seg| seg == name.trim())
                    .unwrap_or(false)
        })
    }
}

/// `[dependencies]` 里的一条依赖声明（只读视图）。
#[derive(Debug, Clone, Default)]
pub(crate) struct DepDecl {
    pub name: String,
    /// 版本约束原文（`*` 表示任意版本）。
    pub version: String,
    pub address: Option<String>,
    pub path: Option<String>,
    pub optional: bool,
}

/// 清单只读视图：项目清单与库清单共用。
#[derive(Debug, Clone, Default)]
pub(crate) struct ManifestInfo {
    pub name: String,
    pub version: String,
    pub address: String,
    pub kind: String,
    pub deps: BTreeMap<String, DepDecl>,
    pub has_deps_table: bool,
    /// 是否来自新版 `nebula.toml`（旧 `nebula.ini` 保持宽松，不做未声明依赖诊断）。
    pub is_toml: bool,
    pub adapter: Option<u32>,
    pub types_policy: Option<String>,
}

impl ManifestInfo {
    /// 按依赖键（别名）查找声明；`target` 允许写 `别名/子包`。
    pub(crate) fn decl_for(&self, target: &str) -> Option<&DepDecl> {
        let base = target.trim().trim_matches('/');
        if let Some(d) = self.deps.get(base) {
            return Some(d);
        }
        let first = base.split('/').next().unwrap_or("");
        if let Some(d) = self.deps.get(first) {
            return Some(d);
        }
        self.deps
            .values()
            .find(|d| d.matches_target(base))
    }

    /// 目标是否已在清单里声明为直接依赖（按别名 / 地址 / 解析出的本地库名）。
    pub(crate) fn declares(&self, target: &str, lib_name: Option<&str>, lib_address: &str) -> bool {
        if self.decl_for(target).is_some() {
            return true;
        }
        let lib_name = lib_name.unwrap_or("").trim();
        let lib_address = lib_address.trim().trim_end_matches('/');
        self.deps.values().any(|d| {
            (!lib_name.is_empty() && d.name.trim() == lib_name)
                || (!lib_address.is_empty()
                    && d.address
                        .as_deref()
                        .map(|a| a.trim().trim_end_matches('/') == lib_address)
                        .unwrap_or(false))
        })
    }
}

impl DepDecl {
    /// 目标是否指向本依赖（别名、地址或地址前缀）。
    pub(crate) fn matches_target(&self, target: &str) -> bool {
        let t = target.trim().trim_end_matches('/');
        if t.is_empty() {
            return false;
        }
        if t == self.name.trim() {
            return true;
        }
        match self.address.as_deref().map(str::trim) {
            Some(a) if !a.is_empty() => t == a || t.starts_with(&format!("{}/", a)),
            _ => false,
        }
    }
}

/// 解析 `nebula.toml` 清单文本（只读视图）。
pub(crate) fn parse_toml_manifest(text: &str) -> std::result::Result<ManifestInfo, String> {
    let value: toml::Value =
        toml::from_str(text).map_err(|e| format!("nebula.toml 不是有效 TOML：{e}"))?;
    let table = value
        .as_table()
        .ok_or_else(|| "nebula.toml 顶层应为表".to_string())?;
    let s = |t: &toml::Table, k: &str| -> String {
        t.get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let mut info = ManifestInfo {
        is_toml: true,
        ..ManifestInfo::default()
    };
    if let Some(pkg) = table.get("package").and_then(|v| v.as_table()) {
        info.name = s(pkg, "name");
        info.version = s(pkg, "version");
        info.address = s(pkg, "address");
        info.kind = s(pkg, "kind");
    }
    if let Some(adapter) = table
        .get("engine")
        .and_then(|v| v.as_table())
        .and_then(|e| e.get("adapter"))
    {
        info.adapter = match adapter {
            toml::Value::Integer(v) if *v >= 0 => Some(*v as u32),
            toml::Value::String(v) => v.trim().parse::<u32>().ok(),
            _ => None,
        };
    }
    if let Some(policy) = table
        .get("types")
        .and_then(|v| v.as_table())
        .and_then(|t| t.get("policy"))
        .and_then(|v| v.as_str())
    {
        let p = policy.trim();
        if !p.is_empty() {
            info.types_policy = Some(p.to_string());
        }
    }
    if let Some(deps) = table.get("dependencies").and_then(|v| v.as_table()) {
        info.has_deps_table = true;
        for (name, val) in deps {
            let mut decl = DepDecl {
                name: name.clone(),
                version: "*".to_string(),
                ..DepDecl::default()
            };
            match val {
                toml::Value::String(v) => {
                    let v = v.trim();
                    if !v.is_empty() {
                        decl.version = v.to_string();
                    }
                }
                toml::Value::Table(t) => {
                    let v = s(t, "version");
                    if !v.is_empty() {
                        decl.version = v;
                    }
                    let non_empty = |k: &str| -> Option<String> {
                        let v = s(t, k);
                        if v.is_empty() {
                            None
                        } else {
                            Some(v)
                        }
                    };
                    decl.address = non_empty("address");
                    decl.path = non_empty("path");
                    decl.optional = t
                        .get("optional")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                }
                _ => {}
            }
            info.deps.insert(name.clone(), decl);
        }
    }
    Ok(info)
}

/// 解析旧 `nebula.ini` 清单文本（只读视图）。
pub(crate) fn parse_ini_manifest(text: &str) -> ManifestInfo {
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut last: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        if raw.starts_with([' ', '\t']) {
            if let Some(key) = &last {
                if let Some(v) = fields.get_mut(key) {
                    v.push('\n');
                    v.push_str(line);
                }
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        fields.insert(k.to_string(), v.trim().to_string());
        last = Some(k.to_string());
    }
    let pick = |k: &str| fields.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut info = ManifestInfo {
        name: pick("名称"),
        version: pick("版本"),
        address: pick("地址"),
        kind: "lib".to_string(),
        is_toml: false,
        ..ManifestInfo::default()
    };
    if let Some(policy) = super::version::parse_policy(&pick("类型策略")) {
        info.types_policy = Some(policy);
    }
    if let Ok(adapter) = pick("适配版本").parse::<u32>() {
        info.adapter = Some(adapter);
    }
    for raw in text.lines() {
        let line = raw.trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if !matches!(k, "依赖" | "依赖项" | "dependencies" | "depends" | "requires") {
            continue;
        }
        for part in v.split([',', '，', ';']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (target, req) = match part.rsplit_once('@') {
                Some((t, r)) if !t.trim().is_empty() => (t.trim(), r.trim()),
                _ => (part, ""),
            };
            let (name, address) = if looks_like_module(target) {
                let short = target.rsplit('/').next().unwrap_or(target).to_string();
                (short, Some(target.to_string()))
            } else {
                (target.to_string(), None)
            };
            if name.is_empty() {
                continue;
            }
            let decl = DepDecl {
                name: name.clone(),
                version: if req.is_empty() {
                    "*".to_string()
                } else {
                    req.to_string()
                },
                address,
                path: None,
                optional: false,
            };
            info.has_deps_table = true;
            info.deps.insert(name, decl);
        }
    }
    info
}

/// 读取目录清单：`nebula.toml` 优先，其次 `nebula.ini`；都没有返回 None。
pub(crate) fn read_manifest_info(dir: &Path) -> Option<ManifestInfo> {
    let toml_path = dir.join(TOML_MANIFEST_FILE);
    if toml_path.is_file() {
        if let Ok(text) = std::fs::read_to_string(&toml_path) {
            if let Ok(info) = parse_toml_manifest(&text) {
                return Some(info);
            }
        }
    }
    let ini_path = dir.join(INI_MANIFEST_FILE);
    if ini_path.is_file() {
        if let Ok(text) = std::fs::read_to_string(&ini_path) {
            return Some(parse_ini_manifest(&text));
        }
    }
    None
}

/// 只读项目视图：项目根、清单与锁。
#[derive(Debug, Clone, Default)]
pub(crate) struct ProjectContext {
    /// 项目根（锁 / 清单所在目录）；`path` 字段相对它解析。
    pub root: PathBuf,
    pub manifest: Option<ManifestInfo>,
    pub lock: Option<ProjectLock>,
    /// 锁存在但解析失败时的错误文本。
    pub lock_error: Option<String>,
}

impl ProjectContext {}

fn normalize_cmp(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn candidate_roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.as_os_str().is_empty() {
            return;
        }
        let n = normalize_cmp(&p);
        if !out.iter().any(|x| normalize_cmp(x) == n) {
            out.push(p);
        }
    };
    push(crate::base::paths::app_dir_path());
    if let Ok(cwd) = std::env::current_dir() {
        push(cwd);
    }
    push(crate::base::paths::program_dir_path());
    let pkg = crate::base::paths::pkg_root();
    if let Some(parent) = pkg.parent() {
        push(parent.to_path_buf());
    }
    push(pkg);
    out
}

/// 扫描候选目录，组装当前项目上下文（清单与锁各自取第一个命中的）。
pub(crate) fn project_context() -> ProjectContext {
    let mut ctx = ProjectContext::default();
    let roots = candidate_roots();
    let mut manifest_dir: Option<PathBuf> = None;
    for root in &roots {
        if ctx.manifest.is_some() {
            break;
        }
        if !root.is_dir() {
            continue;
        }
        if let Some(m) = read_manifest_info(root) {
            ctx.manifest = Some(m);
            manifest_dir = Some(root.clone());
        }
    }
    for root in &roots {
        let mut cands: Vec<PathBuf> = vec![root.join(LOCK_FILE)];
        let sub = root.join("pkg").join(LOCK_FILE);
        if sub != cands[0] {
            cands.push(sub);
        }
        let mut found = false;
        for path in cands {
            if !path.is_file() {
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(text) => match ProjectLock::parse(&text) {
                    Ok(lock) => {
                        ctx.lock = Some(lock);
                        ctx.root = path
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| root.clone());
                        found = true;
                    }
                    Err(e) => {
                        ctx.lock_error = Some(format!("{}：{e}", path.display()));
                        ctx.root = path
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| root.clone());
                        found = true;
                    }
                },
                Err(e) => {
                    ctx.lock_error = Some(format!("读取锁文件失败（{}）：{e}", path.display()));
                    ctx.root = path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| root.clone());
                    found = true;
                }
            }
            if found {
                break;
            }
        }
        if found {
            break;
        }
    }
    if ctx.root.as_os_str().is_empty() {
        if let Some(dir) = manifest_dir {
            ctx.root = dir;
        } else {
            ctx.root = crate::base::paths::app_dir_path();
        }
    }
    ctx
}

/// 解析当前引入方所属清单：库内文件看该库清单，应用文件看项目清单。
///
/// 只对带 `nebula.toml` 的清单做未声明依赖诊断；旧 `nebula.ini` 项目保持宽松不报。
pub(crate) fn importer_manifest(dic_path: &str, ctx: &ProjectContext) -> Option<ManifestInfo> {
    if let Some(root) = lib_root_of(dic_path) {
        let abs = import_target_abs(&root);
        if let Some(info) = read_manifest_info(&abs) {
            if info.is_toml {
                return Some(info);
            }
            // 库清单是旧 ini：保持宽松，不回退到应用清单（避免误报库内依赖）。
            return None;
        }
    }
    ctx.manifest.clone().filter(|m| m.is_toml)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锁解析：只接受 v1，字段缺失按空处理。
    #[test]
    fn parses_lock_v1() {
        let text = "version = 1\nengine_adapter = 7\n\n[packages.\"官方HTTP\"]\nversion = \"1.2.0\"\nsource = \"official\"\naddress = \"official/http\"\nchecksum = \"sha256:abc\"\ndependencies = []\n\n[packages.\"工具\"]\nversion = \"2.0.3\"\nsource = \"git\"\naddress = \"github.com/acme/nebula-tools/工具\"\nchecksum = \"sha256:def\"\ndependencies = [\"官方HTTP\"]\npath = \"pkg/工具\"\n";
        let lock = ProjectLock::parse(text).expect("parse");
        assert_eq!(lock.version, 1);
        assert_eq!(lock.engine_adapter, Some(7));
        assert_eq!(lock.packages.len(), 2);
        assert_eq!(lock.packages["工具"].version, "2.0.3");
        assert_eq!(lock.packages["工具"].dependencies, vec!["官方HTTP"]);
        assert_eq!(
            lock.find_by_address("github.com/acme/nebula-tools/工具/")
                .map(|(k, _)| k.as_str()),
            Some("工具")
        );
        assert!(ProjectLock::parse("version = 2\n").is_err());
        assert!(ProjectLock::parse("").is_err());
    }

    /// TOML 清单解析：包信息、类型策略、依赖的字符串 / 表形式。
    #[test]
    fn parses_toml_manifest_view() {
        let text = "[package]\nname = \"订单\"\nversion = \"0.1.0\"\nkind = \"app\"\naddress = \"\"\n\n[engine]\nadapter = 7\n\n[types]\npolicy = \"strict\"\n\n[dependencies]\n\"官方HTTP\" = \"^1.0\"\n\"工具\" = { version = \"^2.0\", address = \"github.com/acme/tools/工具\" }\n\"本地\" = { path = \"../共享库\" }\n";
        let m = parse_toml_manifest(text).expect("parse");
        assert_eq!(m.name, "订单");
        assert_eq!(m.version, "0.1.0");
        assert_eq!(m.adapter, Some(7));
        assert_eq!(m.types_policy.as_deref(), Some("strict"));
        assert!(m.is_toml);
        assert!(m.has_deps_table);
        assert_eq!(m.deps["官方HTTP"].version, "^1.0");
        assert_eq!(m.deps["工具"].address.as_deref(), Some("github.com/acme/tools/工具"));
        assert_eq!(m.deps["本地"].path.as_deref(), Some("../共享库"));
        assert!(m.declares("工具", None, ""));
        assert!(m.declares("工具/子包", None, ""));
        assert!(!m.declares("未声明库", None, ""));
    }

    /// 旧 ini 清单解析：依赖拆成别名 / 地址映射。
    #[test]
    fn parses_ini_manifest_view() {
        let m = parse_ini_manifest(
            "名称 = 演示库\n版本 = 1.2.3\n依赖 = 工具@^1.0\n依赖 = github.com/acme/demo/面板@1.0.0\n",
        );
        assert_eq!(m.name, "演示库");
        assert_eq!(m.version, "1.2.3");
        assert!(!m.is_toml);
        assert_eq!(m.deps["工具"].version, "^1.0");
        assert_eq!(
            m.deps["面板"].address.as_deref(),
            Some("github.com/acme/demo/面板")
        );
    }
}
