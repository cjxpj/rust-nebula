//! `nebula.lock` v1：确定性 TOML 锁文件读写、清单一致性校验与锁操作。
//!
//! 语义（见 plan §7.3）：
//! - 锁记录「已解析的精确版本 + 完整性与来源」；无地址且未声明为 `[dependencies]` 中 `path`
//!   的本地开发库不进锁；
//! - `np install` 写锁，`ensure_lock` 只补缺失记录，`np lock --force` 重算摘要；
//! - `--locked` / `--frozen` 以清单与锁的一致性为准。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::pkg::dependency::VersionReq;
use crate::pkg::manifest::{
    is_safe_segment, looks_like_module, read_manifest, read_manifest_file, MANIFEST_FILE,
};
use crate::pkg::package::{find, scan};
use crate::pkg::project::{
    self, consistency_warning, legacy_to_project, DependencyDecl, ProjectManifest,
    TOML_MANIFEST_FILE,
};
use crate::pkg::signature::package_hash;

/// 锁文件名（位于项目根）。
pub const LOCK_FILE: &str = "nebula.lock";
/// 当前锁格式版本。
pub const LOCK_VERSION: u32 = 1;
/// 锁来源：官方包。
pub const SOURCE_OFFICIAL: &str = "official";
/// 锁来源：Git 仓库 / 远程地址。
pub const SOURCE_GIT: &str = "git";
/// 锁来源：本地 `path` 依赖。
pub const SOURCE_PATH: &str = "path";

/// 项目布局：项目根（锁文件所在目录）与 pkg 库根。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub project_dir: PathBuf,
    pub pkg_root: PathBuf,
}

/// 一条锁定的包记录。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockPackage {
    pub version: String,
    pub source: String,
    pub address: String,
    pub checksum: String,
    pub dependencies: Vec<String>,
    /// 相对锁文件所在目录的本地库路径（如 `pkg/工具`）；空表示按 `pkg/<名称>` 解析。
    pub path: String,
}

/// `nebula.lock` v1 的内存表示。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockFile {
    pub version: u32,
    pub engine_adapter: Option<u32>,
    pub packages: BTreeMap<String, LockPackage>,
}

impl LockFile {
    /// 新建空锁（v1）。
    pub fn new(engine_adapter: Option<u32>) -> Self {
        Self {
            version: LOCK_VERSION,
            engine_adapter,
            packages: BTreeMap::new(),
        }
    }

    /// 解析锁文本；只接受 `version = 1`。
    pub fn parse(text: &str) -> Result<Self, String> {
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
        if version != LOCK_VERSION {
            return Err(format!(
                "不支持的 nebula.lock 版本：{version}（当前支持 {LOCK_VERSION}）"
            ));
        }
        let engine_adapter = match table.get("engine_adapter") {
            Some(toml::Value::Integer(v)) if *v >= 0 => Some(*v as u32),
            Some(_) => return Err("nebula.lock 的 engine_adapter 应为非负整数".to_string()),
            None => None,
        };
        let mut packages = BTreeMap::new();
        if let Some(pkgs) = table.get("packages") {
            let map = pkgs
                .as_table()
                .ok_or_else(|| "nebula.lock 的 packages 应为表".to_string())?;
            for (name, val) in map {
                let t = val
                    .as_table()
                    .ok_or_else(|| format!("锁条目「{name}」应为表"))?;
                let s = |k: &str| -> Result<String, String> {
                    match t.get(k) {
                        None => Ok(String::new()),
                        Some(toml::Value::String(s)) => Ok(s.trim().to_string()),
                        Some(_) => Err(format!("锁条目「{name}」的 {k} 应为字符串")),
                    }
                };
                let mut dependencies = Vec::new();
                match t.get("dependencies") {
                    None => {}
                    Some(toml::Value::Array(a)) => {
                        for item in a {
                            let s = item
                                .as_str()
                                .ok_or_else(|| format!("锁条目「{name}」的 dependencies 应为字符串数组"))?;
                            if !s.trim().is_empty() {
                                dependencies.push(s.trim().to_string());
                            }
                        }
                    }
                    Some(_) => {
                        return Err(format!("锁条目「{name}」的 dependencies 应为字符串数组"))
                    }
                }
                packages.insert(
                    name.clone(),
                    LockPackage {
                        version: s("version")?,
                        source: s("source")?,
                        address: s("address")?,
                        checksum: s("checksum")?,
                        dependencies,
                        path: s("path")?,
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

    /// 渲染锁文本：固定字段顺序、包按名称排序，保证同内容字节一致。
    pub fn render(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("version = {}\n", self.version.max(LOCK_VERSION)));
        if let Some(adapter) = self.engine_adapter {
            s.push_str(&format!("engine_adapter = {}\n", adapter));
        }
        for (name, p) in &self.packages {
            s.push('\n');
            s.push_str(&format!("[packages.{}]\n", project::toml_string(name)));
            s.push_str(&format!("version = {}\n", project::toml_string(&p.version)));
            s.push_str(&format!("source = {}\n", project::toml_string(&p.source)));
            s.push_str(&format!("address = {}\n", project::toml_string(&p.address)));
            s.push_str(&format!(
                "checksum = {}\n",
                project::toml_string(&p.checksum)
            ));
            let mut deps = p.dependencies.clone();
            deps.sort();
            deps.dedup();
            let list: Vec<String> = deps.iter().map(|d| project::toml_string(d)).collect();
            s.push_str(&format!("dependencies = [{}]\n", list.join(", ")));
            if !p.path.trim().is_empty() {
                s.push_str(&format!("path = {}\n", project::toml_string(p.path.trim())));
            }
        }
        s
    }

    /// 读取锁文件；不存在返回 Ok(None)。
    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("读取锁文件失败（{}）：{e}", path.display())),
        };
        Self::parse(&text).map(Some)
    }

    /// 写出锁文件（确定性格式，原子替换）。
    pub fn write(&self, path: &Path) -> Result<(), String> {
        project::write_text_atomic(path, &self.render())
    }

    /// 写入 / 覆盖一条包记录。
    pub fn upsert(&mut self, name: &str, package: LockPackage) {
        self.packages.insert(name.to_string(), package);
    }

    /// 移除一条包记录；返回是否真的删除了。
    pub fn remove(&mut self, name: &str) -> bool {
        self.packages.remove(name).is_some()
    }

    /// 按安装地址查找锁记录。
    pub fn find_by_address(&self, address: &str) -> Option<(&String, &LockPackage)> {
        let target = address.trim().trim_end_matches('/');
        if target.is_empty() {
            return None;
        }
        self.packages
            .iter()
            .find(|(_, p)| p.address.trim().trim_end_matches('/') == target)
    }
}

/// 由 pkg 根推断锁文件所在目录（项目根）：pkg 根内有清单时取自身，否则取父目录。
pub fn lock_dir_of(pkg_root: &Path) -> PathBuf {
    if pkg_root.join(TOML_MANIFEST_FILE).is_file() || pkg_root.join(MANIFEST_FILE).is_file() {
        return pkg_root.to_path_buf();
    }
    pkg_root
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| pkg_root.to_path_buf())
}

/// 读取项目清单：`nebula.toml` 优先，其次旧 `nebula.ini`（转成新结构）。
pub fn read_project_any(dir: &Path) -> Result<Option<ProjectManifest>, String> {
    if let Some(p) = project::read_project(dir)? {
        return Ok(Some(p));
    }
    let ini = dir.join(MANIFEST_FILE);
    if !ini.is_file() {
        return Ok(None);
    }
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(legacy) = read_manifest_file(&ini, &fallback) else {
        return Ok(None);
    };
    Ok(Some(legacy_to_project(&legacy)))
}

/// 把目录路径转成相对锁目录的 `/` 分隔路径；不在锁目录下时回退 `pkg/<目录名>`。
fn rel_path(lock_dir: &Path, dir: &Path) -> String {
    let rel = dir
        .strip_prefix(lock_dir)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    if !rel.is_empty() {
        return rel.trim_matches('/').to_string();
    }
    let name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("pkg/{}", name)
}

/// 依地址判断锁来源：`official/` 前缀算官方包，其余远程地址算 git。
fn classify_source(address: &str) -> &'static str {
    let a = address.trim();
    if a.starts_with("official/")
        || a.starts_with("official:")
        || a.starts_with("nebula:official/")
    {
        SOURCE_OFFICIAL
    } else {
        SOURCE_GIT
    }
}

/// 依赖目标去掉版本约束后的文本。
fn strip_constraint(entry: &str) -> String {
    let s = entry.trim();
    match s.rsplit_once('@') {
        Some((t, _)) if !t.trim().is_empty() => t.trim().to_string(),
        _ => s.to_string(),
    }
}

/// 查找项目清单里指向该库的依赖声明键（按目录名 / 地址 / path 匹配）。
fn find_decl<'a>(
    project: Option<&'a ProjectManifest>,
    lock_dir: &Path,
    folder: &str,
    address: &str,
    dir: &Path,
) -> Option<(&'a String, &'a DependencyDecl)> {
    let p = project?;
    let dir_norm = normalize_path(dir);
    for (key, decl) in &p.dependencies {
        if key.trim() == folder {
            return Some((key, decl));
        }
        if !address.is_empty() {
            if let Some(a) = decl.address.as_deref() {
                if a.trim().trim_end_matches('/') == address.trim().trim_end_matches('/') {
                    return Some((key, decl));
                }
            }
        }
        if let Some(path) = decl.path.as_deref() {
            if !path.trim().is_empty() {
                let candidate = normalize_path(&lock_dir.join(path.trim()));
                if candidate == dir_norm {
                    return Some((key, decl));
                }
            }
        }
    }
    None
}

fn normalize_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 为一个库目录生成锁条目；无地址且不是 `path` 依赖时返回 None（不进锁）。
pub fn package_entry(
    lock_dir: &Path,
    dir: &Path,
    project: Option<&ProjectManifest>,
) -> Result<Option<(String, LockPackage)>, String> {
    let Some(manifest) = read_manifest(dir) else {
        return Ok(None);
    };
    let folder = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let declared_address = manifest.address.trim().to_string();
    let decl = find_decl(project, lock_dir, &folder, &declared_address, dir);
    let path_decl = decl.and_then(|(_, d)| d.path.as_deref().map(str::trim).filter(|p| !p.is_empty()));
    let address = if !declared_address.is_empty() {
        declared_address
    } else {
        decl.and_then(|(_, d)| d.address.clone())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let source = if path_decl.is_some() {
        SOURCE_PATH
    } else if !address.is_empty() {
        classify_source(&address)
    } else {
        return Ok(None);
    };
    let mut dependencies: Vec<String> = if !manifest.dep_decls.is_empty() {
        manifest
            .dep_decls
            .iter()
            .map(|d| {
                let target = d
                    .address
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(d.name.as_str());
                if looks_like_module(target) {
                    target.rsplit('/').next().unwrap_or(target).to_string()
                } else {
                    target.to_string()
                }
            })
            .collect()
    } else {
        manifest
            .dependencies
            .iter()
            .map(|e| {
                let t = strip_constraint(e);
                if looks_like_module(&t) {
                    t.rsplit('/').next().unwrap_or(&t).to_string()
                } else {
                    t
                }
            })
            .collect()
    };
    dependencies.retain(|d| !d.trim().is_empty());
    dependencies.sort();
    dependencies.dedup();
    let checksum = package_hash(dir)?;
    let key = decl
        .map(|(k, _)| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .unwrap_or(folder);
    Ok(Some((
        key,
        LockPackage {
            version: manifest.version.trim().to_string(),
            source: source.to_string(),
            address,
            checksum,
            dependencies,
            path: rel_path(lock_dir, dir),
        },
    )))
}

/// 检查清单与锁是否一致；返回不一致描述（空表示一致）。
pub fn check_manifest_lock(
    project: Option<&ProjectManifest>,
    lock: &LockFile,
    lock_dir: &Path,
    pkg_root: &Path,
) -> Vec<String> {
    let mut issues: Vec<String> = Vec::new();
    if lock.version != LOCK_VERSION {
        issues.push(format!(
            "nebula.lock 版本为 {}，当前只支持 {}",
            lock.version, LOCK_VERSION
        ));
    }
    for (name, p) in &lock.packages {
        if p.version.trim().is_empty() {
            issues.push(format!("锁条目「{name}」缺少 version"));
        }
    }
    let Some(project) = project else {
        return issues;
    };
    for (name, decl) in &project.dependencies {
        let locked = find_locked(lock, name, decl);
        if decl.lock_required() {
            let Some((_, p)) = locked else {
                issues.push(format!(
                    "清单依赖「{name}」未写入 nebula.lock（请运行 np lock 或 np install）"
                ));
                continue;
            };
            if let Err(e) = VersionReq::parse(&decl.version) {
                issues.push(format!("清单依赖「{name}」版本约束无效：{e}"));
            } else if let Ok(req) = VersionReq::parse(&decl.version) {
                if !req.matches(&p.version) {
                    issues.push(format!(
                        "清单依赖「{name}」要求 {}，锁中版本 {} 不满足（请运行 np update 或 np install）",
                        req.display(),
                        if p.version.is_empty() {
                            "（无版本）".to_string()
                        } else {
                            p.version.clone()
                        }
                    ));
                }
            }
            if let Some(path) = decl.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let dir = lock_dir.join(path);
                if !dir.is_dir() {
                    issues.push(format!(
                        "清单依赖「{name}」声明的本地路径不存在：{}",
                        path
                    ));
                }
            }
        } else if let Some((_, p)) = locked {
            // 无地址 / path 的本地依赖不进锁；若人工写了锁条目也要满足清单约束。
            if let Ok(req) = VersionReq::parse(&decl.version) {
                if !req.matches(&p.version) {
                    issues.push(format!(
                        "清单依赖「{name}」要求 {}，锁中版本 {} 不满足（请运行 np update 或 np install）",
                        req.display(),
                        p.version
                    ));
                }
            }
        }
    }
    // 锁条目的直接依赖必须也能解析：在锁里、已安装或属于清单 path 依赖。
    for (name, p) in &lock.packages {
        for dep in &p.dependencies {
            if dep.is_empty() || dep.contains('/') || dep.contains('@') {
                continue;
            }
            if lock.packages.contains_key(dep) {
                continue;
            }
            if pkg_root.join(dep).is_dir() {
                continue;
            }
            let declared_path = project.dependencies.values().any(|d| {
                d.name.trim() == dep.trim() && d.path.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
            });
            if declared_path {
                continue;
            }
            issues.push(format!("锁条目「{name}」的依赖「{dep}」未锁定也未安装"));
        }
    }
    issues
}

/// 在锁里按依赖键或地址查找对应条目。
fn find_locked<'a>(
    lock: &'a LockFile,
    name: &str,
    decl: &DependencyDecl,
) -> Option<(&'a String, &'a LockPackage)> {
    if let Some(p) = lock.packages.get_key_value(name) {
        return Some(p);
    }
    if let Some(addr) = decl.address.as_deref() {
        if let Some(found) = lock.find_by_address(addr) {
            return Some(found);
        }
    }
    if let Some(path) = decl.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let want = path.replace('\\', "/");
        let want = want.trim_matches('/');
        if let Some(p) = lock.packages.iter().find(|(_, p)| {
            p.path.trim().replace('\\', "/").trim_matches('/').ends_with(want)
        }) {
            return Some(p);
        }
    }
    None
}

/// 校验清单与锁一致（`--frozen` / `--locked` 用）；不一致直接返回错误。
pub fn ensure_consistent(project_dir: &Path, pkg_root: &Path) -> Result<LockFile, String> {
    let project = read_project_any(project_dir)?;
    let lock_path = project_dir.join(LOCK_FILE);
    let lock = match LockFile::read(&lock_path)? {
        Some(l) => l,
        None => {
            let requires = project
                .as_ref()
                .map(|p| p.dependencies.values().any(|d| d.lock_required()))
                .unwrap_or(false);
            if requires {
                return Err(format!(
                    "缺少锁文件 {}：清单声明了地址 / path 依赖；请运行 np lock 或 np install 生成",
                    lock_path.display()
                ));
            }
            return Ok(LockFile::new(project.as_ref().and_then(|p| p.adapter)));
        }
    };
    let issues = check_manifest_lock(project.as_ref(), &lock, project_dir, pkg_root);
    if !issues.is_empty() {
        return Err(format!(
            "清单与 nebula.lock 不一致（--locked / --frozen）：\n - {}",
            issues.join("\n - ")
        ));
    }
    Ok(lock)
}

/// 安装后按已落盘目录更新锁记录（覆盖被安装 / 替换的条目）。
pub fn record_installed(pkg_root: &Path, names: &[String]) -> Result<bool, String> {
    let lock_dir = lock_dir_of(pkg_root);
    let project = read_project_any(&lock_dir)?;
    let lock_path = lock_dir.join(LOCK_FILE);
    let mut lock = match LockFile::read(&lock_path)? {
        Some(l) => l,
        None => LockFile::new(project.as_ref().and_then(|p| p.adapter)),
    };
    if lock.engine_adapter.is_none() {
        lock.engine_adapter = project.as_ref().and_then(|p| p.adapter);
    }
    let mut changed = false;
    for name in names {
        let dir = pkg_root.join(name);
        if !dir.is_dir() {
            continue;
        }
        match package_entry(&lock_dir, &dir, project.as_ref())? {
            Some((key, entry)) => {
                if lock.packages.get(&key) != Some(&entry) {
                    lock.upsert(&key, entry);
                    changed = true;
                }
                // 依赖键改成别名后，旧的同名目录条目清掉。
                if key != *name && lock.remove(name) {
                    changed = true;
                }
            }
            None => {
                if lock.remove(name) {
                    changed = true;
                }
            }
        }
    }
    if changed {
        lock.write(&lock_path)?;
    }
    Ok(changed)
}

/// 删除库后清理锁里对应记录。
pub fn record_removed(pkg_root: &Path, name: &str) -> Result<bool, String> {
    let lock_dir = lock_dir_of(pkg_root);
    let lock_path = lock_dir.join(LOCK_FILE);
    let Some(mut lock) = LockFile::read(&lock_path)? else {
        return Ok(false);
    };
    let mut changed = lock.remove(name);
    let removed: Vec<String> = lock
        .packages
        .iter()
        .filter(|(k, p)| {
            let p_path = p.path.trim().replace('\\', "/");
            p_path == format!("pkg/{}", name)
                || p_path == name
                || k.ends_with(&format!("/{}", name))
        })
        .map(|(k, _)| k.clone())
        .collect();
    for k in removed {
        if lock.remove(&k) {
            changed = true;
        }
    }
    if changed {
        lock.write(&lock_path)?;
    }
    Ok(changed)
}

/// 启动器补充锁：只补缺失记录，不改已有条目与校验和（`host::create` 调用）。
pub fn ensure_lock(pkg_root: &Path) -> Result<bool, String> {
    if !pkg_root.is_dir() {
        return Ok(false);
    }
    // 锁可能写在 pkg 根（全局库布局）或项目根（pkg 的父目录）。
    let (lock_dir, lock_path) = if pkg_root.join(LOCK_FILE).is_file() {
        (pkg_root.to_path_buf(), pkg_root.join(LOCK_FILE))
    } else if let Some(parent) = pkg_root.parent() {
        if parent.join(LOCK_FILE).is_file() {
            (parent.to_path_buf(), parent.join(LOCK_FILE))
        } else {
            let dir = lock_dir_of(pkg_root);
            let path = dir.join(LOCK_FILE);
            (dir, path)
        }
    } else {
        let path = pkg_root.join(LOCK_FILE);
        (pkg_root.to_path_buf(), path)
    };
    let existed = lock_path.is_file();
    let project = read_project_any(&lock_dir)?;
    let mut lock = match LockFile::read(&lock_path)? {
        Some(l) => l,
        None => LockFile::new(project.as_ref().and_then(|p| p.adapter)),
    };
    let mut changed = false;
    if lock.engine_adapter.is_none() {
        if let Some(adapter) = project.as_ref().and_then(|p| p.adapter) {
            lock.engine_adapter = Some(adapter);
            changed = true;
        }
    }
    for p in scan(pkg_root) {
        let Ok(Some((key, entry))) = package_entry(&lock_dir, &p.dir, project.as_ref()) else {
            continue;
        };
        if !lock.packages.contains_key(&key) {
            lock.upsert(&key, entry);
            changed = true;
        }
    }
    // 没有锁文件且没有可入锁的库时不落盘，避免给纯本地项目凭空造锁。
    if !changed && !existed {
        return Ok(false);
    }
    if changed {
        lock.write(&lock_path)?;
    }
    Ok(changed)
}

/// 列出所有可入锁的库目录：已安装库 + 清单声明的 `path` 依赖。
fn collect_lockable_dirs(
    lock_dir: &Path,
    pkg_root: &Path,
    project: Option<&ProjectManifest>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = scan(pkg_root).into_iter().map(|p| p.dir).collect();
    if let Some(project) = project {
        for decl in project.dependencies.values() {
            let Some(path) = decl.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let dir = lock_dir.join(path);
            if crate::pkg::package::is_package_dir(&dir)
                && !dirs.iter().any(|d| normalize_path(d) == normalize_path(&dir))
            {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// `np lock [--force]`：补齐缺失记录；`--force` 重算全部条目并剪掉失效条目。
pub fn refresh_lock(lock_dir: &Path, pkg_root: &Path, force: bool) -> Result<LockFile, String> {
    let project = read_project_any(lock_dir)?;
    let lock_path = lock_dir.join(LOCK_FILE);
    let existing = LockFile::read(&lock_path)?;
    let mut lock = match existing {
        Some(l) => l,
        None => LockFile::new(project.as_ref().and_then(|p| p.adapter)),
    };
    if force {
        lock.packages.clear();
        if let Some(p) = &project {
            lock.engine_adapter = p.adapter;
        }
    } else if lock.engine_adapter.is_none() {
        lock.engine_adapter = project.as_ref().and_then(|p| p.adapter);
    }
    for dir in collect_lockable_dirs(lock_dir, pkg_root, project.as_ref()) {
        let Some((key, entry)) = package_entry(lock_dir, &dir, project.as_ref())? else {
            continue;
        };
        if lock.packages.contains_key(&key) && !force {
            continue;
        }
        lock.upsert(&key, entry);
    }
    lock.write(&lock_path)?;
    Ok(lock)
}

/// 校验结果（`np verify` 项目模式）。
#[derive(Debug, Clone, Default)]
pub struct VerifyReport {
    pub packages: usize,
    pub issues: Vec<String>,
    pub warnings: Vec<String>,
}

impl VerifyReport {
    /// 是否全部校验通过。
    pub fn ok(&self) -> bool {
        self.issues.is_empty()
    }

    /// JSON 输出。
    pub fn json(&self, lock_path: &Path) -> serde_json::Value {
        serde_json::json!({
            "status": if self.ok() { "ok" } else { "error" },
            "lock": lock_path.to_string_lossy(),
            "packages": self.packages,
            "issues": self.issues,
            "warnings": self.warnings,
        })
    }
}

/// `np verify`（项目模式）：校验清单一致性、已安装版本与内容校验和。
pub fn verify_project(lock_dir: &Path, pkg_root: &Path) -> Result<VerifyReport, String> {
    let lock_path = lock_dir.join(LOCK_FILE);
    let lock = LockFile::read(&lock_path)?
        .ok_or_else(|| format!("缺少锁文件：{}；请先运行 np lock", lock_path.display()))?;
    let project = read_project_any(lock_dir)?;
    let mut report = VerifyReport {
        packages: lock.packages.len(),
        ..VerifyReport::default()
    };
    if let Some(w) = consistency_warning(lock_dir) {
        report.warnings.push(w);
    }
    report
        .issues
        .extend(check_manifest_lock(project.as_ref(), &lock, lock_dir, pkg_root));
    for (name, p) in &lock.packages {
        let dir = if p.path.trim().is_empty() {
            pkg_root.join(name)
        } else {
            lock_dir.join(p.path.trim().replace('\\', "/"))
        };
        if !crate::pkg::package::is_package_dir(&dir) {
            report.issues.push(format!(
                "已锁定「{name}」但未安装：{}；请运行 np install",
                dir.display()
            ));
            continue;
        }
        let actual_version = read_manifest(&dir)
            .map(|m| m.version.trim().to_string())
            .unwrap_or_default();
        if actual_version != p.version.trim() {
            report.issues.push(format!(
                "已安装版本与锁不一致：{name}（本地={}，锁={}）；请运行 np install 或 np lock --force",
                if actual_version.is_empty() {
                    "（无版本）"
                } else {
                    &actual_version
                },
                p.version
            ));
        }
        if p.checksum.trim().is_empty() {
            report.issues.push(format!(
                "锁条目「{name}」缺少 checksum；请运行 np lock --force"
            ));
        } else {
            match package_hash(&dir) {
                Ok(actual) if actual == p.checksum.trim() => {}
                Ok(actual) => report.issues.push(format!(
                    "校验和不匹配：{name}（锁={}，实际={actual}）；库内容被修改或版本不符",
                    p.checksum.trim()
                )),
                Err(e) => report
                    .issues
                    .push(format!("无法计算「{name}」校验和：{e}")),
            }
        }
    }
    Ok(report)
}

/// 更新结果（`np update`）。
#[derive(Debug, Clone, Default)]
pub struct UpdateReport {
    pub updated: Vec<String>,
    /// 已在约束内、无需改动但刷新了锁的库。
    pub unchanged: Vec<String>,
}

impl UpdateReport {
    /// JSON 输出。
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "updated": self.updated,
            "unchanged": self.unchanged,
        })
    }
}

/// `np update`：在清单约束内升级依赖并重写锁；本地已满足约束时只刷新锁。
pub fn update_project(lock_dir: &Path, pkg_root: &Path) -> Result<UpdateReport, String> {
    let project = read_project_any(lock_dir)?
        .ok_or_else(|| format!("缺少项目清单（nebula.toml / nebula.ini）：{}", lock_dir.display()))?;
    let mut report = UpdateReport::default();
    for (name, decl) in &project.dependencies {
        if decl.path.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
            report.unchanged.push(name.clone());
            continue;
        }
        let req = VersionReq::parse(&decl.version)
            .map_err(|e| format!("依赖「{name}」版本约束无效：{e}"))?;
        let installed = installed_for_dep(pkg_root, name, decl);
        let address = decl
            .address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| {
                installed
                    .as_ref()
                    .map(|p| p.manifest.address.trim().to_string())
                    .filter(|s| !s.is_empty())
            });
        match installed {
            Some(pkg) if req.matches(&pkg.manifest.version) => {
                report.unchanged.push(name.clone());
            }
            Some(pkg) => {
                let Some(address) = address else {
                    return Err(format!(
                        "本地库「{name}」版本 {} 不满足约束 {}，且未声明地址，无法自动升级；请先手动更新该库",
                        pkg.manifest.version,
                        req.display()
                    ));
                };
                let Some(ver) = req.exact_version() else {
                    return Err(format!(
                        "依赖「{name}」约束 {} 需要远端选择版本，无法离线升级；请写精确版本后运行 np install",
                        req.display()
                    ));
                };
                let spec = format!("{}@{}", address, ver);
                crate::pkg::install::install(
                    &spec,
                    &crate::pkg::install::InstallOptions {
                        root: pkg_root.to_path_buf(),
                        name: Some(name.clone()),
                        force: true,
                        ..Default::default()
                    },
                )?;
                report.updated.push(name.clone());
            }
            None => {
                let Some(address) = address else {
                    return Err(format!("依赖「{name}」未安装且未声明地址；请运行 np install"));
                };
                let Some(ver) = req.exact_version() else {
                    return Err(format!(
                        "依赖「{name}」未安装且约束 {} 不是精确版本，无法离线选择版本；请运行 np install <来源>",
                        req.display()
                    ));
                };
                let spec = format!("{}@{}", address, ver);
                crate::pkg::install::install(
                    &spec,
                    &crate::pkg::install::InstallOptions {
                        root: pkg_root.to_path_buf(),
                        name: Some(name.clone()),
                        force: true,
                        ..Default::default()
                    },
                )?;
                report.updated.push(name.clone());
            }
        }
        if let Some(pkg) = installed_for_dep(pkg_root, name, decl) {
            if !req.matches(&pkg.manifest.version) {
                return Err(format!(
                    "依赖「{name}」更新后版本 {} 仍不满足约束 {}",
                    pkg.manifest.version,
                    req.display()
                ));
            }
        }
    }
    // 在约束内也重写锁条目（版本 / 校验和与本地一致）。
    let _ = refresh_lock(lock_dir, pkg_root, false)?;
    if let Some(lock) = LockFile::read(&lock_dir.join(LOCK_FILE))? {
        let mut changed = false;
        let mut next = lock;
        for dir in collect_lockable_dirs(lock_dir, pkg_root, Some(&project)) {
            let Some((key, entry)) = package_entry(lock_dir, &dir, Some(&project))? else {
                continue;
            };
            if next.packages.get(&key) != Some(&entry) {
                next.upsert(&key, entry);
                changed = true;
            }
        }
        if changed {
            next.write(&lock_dir.join(LOCK_FILE))?;
        }
    }
    Ok(report)
}

/// 按库名或地址定位已安装的依赖库。
fn installed_for_dep(
    pkg_root: &Path,
    name: &str,
    decl: &DependencyDecl,
) -> Option<crate::pkg::package::Package> {
    if let Ok(p) = find(pkg_root, name.trim()) {
        return Some(p);
    }
    let addr = decl.address.as_deref()?.trim().trim_end_matches('/');
    if addr.is_empty() {
        return None;
    }
    scan(pkg_root)
        .into_iter()
        .find(|p| p.manifest.address.trim().trim_end_matches('/') == addr)
}

/// 添加结果（`np add`）。
#[derive(Debug, Clone, Default)]
pub struct AddReport {
    pub name: String,
    pub constraint: String,
    pub installed: bool,
    pub dir: Option<PathBuf>,
}

impl AddReport {
    /// JSON 输出。
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "added": self.name,
            "constraint": self.constraint,
            "installed": self.installed,
            "dir": self.dir.as_ref().map(|d| d.to_string_lossy().to_string()),
        })
    }
}

/// 拆 `名称@约束`；约束缺省为 `*`。
pub fn parse_dep_spec(spec: &str) -> Result<(String, String), String> {
    let s = spec.trim();
    if s.is_empty() {
        return Err("缺少依赖名".to_string());
    }
    let (name, raw) = match s.rsplit_once('@') {
        Some((n, v)) if !n.trim().is_empty() => (n.trim(), v.trim()),
        _ => (s, ""),
    };
    if !is_safe_segment(name) {
        return Err(format!("非法的依赖名：{name}"));
    }
    if !raw.is_empty() {
        VersionReq::parse(raw).map_err(|e| format!("版本约束无效（{raw}）：{e}"))?;
    }
    let constraint = if raw.is_empty() { "*".to_string() } else { raw.to_string() };
    Ok((name.to_string(), constraint))
}

/// `np add 名称[@约束]`：先校验已安装版本；未安装时按索引地址安装（离线失败即报错且不改清单）。
pub fn add_dependency(
    lock_dir: &Path,
    pkg_root: &Path,
    spec: &str,
    force: bool,
) -> Result<AddReport, String> {
    let (name, constraint) = parse_dep_spec(spec)?;
    let req = VersionReq::parse(&constraint).map_err(|e| format!("版本约束无效：{e}"))?;
    let mut project = project::read_project(lock_dir)?
        .ok_or_else(|| format!("缺少 nebula.toml：{}；请先运行 np init", lock_dir.display()))?;
    let existing = project.dependencies.get(&name).cloned();
    let mut decl = existing.clone().unwrap_or_else(|| DependencyDecl {
        name: name.clone(),
        ..DependencyDecl::default()
    });
    decl.name = name.clone();
    decl.version = constraint.clone();
    let mut installed_now = false;
    let installed = installed_for_dep(pkg_root, &name, &decl);
    let had_installed = installed.is_some();
    if let Some(pkg) = installed {
        if !req.matches(&pkg.manifest.version) {
            let address = decl
                .address
                .clone()
                .or_else(|| {
                    let a = pkg.manifest.address.trim().to_string();
                    if a.is_empty() {
                        None
                    } else {
                        Some(a)
                    }
                })
                .ok_or_else(|| {
                    format!(
                        "已安装的「{name}」版本 {} 不满足约束 {}，且未声明地址无法自动更新；请先手动更新该库",
                        pkg.manifest.version, constraint
                    )
                })?;
            let Some(ver) = req.exact_version() else {
                return Err(format!(
                    "已安装的「{name}」版本 {} 不满足约束 {}；范围约束需手动升级该库或写精确版本",
                    pkg.manifest.version, constraint
                ));
            };
            let target_spec = format!("{}@{}", address, ver);
            crate::pkg::install::install(
                &target_spec,
                &crate::pkg::install::InstallOptions {
                    root: pkg_root.to_path_buf(),
                    name: Some(name.clone()),
                    force: true,
                    ..Default::default()
                },
            )?;
            installed_now = true;
        }
    } else {
        // 未安装：尝试用本地索引里的地址安装；没有地址则报错不改清单。
        let indexed = crate::pkg::index::resolve_spec(lock_dir, &name).map(|(_, address)| address);
        if decl.address.is_none() {
            decl.address = indexed.clone();
        }
        let address = decl.address.clone().filter(|s| !s.trim().is_empty());
        let Some(address) = address else {
            return Err(format!(
                "本地未安装「{name}」，库索引里也没有它的地址；请运行 np install <来源> 安装，或在 nebula.toml 的 [dependencies] 声明地址"
            ));
        };
        let target_spec = match req.exact_version() {
            Some(v) => format!("{}@{}", address, v),
            None => address.clone(),
        };
        crate::pkg::install::install(
            &target_spec,
            &crate::pkg::install::InstallOptions {
                root: pkg_root.to_path_buf(),
                name: Some(name.clone()),
                force,
                ..Default::default()
            },
        )
        .map_err(|e| format!("安装「{name}」失败（清单未改动）：{e}"))?;
        installed_now = true;
    }
    project.dependencies.insert(name.clone(), decl.clone());
    project::write_project(lock_dir, &project)?;
    // 同步锁：已安装且可入锁就写入 / 更新；不可入锁则清掉旧条目。
    let lock_path = lock_dir.join(LOCK_FILE);
    let mut lock = match LockFile::read(&lock_path)? {
        Some(l) => l,
        None => LockFile::new(project.adapter),
    };
    if lock.engine_adapter.is_none() {
        lock.engine_adapter = project.adapter;
    }
    let dir = installed_for_dep(pkg_root, &name, &decl).map(|p| p.dir);
    let mut changed = false;
    if let Some(dir) = dir.as_deref() {
        match package_entry(lock_dir, dir, Some(&project))? {
            Some((key, entry)) => {
                if lock.packages.get(&key) != Some(&entry) {
                    lock.upsert(&key, entry);
                    changed = true;
                }
            }
            None => {
                if lock.remove(&name) {
                    changed = true;
                }
            }
        }
    }
    if changed || !lock_path.is_file() {
        lock.write(&lock_path)?;
    }
    Ok(AddReport {
        name,
        constraint,
        installed: installed_now || had_installed,
        dir,
    })
}

/// `np remove 名称`：删除依赖声明、锁条目并卸载已安装库；未声明时等同删除库。
pub fn remove_dependency(
    lock_dir: &Path,
    pkg_root: &Path,
    name: &str,
    force: bool,
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("remove 缺少库名".to_string());
    }
    let project = project::read_project(lock_dir)?;
    let mut removed_decl: Option<(String, DependencyDecl)> = None;
    if let Some(p) = &project {
        if let Some(decl) = p.dependencies.get(name) {
            removed_decl = Some((name.to_string(), decl.clone()));
        }
    }
    if let Some((key, decl)) = removed_decl {
        // 先卸载已安装库；被其它库依赖时按 force 决定是否拒绝（失败则不改清单）。
        if let Some(pkg) = installed_for_dep(pkg_root, &key, &decl) {
            crate::pkg::install::remove(pkg_root, &pkg.name, force)?;
        }
        let mut project = project.unwrap_or_default();
        project.dependencies.remove(&key);
        project::write_project(lock_dir, &project)?;
        let lock_path = lock_dir.join(LOCK_FILE);
        if let Some(mut lock) = LockFile::read(&lock_path)? {
            let mut changed = lock.remove(&key);
            if let Some(addr) = decl.address.as_deref().filter(|s| !s.trim().is_empty()) {
                let target = addr.trim().trim_end_matches('/').to_string();
                let keys: Vec<String> = lock
                    .packages
                    .iter()
                    .filter(|(_, p)| p.address.trim().trim_end_matches('/') == target)
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in keys {
                    if lock.remove(&k) {
                        changed = true;
                    }
                }
            }
            if changed {
                lock.write(&lock_path)?;
            }
        }
        return Ok(format!("已移除依赖：{key}"));
    }
    let result = crate::pkg::install::remove(pkg_root, name, force)?;
    let _ = record_removed(pkg_root, name)?;
    Ok(format!("已删除：{}（{}）", result.name, result.dir.display()))
}

/// `np init`：生成 `nebula.toml` 与空的 `nebula.lock` 骨架。
pub fn init_project(dir: &Path, name: Option<&str>, force: bool) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("创建项目目录失败（{}）：{e}", dir.display()))?;
    let toml_path = dir.join(TOML_MANIFEST_FILE);
    if toml_path.exists() && !force {
        return Err(format!(
            "nebula.toml 已存在：{}（使用 --force 覆盖）",
            toml_path.display()
        ));
    }
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if fallback.is_empty() { "nebula-app" } else { &fallback });
    if !is_safe_segment(name) {
        return Err(format!("非法的项目名：{name}"));
    }
    let manifest = ProjectManifest {
        package: project::PackageInfo {
            name: name.to_string(),
            version: "0.1.0".to_string(),
            kind: "app".to_string(),
            ..project::PackageInfo::default()
        },
        adapter: Some(nebula::LIB_ADAPTER_VERSION),
        types_policy: project::TypesPolicy::Lenient,
        dependencies: BTreeMap::new(),
        autostart: false,
        auto_update: false,
    };
    project::write_project(dir, &manifest)?;
    let pkg_dir = dir.join("pkg");
    let _ = std::fs::create_dir_all(&pkg_dir);
    let lock_path = dir.join(LOCK_FILE);
    if !lock_path.exists() || force {
        LockFile::new(manifest.adapter).write(&lock_path)?;
    }
    Ok(toml_path)
}

/// `np migrate`：把项目根的 `nebula.ini` 转成 `nebula.toml`（保留旧文件）。
pub fn migrate_project(dir: &Path, force: bool) -> Result<String, String> {
    let ini = dir.join(MANIFEST_FILE);
    if !ini.is_file() {
        return Err(format!(
            "没有可迁移的 nebula.ini：{}",
            ini.display()
        ));
    }
    let toml_path = dir.join(TOML_MANIFEST_FILE);
    if toml_path.exists() && !force {
        return Err(format!(
            "nebula.toml 已存在：{}（使用 --force 覆盖）",
            toml_path.display()
        ));
    }
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let legacy = read_manifest_file(&ini, &fallback)
        .ok_or_else(|| format!("读取 nebula.ini 失败：{}", ini.display()))?;
    let project_manifest = legacy_to_project(&legacy);
    project::write_project(dir, &project_manifest)?;
    Ok(format!(
        "已迁移：{} -> {}（依赖 {} 条）",
        ini.display(),
        toml_path.display(),
        project_manifest.dependencies.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_lock_{}_{}_{}",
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

    fn make_lib(root: &Path, name: &str, version: &str, address: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let addr = if address.is_empty() {
            String::new()
        } else {
            format!("地址 = {}\n", address)
        };
        std::fs::write(
            dir.join("nebula.ini"),
            format!("名称 = {name}\n版本 = {version}\n{addr}"),
        )
        .unwrap();
        std::fs::write(dir.join("main.n"), format!("\n[公开函数]问候\n{name}\n")).unwrap();
    }

    /// 渲染 → 解析往返一致，且包顺序固定（与插入顺序无关）。
    #[test]
    fn lock_render_parse_roundtrip_and_sorted() {
        let mut a = LockFile::new(Some(7));
        a.upsert(
            "工具",
            LockPackage {
                version: "2.0.3".to_string(),
                source: SOURCE_GIT.to_string(),
                address: "github.com/acme/nebula-tools/工具".to_string(),
                checksum: "sha256:abc".to_string(),
                dependencies: vec!["官方HTTP".to_string()],
                path: "pkg/工具".to_string(),
            },
        );
        a.upsert(
            "官方HTTP",
            LockPackage {
                version: "1.2.0".to_string(),
                source: SOURCE_OFFICIAL.to_string(),
                address: "official/http".to_string(),
                checksum: "sha256:def".to_string(),
                dependencies: vec![],
                path: "pkg/官方HTTP".to_string(),
            },
        );
        let text = a.render();
        let pos_h = text.find("\"官方HTTP\"").unwrap();
        let pos_t = text.find("工具").unwrap();
        assert!(pos_h < pos_t, "包应按名称排序：\n{text}");
        assert!(text.contains("version = 1"));
        assert!(text.contains("engine_adapter = 7"));
        let back = LockFile::parse(&text).expect("parse lock");
        assert_eq!(back, a);
        assert_eq!(back.render(), text, "重复渲染字节一致");
    }

    /// 不支持的版本与非法字段给出明确错误。
    #[test]
    fn lock_rejects_bad_version() {
        let err = LockFile::parse("version = 2\n").unwrap_err();
        assert!(err.contains("不支持的 nebula.lock 版本"), "{err}");
        assert!(LockFile::parse("").is_err());
        assert!(LockFile::parse("version = 1\n[packages.x]\nversion = 1\n").is_err());
    }

    /// 无地址且未声明 path 的本地库不进锁；有地址的进锁（source=git）。
    #[test]
    fn lock_local_libs_skipped_and_address_locked() {
        let base = temp_dir("local_skip");
        let pkg = base.join("pkg");
        make_lib(&pkg, "本地库", "1.0.0", "");
        make_lib(&pkg, "远程库", "1.2.0", "github.com/acme/remote/远程库");
        let changed = ensure_lock(&pkg).expect("ensure_lock");
        assert!(changed);
        let lock = LockFile::read(&base.join(LOCK_FILE)).unwrap().expect("lock");
        assert!(!lock.packages.contains_key("本地库"));
        let remote = &lock.packages["远程库"];
        assert_eq!(remote.version, "1.2.0");
        assert_eq!(remote.source, SOURCE_GIT);
        assert_eq!(remote.address, "github.com/acme/remote/远程库");
        assert_eq!(remote.path, "pkg/远程库");
        assert!(remote.checksum.starts_with("sha256:"));
        // 第二次运行不再改动。
        assert!(!ensure_lock(&pkg).expect("第二遍"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 只有本地库的项目不生成锁文件。
    #[test]
    fn ensure_lock_skips_pure_local_project() {
        let base = temp_dir("pure_local");
        let pkg = base.join("pkg");
        make_lib(&pkg, "本地库", "1.0.0", "");
        assert!(!ensure_lock(&pkg).expect("ensure_lock"));
        assert!(!base.join(LOCK_FILE).exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 清单 / 锁不一致检测：缺条目、版本不满足。
    #[test]
    fn check_manifest_lock_reports_mismatches() {
        let base = temp_dir("mismatch");
        let pkg = base.join("pkg");
        make_lib(&pkg, "工具", "1.9.0", "github.com/acme/tools/工具");
        let mut deps = BTreeMap::new();
        deps.insert(
            "工具".to_string(),
            DependencyDecl {
                name: "工具".to_string(),
                version: "^2.0".to_string(),
                address: Some("github.com/acme/tools/工具".to_string()),
                ..DependencyDecl::default()
            },
        );
        let project = ProjectManifest {
            dependencies: deps,
            ..ProjectManifest::default()
        };
        let mut lock = LockFile::new(None);
        lock.upsert(
            "工具",
            LockPackage {
                version: "1.9.0".to_string(),
                source: SOURCE_GIT.to_string(),
                address: "github.com/acme/tools/工具".to_string(),
                checksum: "sha256:x".to_string(),
                dependencies: vec![],
                path: "pkg/工具".to_string(),
            },
        );
        let issues = check_manifest_lock(Some(&project), &lock, &base, &pkg);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("不满足"), "{issues:?}");
        lock.packages.clear();
        let issues = check_manifest_lock(Some(&project), &lock, &base, &pkg);
        assert!(issues[0].contains("未写入 nebula.lock"), "{issues:?}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
