//! 库安装 / 删除：GitHub 仓库、zip 直链、本地目录与本地 zip。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::audit::PackageAudit;
use crate::dependency::{self, DependencySpec};
use crate::lock::{LockEntry, LockFile};
use crate::manifest::{is_safe_segment, read_manifest, Manifest};
use crate::package::{find, scan, Package};
use crate::signature::{self, TrustStore};

const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DEP_DEPTH: usize = 32;

/// 安装选项；`root` 是库根（通常是 `<程序目录>/pkg` 或当前目录）。
#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub root: PathBuf,
    /// 覆盖落盘短名（默认取仓库 / 目录名）。
    pub name: Option<String>,
    /// 覆盖作者命名空间（默认取清单 `作者`、仓库 owner，最后回退 `local`）。
    pub author: Option<String>,
    /// 目标已存在时覆盖。
    pub force: bool,
    /// 允许安装没有 `nebula.sig` 的包；默认拒绝。
    pub allow_unsigned: bool,
    /// 本次安装额外信任的公钥文件（不会写入可信密钥库）。
    pub trust_key: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct InstallResult {
    pub name: String,
    pub author: String,
    pub short: String,
    pub module: String,
    pub dir: PathBuf,
    pub version: String,
    pub replaced: bool,
    pub signed: bool,
    pub publisher: String,
    pub key_id: String,
    /// 清单声明的依赖（原始文本）。
    pub dependencies: Vec<String>,
}

impl InstallResult {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "installed": self.name,
            "author": self.author,
            "short": self.short,
            "module": self.module,
            "dir": self.dir.to_string_lossy(),
            "version": self.version,
            "replaced": self.replaced,
            "signed": self.signed,
            "publisher": self.publisher,
            "key_id": self.key_id,
            "dependencies": self.dependencies,
        })
    }
}

#[derive(Debug, Clone)]
pub struct RemoveResult {
    pub name: String,
    pub dir: PathBuf,
}

impl RemoveResult {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "removed": self.name,
            "dir": self.dir.to_string_lossy(),
        })
    }
}

struct Prepared {
    /// 已经定位到具体库根（不再需要剥顶层目录）。
    src: PathBuf,
    fallback_name: String,
    fallback_author: String,
    source: String,
    module: String,
    subdir: String,
    version: String,
}

/// 一次安装事务里已经落盘的动作；回滚时按相反顺序撤销。
enum TxnAction {
    New(PathBuf),
    Replaced { dest: PathBuf, backup: PathBuf },
}

/// 安装事务：任一依赖失败时，把本次已落盘的库与锁文件还原到安装前状态。
///
/// 顶层库先于依赖落盘，因此依赖失败必须回滚顶层库；升级场景还要把被覆盖的旧目录
/// 从备份移回，并恢复原锁文件字节。
struct InstallTxn {
    root: PathBuf,
    dir: PathBuf,
    lock_before: Option<Vec<u8>>,
    actions: Vec<TxnAction>,
}

impl InstallTxn {
    fn new(root: &Path) -> Result<Self, String> {
        let dir = root.join(format!(
            ".np-txn-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir)
            .map_err(|e| format!("创建安装事务目录失败（{}）：{e}", dir.display()))?;
        let lock_before = fs::read(root.join(crate::lock::LOCK_FILE)).ok();
        Ok(Self {
            root: root.to_path_buf(),
            dir,
            lock_before,
            actions: Vec::new(),
        })
    }

    fn record_new(&mut self, dest: &Path) {
        self.actions.push(TxnAction::New(dest.to_path_buf()));
    }

    /// 覆盖安装前把旧目录移入事务备份，回滚时移回。
    fn stash(&mut self, dest: &Path) -> Result<(), String> {
        let backup = self.dir.join(format!("备份-{}", self.actions.len()));
        move_path(dest, &backup)?;
        self.actions.push(TxnAction::Replaced {
            dest: dest.to_path_buf(),
            backup,
        });
        Ok(())
    }

    /// 安装成功：丢弃备份。
    fn commit(self) {
        let _ = fs::remove_dir_all(&self.dir);
    }

    /// 安装失败：撤销已落盘的库并恢复锁文件。
    fn rollback(&mut self) {
        for action in self.actions.iter().rev() {
            match action {
                TxnAction::New(dest) => {
                    let _ = remove_path_if_exists(dest);
                }
                TxnAction::Replaced { dest, backup } => {
                    let _ = remove_path_if_exists(dest);
                    let _ = move_path(backup, dest);
                }
            }
        }
        let lock_path = self.root.join(crate::lock::LOCK_FILE);
        match &self.lock_before {
            Some(bytes) => {
                let _ = fs::write(&lock_path, bytes);
            }
            None => {
                let _ = fs::remove_file(&lock_path);
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
        self.actions.clear();
    }
}

/// 安装一个库及其依赖；返回落盘位置与全名。
///
/// 顶层包安装完成后，按清单里的 `依赖` 递归解析：已安装且版本满足的依赖直接复用，
/// 缺失的远程依赖按精确版本自动安装；本地依赖缺失或版本不符时给出明确错误。
/// `--force` 允许把版本不符的依赖升级到远程精确版本。
///
/// 整个解析过程在一个事务里：任何一步失败都会撤掉本次新装的库、还原被覆盖的目录
/// 与 `nebula.lock`，避免留下「主库已装、依赖缺失」的半成品。
pub fn install(spec: &str, opts: &InstallOptions) -> Result<InstallResult, String> {
    if opts.root.as_os_str().is_empty() {
        return Err("缺少库根目录（--root）".to_string());
    }
    let mut txn = InstallTxn::new(&opts.root)?;
    let mut seen = HashSet::new();
    match install_with_deps(spec, opts, &mut seen, 0, &mut txn) {
        Ok(result) => {
            txn.commit();
            Ok(result)
        }
        Err(err) => {
            txn.rollback();
            Err(err)
        }
    }
}

fn install_with_deps(
    spec: &str,
    opts: &InstallOptions,
    seen: &mut HashSet<String>,
    depth: usize,
    txn: &mut InstallTxn,
) -> Result<InstallResult, String> {
    if depth > MAX_DEP_DEPTH {
        return Err(format!("依赖层级超过上限（{}）", MAX_DEP_DEPTH));
    }
    let result = install_one(spec, opts, txn)?;
    process_deps(&result.name, &result.dependencies, opts, seen, depth, txn)?;
    Ok(result)
}

fn install_one(
    spec: &str,
    opts: &InstallOptions,
    txn: &mut InstallTxn,
) -> Result<InstallResult, String> {
    let mut audit = PackageAudit::new("install");
    audit.source = spec.trim().to_string();
    let out = install_impl(spec, opts, txn, &mut audit);
    match &out {
        Ok(_) => audit.record("success"),
        Err(err) => {
            audit.error = err.clone();
            audit.record("failure");
        }
    }
    out
}

/// 处理一组依赖；`seen` 记录已进入解析流程的库全名，避免 A→B→A 循环。
fn process_deps(
    owner: &str,
    deps: &[String],
    opts: &InstallOptions,
    seen: &mut HashSet<String>,
    depth: usize,
    txn: &mut InstallTxn,
) -> Result<(), String> {
    if depth > MAX_DEP_DEPTH {
        return Err(format!("依赖层级超过上限（{}）", MAX_DEP_DEPTH));
    }
    if !seen.insert(owner.to_string()) {
        return Ok(());
    }
    for raw in deps {
        let dep = dependency::parse_entry(raw)
            .map_err(|e| format!("库「{}」的依赖「{}」无效：{}", owner, raw, e))?;
        install_dependency(&dep, opts, seen, depth + 1, txn)
            .map_err(|e| format!("安装「{}」的依赖「{}」失败：{}", owner, raw, e))?;
    }
    Ok(())
}

fn install_dependency(
    dep: &DependencySpec,
    opts: &InstallOptions,
    seen: &mut HashSet<String>,
    depth: usize,
    txn: &mut InstallTxn,
) -> Result<(), String> {
    let installed = find_dependency(&opts.root, &dep.target)?;
    if let Some(pkg) = &installed {
        if dep.req.matches(&pkg.manifest.version) {
            process_deps(
                &pkg.name,
                &pkg.manifest.dependencies,
                opts,
                seen,
                depth,
                txn,
            )?;
            return Ok(());
        }
        let Some(spec) = exact_remote_spec(dep, Some(pkg)) else {
            return Err(format!(
                "依赖「{}」要求 {}，已安装版本 {} 不满足；请手动更新该库，或改用精确版本并加 --force",
                dep.raw,
                dep.req.display(),
                version_label(&pkg.manifest.version)
            ));
        };
        if !opts.force {
            return Err(format!(
                "依赖「{}」要求 {}，已安装版本 {}；使用 --force 升级",
                dep.raw,
                dep.req.display(),
                version_label(&pkg.manifest.version)
            ));
        }
        let next = InstallOptions {
            name: None,
            author: None,
            force: true,
            ..opts.clone()
        };
        install_with_deps(&spec, &next, seen, depth, txn)?;
    } else {
        let Some(spec) = exact_remote_spec(dep, None) else {
            return Err(format!(
                "依赖「{}」未安装；请先 np install {} -g，或给远程依赖写精确版本（@1.2.3）",
                dep.raw, dep.target
            ));
        };
        let next = InstallOptions {
            name: None,
            author: None,
            ..opts.clone()
        };
        install_with_deps(&spec, &next, seen, depth, txn)?;
    }
    if let Some(pkg) = find_dependency(&opts.root, &dep.target)? {
        if !dep.req.matches(&pkg.manifest.version) {
            return Err(format!(
                "依赖「{}」安装后版本 {} 仍不满足 {}",
                dep.raw,
                version_label(&pkg.manifest.version),
                dep.req.display()
            ));
        }
        process_deps(
            &pkg.name,
            &pkg.manifest.dependencies,
            opts,
            seen,
            depth,
            txn,
        )?;
    } else {
        return Err(format!("依赖「{}」安装后无法定位", dep.raw));
    }
    Ok(())
}

fn version_label(v: &str) -> String {
    if v.trim().is_empty() {
        "（无版本）".to_string()
    } else {
        format!("v{}", v.trim())
    }
}

fn find_dependency(root: &Path, target: &str) -> Result<Option<Package>, String> {
    if crate::lock::looks_like_module(target) {
        let lock = LockFile::read(root);
        if let Some((entry, _)) = lock.resolve(target) {
            return find(root, &entry.local).map(Some);
        }
        let target = target.trim().trim_end_matches('/');
        return Ok(scan(root)
            .into_iter()
            .find(|p| p.manifest.module.trim().trim_end_matches('/') == target));
    }
    match find(root, target) {
        Ok(p) => Ok(Some(p)),
        Err(e) if e.contains("库不存在") => Ok(None),
        Err(e) => Err(e),
    }
}

/// 只有精确版本才能转成远程安装参数；范围约束需要人工选择一个具体版本。
fn exact_remote_spec(dep: &DependencySpec, installed: Option<&Package>) -> Option<String> {
    let version = dep.req.exact_version()?;
    if crate::lock::looks_like_module(&dep.target) {
        return Some(format!("{}@{}", dep.target, version));
    }
    let pkg = installed?;
    let module = pkg.manifest.module.trim().trim_end_matches('/');
    if !module.is_empty() {
        return Some(format!("{}@{}", module, version));
    }
    let source = pkg.manifest.source.trim().trim_end_matches('/');
    let path = pkg.manifest.path.trim().trim_matches('/');
    if !source.is_empty() && !path.is_empty() {
        return Some(format!("{}/{}@{}", source, path, version));
    }
    None
}

fn install_impl(
    spec: &str,
    opts: &InstallOptions,
    txn: &mut InstallTxn,
    audit: &mut PackageAudit,
) -> Result<InstallResult, String> {
    if opts.root.as_os_str().is_empty() {
        return Err("缺少库根目录（--root）".to_string());
    }
    fs::create_dir_all(&opts.root)
        .map_err(|e| format!("创建库根失败（{}）：{e}", opts.root.display()))?;
    let staging = make_staging(&opts.root)?;
    let out = install_inner(spec, opts, &staging, txn, audit);
    let _ = fs::remove_dir_all(&staging);
    out
}

fn install_inner(
    spec: &str,
    opts: &InstallOptions,
    staging: &Path,
    txn: &mut InstallTxn,
    audit: &mut PackageAudit,
) -> Result<InstallResult, String> {
    let prepared = prepare_source(spec, staging)?;
    audit.version = prepared.version.trim().to_string();
    audit.source = prepared.source.clone();
    let src = prepared.src.clone();
    let fallback_name = prepared.fallback_name.clone();
    let manifest = read_manifest(&src).unwrap_or_else(|| Manifest {
        name: fallback_name.clone(),
        entry: "main.n".to_string(),
        ..Manifest::default()
    });

    let module = {
        let m = if manifest.module.trim().is_empty() {
            prepared.module.trim()
        } else {
            manifest.module.trim()
        };
        m.trim_end_matches('/').to_string()
    };
    let module_short = module
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let short = opts
        .name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let base = if module_short.is_empty() {
                fallback_name.as_str()
            } else {
                module_short
            };
            let generic = matches!(base, "" | "lib" | "src" | "main" | "master" | "repo");
            if generic && !manifest.name.trim().is_empty() && is_safe_segment(manifest.name.trim())
            {
                manifest.name.trim().to_string()
            } else if !base.trim().is_empty() {
                base.to_string()
            } else {
                manifest.name.clone()
            }
        });
    if !is_safe_segment(&short) {
        return Err(format!("非法的库名：{short}"));
    }
    let author = opts
        .author
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| non_empty(&manifest.author))
        .or_else(|| non_empty(&prepared.fallback_author))
        .unwrap_or_else(|| "local".to_string());
    if !is_safe_segment(&author) {
        return Err(format!("非法的作者名：{author}"));
    }
    audit.package = format!("{author}/{short}");
    let dest = opts.root.join(&author).join(&short);
    let replaced = dest.exists();
    audit.action = if replaced { "upgrade" } else { "install" };

    let entry = if manifest.entry.trim().is_empty() {
        "main.n"
    } else {
        manifest.entry.trim()
    };
    if entry.contains("..") || Path::new(entry).is_absolute() {
        return Err(format!("非法的入口路径：{entry}"));
    }
    if !src.join(entry).is_file() {
        return Err(format!(
            "库缺少入口词库 {}（来源：{}）",
            entry, prepared.source
        ));
    }

    let explicit_key = match opts.trust_key.as_ref() {
        Some(path) => Some(signature::read_trusted_key(path)?),
        None => None,
    };
    let signed_package = if signature::has_signature(&src) {
        let trust = TrustStore::load(&opts.root)?;
        let expected = manifest.version.trim();
        Some(signature::verify_package(
            &src,
            Some(expected),
            &trust,
            explicit_key.as_ref(),
        )?)
    } else if opts.allow_unsigned {
        None
    } else {
        return Err(format!(
            "包未签名（缺少 {}）：{}；如确认来源可信，请显式允许未签名安装（allow_unsigned / --allow-unsigned）",
            signature::SIGNATURE_FILE,
            prepared.source
        ));
    };

    match &signed_package {
        Some(sig) => {
            audit.signed = Some(true);
            audit.signer = sig.publisher.clone();
            audit.key_id = sig.key_id.clone();
        }
        None => audit.signed = Some(false),
    }

    if replaced {
        if !opts.force {
            return Err(format!(
                "目标已存在：{}（使用 --force 覆盖）",
                dest.display()
            ));
        }
        txn.stash(&dest)?;
    } else {
        txn.record_new(&dest);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建作者目录失败（{}）：{e}", parent.display()))?;
    }
    move_dir(&src, &dest)?;

    let name = format!("{}/{}", author, short);
    let hash = dir_hash(&dest);
    audit.content_hash = hash.clone();
    let source = non_empty(&manifest.source).unwrap_or_else(|| prepared.source.clone());
    audit.source = source.clone();
    let subdir = non_empty(&manifest.path).unwrap_or_else(|| prepared.subdir.clone());
    let version = non_empty(&manifest.version).unwrap_or_else(|| prepared.version.clone());
    audit.version = version.clone();
    let key = if module.is_empty() {
        name.clone()
    } else {
        module.clone()
    };
    let mut lock = LockFile::read(&opts.root);
    lock.upsert(LockEntry {
        module: module.clone(),
        local: name.clone(),
        version: version.clone(),
        source,
        path: subdir,
        commit: String::new(),
        hash,
        signer: signed_package
            .as_ref()
            .map(|s| s.publisher.clone())
            .unwrap_or_default(),
        key_id: signed_package
            .as_ref()
            .map(|s| s.key_id.clone())
            .unwrap_or_default(),
    });
    lock.add_alias(&short, &key);
    lock.add_alias(&name, &key);
    lock.write(&opts.root)?;

    Ok(InstallResult {
        name,
        author,
        short,
        module,
        dir: dest,
        version,
        replaced,
        signed: signed_package.is_some(),
        publisher: signed_package
            .as_ref()
            .map(|s| s.publisher.clone())
            .unwrap_or_default(),
        key_id: signed_package
            .as_ref()
            .map(|s| s.key_id.clone())
            .unwrap_or_default(),
        dependencies: manifest.dependencies.clone(),
    })
}

/// 为已安装且声明了 `模块` 的库补 lock 条目（运行时模块路径解析依赖它）。
/// 已有条目、未声明模块的库不动；返回新增条数。
pub fn ensure_lock(root: &Path) -> Result<usize, String> {
    let packages = crate::package::scan(root);
    let mut short_counts: HashMap<&str, usize> = HashMap::new();
    for p in &packages {
        *short_counts.entry(p.short.as_str()).or_insert(0) += 1;
    }
    let mut lock = LockFile::read(root);
    let mut added = 0usize;
    let mut dirty = false;
    for p in &packages {
        let module = p.manifest.module.trim().trim_end_matches('/');
        if module.is_empty() {
            continue;
        }
        if lock.resolve(module).is_none() {
            let hash = if p.single_file {
                file_hash(&p.entry)
            } else {
                dir_hash(&p.dir)
            };
            lock.upsert(LockEntry {
                module: module.to_string(),
                local: p.name.clone(),
                version: p.manifest.version.clone(),
                source: p.manifest.source.clone(),
                path: p.manifest.path.clone(),
                commit: String::new(),
                hash,
                signer: String::new(),
                key_id: String::new(),
            });
            added += 1;
            dirty = true;
        }
        // 短名只在全局唯一时建立别名；同名作者库多了就撤掉，避免静默串库。
        if short_counts.get(p.short.as_str()).copied().unwrap_or(0) == 1 {
            if lock.add_alias(&p.short, module) {
                dirty = true;
            }
        } else if lock.aliases.remove(&p.short).is_some() {
            dirty = true;
        }
        if lock.add_alias(&p.name, module) {
            dirty = true;
        }
    }
    if dirty {
        lock.write(root)?;
    }
    Ok(added)
}

/// 重新计算已装库的 lock 哈希（`np lock --force`）：库内容改动后用于刷新锁，别名与签名信息保留。
pub fn refresh_lock(root: &Path) -> Result<usize, String> {
    let packages = crate::package::scan(root);
    let mut lock = LockFile::read(root);
    let mut refreshed = 0usize;
    for p in &packages {
        let module = p.manifest.module.trim().trim_end_matches('/');
        if module.is_empty() {
            continue;
        }
        let hash = if p.single_file {
            file_hash(&p.entry)
        } else {
            dir_hash(&p.dir)
        };
        let Some(entry) = lock.entries.get_mut(module) else {
            continue;
        };
        if entry.local != p.name || entry.hash == hash {
            continue;
        }
        entry.hash = hash;
        refreshed += 1;
    }
    if refreshed > 0 {
        lock.write(root)?;
    }
    Ok(refreshed)
}

/// 应用级隔离：按 `from` 的 `nebula.lock` 把库复制到 `<app>/vendor`，并写 vendor 锁。
pub fn vendor(from: &Path, app: &Path) -> Result<Vec<String>, String> {
    let lock = LockFile::read(from);
    if lock.entries.is_empty() {
        return Err(format!(
            "源库根没有 nebula.lock，无法 vendor：{}",
            from.display()
        ));
    }
    let vendor_root = app.join("vendor");
    fs::create_dir_all(&vendor_root)
        .map_err(|e| format!("创建 vendor 目录失败（{}）：{e}", vendor_root.display()))?;
    let mut copied = Vec::new();
    for entry in lock.entries.values() {
        let src = join_local(from, &entry.local);
        let dst = join_local(&vendor_root, &entry.local);
        if src.is_dir() {
            verify_hash(&entry.hash, &src)?;
            if dst.exists() {
                remove_path(&dst)?;
            }
            copy_tree(&src, &dst)?;
            verify_hash(&entry.hash, &dst)?;
        } else {
            // 单文件库：锁里的 local 是库名（不含 .n），源文件是 <库根>/<库名>.n。
            let file_src = if src.is_file() {
                src.clone()
            } else {
                let candidate = from.join(format!("{}.n", entry.local.trim_end_matches('/')));
                if candidate.is_file() {
                    candidate
                } else {
                    return Err(format!(
                        "vendor 缺失库：{}（锁条目 {}）",
                        src.display(),
                        entry.local
                    ));
                }
            };
            let file_dst = if dst.extension().is_some() {
                dst.clone()
            } else {
                dst.with_extension("n")
            };
            verify_hash(&entry.hash, &file_src)?;
            if file_dst.exists() {
                remove_path(&file_dst)?;
            }
            if let Some(parent) = file_dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建 vendor 目录失败（{}）：{e}", parent.display()))?;
            }
            fs::copy(&file_src, &file_dst).map_err(|e| {
                format!(
                    "复制单文件库失败（{} → {}）：{e}",
                    file_src.display(),
                    file_dst.display()
                )
            })?;
            verify_hash(&entry.hash, &file_dst)?;
        }
        copied.push(entry.local.clone());
    }
    lock.write(&vendor_root)?;
    Ok(copied)
}

fn join_local(root: &Path, local: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for seg in local.split(['/', '\\']).filter(|s| !s.is_empty()) {
        p.push(seg);
    }
    p
}

/// 删除一个库；`name` 支持 `作者/库名`、旧式裸名或唯一短名。
///
/// 成功与失败都会尝试写一条 `pkg.remove` 审计事件；审计失败不影响删除。
pub fn remove(root: &Path, name: &str, force: bool) -> Result<RemoveResult, String> {
    let mut audit = PackageAudit::new("remove");
    let out = remove_impl(root, name, force, &mut audit);
    match &out {
        Ok(_) => audit.record("success"),
        Err(err) => {
            audit.error = err.clone();
            audit.record("failure");
        }
    }
    out
}

fn remove_impl(
    root: &Path,
    name: &str,
    force: bool,
    audit: &mut PackageAudit,
) -> Result<RemoveResult, String> {
    let p: Package = find(root, name)?;
    let dependents = crate::dependency::dependents(root, &p);
    if !force && !dependents.is_empty() {
        return Err(format!(
            "库「{}」被以下库依赖：{}；请先删除依赖方，或使用 --force",
            p.name,
            dependents.join("、")
        ));
    }
    audit.package = p.name.clone();
    audit.version = p.manifest.version.trim().to_string();
    audit.content_hash = if p.single_file {
        file_hash(&p.entry)
    } else {
        dir_hash(&p.dir)
    };
    audit.source = non_empty(&p.manifest.source).unwrap_or_else(|| p.dir.display().to_string());
    {
        let lock = LockFile::read(root);
        if let Some((entry, _)) = lock.resolve(&p.name) {
            audit.signer = entry.signer.clone();
            audit.key_id = entry.key_id.clone();
            audit.signed = Some(!entry.signer.is_empty());
        }
    }
    let target = if p.single_file { &p.entry } else { &p.dir };
    let root_abs = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let target_abs = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if !target_abs.starts_with(&root_abs) || target_abs == root_abs {
        return Err(format!("拒绝删除库根之外的路径：{}", target.display()));
    }
    remove_path(target)?;
    // 作者命名空间目录空了就一并清掉（旧式顶层库的父目录是库根，不动）。
    if let Some(parent) = p.dir.parent() {
        if parent != root && parent.starts_with(root) {
            let empty = fs::read_dir(parent)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(false);
            if empty {
                let _ = fs::remove_dir(parent);
            }
        }
    }
    let mut lock = LockFile::read(root);
    lock.remove_local(&p.name);
    lock.write(root)?;
    Ok(RemoveResult {
        name: p.name,
        dir: p.dir,
    })
}

/// 兼容旧面板：解析 `np [-g] <url>`，返回 (来源, 是否全局)。
pub fn parse_np_command(input: &str) -> Result<(String, Option<bool>), String> {
    let mut parts = input.split_whitespace();
    let first = parts.next().ok_or_else(|| "缺少 np 命令".to_string())?;
    let mut tokens: Vec<&str> = Vec::new();
    if first == "np" {
        tokens.extend(parts);
    } else {
        tokens.push(first);
        tokens.extend(parts);
    }
    let mut scope: Option<bool> = None;
    let mut spec: Vec<&str> = Vec::new();
    for tok in tokens {
        match tok {
            "-g" | "--global" => scope = Some(true),
            "-l" | "--local" => scope = Some(false),
            "install" | "add" | "i" => {}
            other => spec.push(other),
        }
    }
    if spec.is_empty() {
        return Err("缺少库来源".to_string());
    }
    Ok((spec.join(" "), scope))
}

fn make_staging(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join(format!(
        ".np-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败（{}）：{e}", dir.display()))?;
    Ok(dir)
}

fn prepare_source(spec: &str, staging: &Path) -> Result<Prepared, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("缺少库来源".to_string());
    }
    let local = Path::new(spec);
    if let Ok(md) = fs::symlink_metadata(local) {
        if md.is_dir() {
            let src = staging.join("src");
            copy_tree(local, &src)?;
            return Ok(Prepared {
                src,
                fallback_name: local
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "lib".to_string()),
                fallback_author: String::new(),
                source: local.to_string_lossy().into_owned(),
                module: String::new(),
                subdir: String::new(),
                version: String::new(),
            });
        }
        if md.is_file() {
            let ext = local
                .extension()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let stem = local
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "lib".to_string());
            let out = staging.join("src");
            if ext == "zip" {
                let raw = staging.join("unzip");
                unzip_file(local, &raw)?;
                let src = collapse_single_dir(&raw);
                copy_tree(&src, &out)?;
            } else if ext == "n" {
                fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                fs::copy(local, out.join("main.n")).map_err(|e| e.to_string())?;
            } else {
                return Err(format!("不支持的本地文件类型：{}", local.display()));
            }
            return Ok(Prepared {
                src: out,
                fallback_name: stem,
                fallback_author: String::new(),
                source: local.to_string_lossy().into_owned(),
                module: String::new(),
                subdir: String::new(),
                version: String::new(),
            });
        }
    }

    if spec.starts_with("http://") || spec.starts_with("https://") {
        if spec.split('?').next().unwrap_or(spec).ends_with(".zip") {
            let raw = staging.join("unzip");
            let bytes = download(spec)?;
            unzip_bytes(&bytes, &raw)?;
            let src = collapse_single_dir(&raw);
            let out = staging.join("src");
            copy_tree(&src, &out)?;
            return Ok(Prepared {
                src: out,
                fallback_name: url_stem(spec),
                fallback_author: String::new(),
                source: spec.to_string(),
                module: String::new(),
                subdir: String::new(),
                version: String::new(),
            });
        }
        if let Some(repo) = parse_github_spec(spec) {
            return download_repo(&repo, staging, spec, "", "", "", &repo.repo);
        }
        return Err(format!(
            "不支持的 URL：{spec}（仅支持 zip 直链或 GitHub 仓库）"
        ));
    }

    if let Some(module) = parse_module_spec(spec) {
        let repo = RepoSpec {
            owner: module.owner,
            repo: module.repo,
            branch: non_empty(&module.version),
        };
        let source = format!("github.com/{}/{}", repo.owner, repo.repo);
        let fallback = module
            .subdir
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&repo.repo)
            .to_string();
        return download_repo(
            &repo,
            staging,
            &source,
            &module.module,
            &module.subdir,
            &module.version,
            &fallback,
        );
    }

    if let Some(repo) = parse_github_spec(spec) {
        let source = format!("github.com/{}/{}", repo.owner, repo.repo);
        return download_repo(&repo, staging, &source, "", "", "", &repo.repo);
    }
    Err(format!(
        "无法识别的库来源：{spec}（支持 GitHub 模块路径 / 仓库、zip 直链、本地目录 / zip）"
    ))
}

#[derive(Debug, Clone)]
struct ModuleSpec {
    owner: String,
    repo: String,
    subdir: String,
    module: String,
    version: String,
}

/// `github.com/owner/repo[/子目录][@版本或分支]`。
fn parse_module_spec(spec: &str) -> Option<ModuleSpec> {
    let s = spec.trim().trim_end_matches('/');
    if !s.starts_with("github.com/") || s.contains("://") {
        return None;
    }
    let (body, version) = match s.rsplit_once('@') {
        Some((b, v)) if !v.trim().is_empty() => (b, v.trim().to_string()),
        Some((b, _)) => (b, String::new()),
        None => (s, String::new()),
    };
    let segs: Vec<&str> = body.split('/').filter(|x| !x.is_empty()).collect();
    if segs.len() < 3 || segs[0] != "github.com" {
        return None;
    }
    let owner = segs[1].to_string();
    let repo = segs[2].to_string();
    let subdir = segs[3..].join("/");
    let module = if subdir.is_empty() {
        format!("github.com/{}/{}", owner, repo)
    } else {
        format!("github.com/{}/{}/{}", owner, repo, subdir)
    };
    let repo = match valid_repo(owner, repo, None) {
        Some(r) => r,
        None => return None,
    };
    Some(ModuleSpec {
        owner: repo.owner,
        repo: repo.repo,
        subdir,
        module,
        version,
    })
}

fn non_empty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

#[derive(Debug, Clone)]
struct RepoSpec {
    owner: String,
    repo: String,
    branch: Option<String>,
}

fn parse_github_spec(spec: &str) -> Option<RepoSpec> {
    let s = spec.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("http://github.com/"))
    {
        let rest = rest.strip_suffix(".git").unwrap_or(rest);
        let segs: Vec<&str> = rest.split('/').filter(|x| !x.is_empty()).collect();
        if segs.len() < 2 {
            return None;
        }
        let owner = segs[0].to_string();
        let repo = segs[1].to_string();
        let branch = if segs.len() >= 4 && (segs[2] == "tree" || segs[2] == "blob") {
            Some(segs[3..].join("/"))
        } else {
            None
        };
        return valid_repo(owner, repo, branch);
    }
    if s.contains("://") || s.starts_with("git@") {
        return None;
    }
    let (body, branch) = match s.split_once('#') {
        Some((b, br)) if !br.trim().is_empty() => (b, Some(br.trim().to_string())),
        Some((b, _)) => (b, None),
        None => (s, None),
    };
    let (body, at_branch) = match body.rsplit_once('@') {
        Some((b, v)) if !v.trim().is_empty() => (b, Some(v.trim().to_string())),
        Some((b, _)) => (b, None),
        None => (body, None),
    };
    let branch = branch.or(at_branch);
    let segs: Vec<&str> = body.trim_matches('/').split('/').collect();
    if segs.len() != 2 {
        return None;
    }
    valid_repo(segs[0].to_string(), segs[1].to_string(), branch)
}

fn valid_repo(owner: String, repo: String, branch: Option<String>) -> Option<RepoSpec> {
    let ok = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
    };
    if !ok(&owner) || !ok(&repo) {
        return None;
    }
    Some(RepoSpec {
        owner,
        repo,
        branch,
    })
}

fn download_repo(
    repo: &RepoSpec,
    staging: &Path,
    source: &str,
    module: &str,
    subdir: &str,
    version: &str,
    fallback_name: &str,
) -> Result<Prepared, String> {
    let raw = staging.join("repo");
    let mut urls: Vec<String> = Vec::new();
    let branches: Vec<String> = match &repo.branch {
        Some(b) => vec![b.clone()],
        None => vec!["main".to_string(), "master".to_string()],
    };
    for b in &branches {
        urls.push(format!(
            "https://codeload.github.com/{}/{}/zip/refs/heads/{}",
            repo.owner, repo.repo, b
        ));
        urls.push(format!(
            "https://github.com/{}/{}/archive/refs/heads/{}.zip",
            repo.owner, repo.repo, b
        ));
    }
    if let Some(b) = &repo.branch {
        urls.push(format!(
            "https://codeload.github.com/{}/{}/zip/refs/tags/{}",
            repo.owner, repo.repo, b
        ));
        urls.push(format!(
            "https://github.com/{}/{}/archive/refs/tags/{}.zip",
            repo.owner, repo.repo, b
        ));
        urls.push(format!(
            "https://codeload.github.com/{}/{}/zip/{}",
            repo.owner, repo.repo, b
        ));
    }
    urls.dedup();

    let mut errors: Vec<String> = Vec::new();
    for url in urls {
        let _ = fs::remove_dir_all(&raw);
        match download(&url) {
            Ok(bytes) => match unzip_bytes(&bytes, &raw) {
                Ok(_) => {
                    let repo_root = collapse_single_dir(&raw);
                    let (src, actual_subdir) = if subdir.trim().is_empty() {
                        (repo_root, String::new())
                    } else {
                        let wanted = repo_root.join(subdir.trim());
                        if wanted.is_dir() {
                            (wanted, subdir.trim().to_string())
                        } else {
                            match find_module_dir(&repo_root, module) {
                                Some(p) => {
                                    let rel = p
                                        .strip_prefix(&repo_root)
                                        .map(|x| x.to_string_lossy().replace('\\', "/"))
                                        .unwrap_or_default();
                                    (p, rel)
                                }
                                None => {
                                    errors.push(format!("{url}（仓库内找不到模块：{}）", module));
                                    continue;
                                }
                            }
                        }
                    };
                    return Ok(Prepared {
                        src,
                        fallback_name: fallback_name.to_string(),
                        fallback_author: repo.owner.clone(),
                        source: source.to_string(),
                        module: module.to_string(),
                        subdir: actual_subdir,
                        version: version.to_string(),
                    });
                }
                Err(e) => errors.push(format!("{url}（解压失败：{e}）")),
            },
            Err(e) => errors.push(format!("{url}（{e}）")),
        }
    }
    Err(format!("下载仓库失败：{}", errors.join("；")))
}

/// 在仓库内按 `nebula.ini` 的 `模块` 找库目录（模块路径不要求等于仓库子目录名）。
fn find_module_dir(root: &Path, module: &str) -> Option<PathBuf> {
    let module = module.trim().trim_end_matches('/');
    if module.is_empty() {
        return None;
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 || seen > 2000 {
            continue;
        }
        seen += 1;
        if let Some(m) = read_manifest(&dir) {
            if m.module.trim().trim_end_matches('/') == module {
                return Some(dir);
            }
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" {
                continue;
            }
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push((p, depth + 1));
            }
        }
    }
    None
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let resp = ureq::get(url)
        .timeout(std::time::Duration::from_secs(120))
        .set(
            "User-Agent",
            concat!("nebula-pkg/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|e| format!("请求失败：{e}"))?;
    let mut reader = resp.into_reader().take(MAX_DOWNLOAD + 1);
    let mut buf = Vec::new();
    reader
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取响应失败：{e}"))?;
    if buf.len() as u64 > MAX_DOWNLOAD {
        return Err(format!(
            "下载内容超过上限（{} MB）",
            MAX_DOWNLOAD / 1024 / 1024
        ));
    }
    Ok(buf)
}

fn unzip_file(path: &Path, dest: &Path) -> Result<usize, String> {
    let f = fs::File::open(path).map_err(|e| format!("打开 {} 失败：{e}", path.display()))?;
    let mut zf = zip::ZipArchive::new(f).map_err(|e| format!("读取 zip 失败：{e}"))?;
    extract_zip(&mut zf, dest)
}

fn unzip_bytes(bytes: &[u8], dest: &Path) -> Result<usize, String> {
    let mut zf =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("读取 zip 失败：{e}"))?;
    extract_zip(&mut zf, dest)
}

fn extract_zip<R: Read + Seek>(zf: &mut zip::ZipArchive<R>, dest: &Path) -> Result<usize, String> {
    if zf.len() > MAX_ENTRIES {
        return Err(format!("压缩包条目过多（{}）", zf.len()));
    }
    fs::create_dir_all(dest).map_err(|e| format!("创建解压目录失败：{e}"))?;
    let mut n = 0usize;
    let mut total = 0u64;
    for i in 0..zf.len() {
        let mut entry = zf.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!("压缩包包含非法路径：{}", entry.name()));
        };
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(format!("压缩包包含符号链接条目：{}", entry.name()));
        }
        let target = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = target.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut out = fs::File::create(&target).map_err(|e| e.to_string())?;
        let copied = std::io::copy(&mut (&mut entry).take(MAX_ENTRY_BYTES + 1), &mut out)
            .map_err(|e| e.to_string())?;
        drop(out);
        if copied > MAX_ENTRY_BYTES {
            let _ = fs::remove_file(&target);
            return Err(format!("条目解压后体积超出限制：{}", entry.name()));
        }
        total = total.saturating_add(copied);
        if total > MAX_TOTAL_BYTES {
            let _ = fs::remove_file(&target);
            return Err("压缩包解压后体积超出限制".to_string());
        }
        n += 1;
    }
    Ok(n)
}

fn collapse_single_dir(src: &Path) -> PathBuf {
    let Ok(mut rd) = fs::read_dir(src) else {
        return src.to_path_buf();
    };
    let first = rd.next();
    if rd.next().is_some() {
        return src.to_path_buf();
    }
    let Some(Ok(entry)) = first else {
        return src.to_path_buf();
    };
    let p = entry.path();
    if p.is_dir() && !src.join("main.n").is_file() {
        p
    } else {
        src.to_path_buf()
    }
}

fn url_stem(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url).trim_end_matches('/');
    let name = path.rsplit('/').next().unwrap_or("lib");
    name.strip_suffix(".zip").unwrap_or(name).to_string()
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目录失败（{}）：{e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("读取目录失败（{}）：{e}", src.display()))?;
    for e in rd {
        let e = e.map_err(|e| e.to_string())?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" || name == ".github" {
            continue;
        }
        let from = e.path();
        let to = dst.join(&name);
        let md = fs::symlink_metadata(&from).map_err(|e| e.to_string())?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .map_err(|e| format!("复制失败（{} -> {}）：{e}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

fn move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_tree(src, dst)?;
    fs::remove_dir_all(src).map_err(|e| format!("清理临时目录失败：{e}"))
}

/// 移动任意路径（文件或目录）；跨设备时退化为复制后删除。
fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let md = fs::symlink_metadata(src).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
    if md.is_dir() {
        copy_tree(src, dst)?;
        fs::remove_dir_all(src).map_err(|e| format!("清理目录失败（{}）：{e}", src.display()))
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
        }
        fs::copy(src, dst)
            .map_err(|e| format!("移动文件失败（{} → {}）：{e}", src.display(), dst.display()))?;
        fs::remove_file(src).map_err(|e| format!("清理文件失败（{}）：{e}", src.display()))
    }
}

/// 回滚时删除可能不存在的路径。
fn remove_path_if_exists(p: &Path) -> Result<(), String> {
    if fs::symlink_metadata(p).is_err() {
        return Ok(());
    }
    remove_path(p)
}

fn remove_path(p: &Path) -> Result<(), String> {
    let md = fs::symlink_metadata(p).map_err(|e| format!("读取 {} 失败：{e}", p.display()))?;
    if md.is_dir() {
        fs::remove_dir_all(p).map_err(|e| format!("删除目录失败（{}）：{e}", p.display()))
    } else {
        fs::remove_file(p).map_err(|e| format!("删除文件失败（{}）：{e}", p.display()))
    }
}

/// 目录库内容哈希：相对路径 + 长度 + 字节，排序后计算。
/// 前缀 sha256: 用于区分旧版「只哈希路径与 nebula.ini」的弱哈希；
/// 运行时只校验带前缀的强哈希，旧 lock 仍可读取但会提示重新生成。
fn dir_hash(dir: &Path) -> String {
    let mut files: Vec<String> = Vec::new();
    collect_rel_files(dir, dir, &mut files);
    files.sort();
    let mut h = Sha256::new();
    for rel in files {
        h.update(rel.as_bytes());
        h.update([0u8]);
        let bytes = fs::read(dir.join(&rel)).unwrap_or_default();
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    format!("sha256:{}", hex(&h.finalize()))
}

fn file_hash(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    let mut h = Sha256::new();
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(&bytes);
    format!("sha256:{}", hex(&h.finalize()))
}

/// 校验锁条目里的强哈希；旧哈希（没有 sha256: 前缀）只跳过，不误判。
fn verify_hash(expected: &str, path: &Path) -> Result<(), String> {
    if !expected.starts_with("sha256:") {
        return Ok(());
    }
    let actual = if path.is_dir() {
        dir_hash(path)
    } else if path.is_file() {
        file_hash(path)
    } else {
        return Err(format!("校验失败：路径不存在 {}", path.display()));
    };
    if actual != expected {
        return Err(format!(
            "内容校验失败：{}（lock={}，实际={}）",
            path.display(),
            expected,
            actual
        ));
    }
    Ok(())
}

fn collect_rel_files(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let p = e.path();
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            collect_rel_files(&p, root, out);
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_install_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_lib(base: &Path, author: &str, name: &str) -> PathBuf {
        let dir = base.join(name);
        fs::create_dir_all(dir.join("资源")).unwrap();
        fs::write(
            dir.join("nebula.ini"),
            format!(
                "名称 = {name}\n作者 = {author}\n版本 = 1.0.0\n模块 = github.com/{author}/{name}\n来源 = github.com/{author}/{name}\n描述 = 测试库\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
        fs::write(dir.join("资源").join("a.txt"), "seed").unwrap();
        dir
    }

    /// 本地目录安装：按清单作者落到 `pkg/<作者>/<库名>/`，写锁文件，可覆盖与删除。
    #[test]
    fn install_local_dir_and_remove() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("local");
        let src = make_lib(&base.join("src"), "alice", "Greet");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let r = install(src.to_str().unwrap(), &opts).expect("install");
        assert_eq!(r.name, "alice/Greet");
        assert_eq!(r.module, "github.com/alice/Greet");
        assert!(root.join("alice/Greet/main.n").is_file());
        assert!(root.join("alice/Greet/资源/a.txt").is_file());
        let lock = LockFile::read(&root);
        let (entry, _) = lock.resolve("github.com/alice/Greet").expect("module lock");
        assert_eq!(entry.local, "alice/Greet");
        assert_eq!(entry.version, "1.0.0");
        assert!(lock.resolve("Greet").is_some(), "短名别名应写入");
        assert!(lock.resolve("alice/Greet").is_some(), "本地全名别名应写入");

        assert!(install(src.to_str().unwrap(), &opts).is_err(), "默认不覆盖");
        if crate::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证强制覆盖与删除");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        let r = install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                force: true,
                allow_unsigned: true,
                ..InstallOptions::default()
            },
        )
        .expect("force install");
        assert!(r.replaced);

        let removed = remove(&root, "alice/Greet", false).expect("remove");
        assert_eq!(removed.name, "alice/Greet");
        assert!(!root.join("alice/Greet").exists());
        let lock = LockFile::read(&root);
        assert!(lock.resolve("alice/Greet").is_none());
        assert!(lock.resolve("github.com/alice/Greet").is_none());
        let _ = fs::remove_dir_all(&base);
    }

    /// vendor：按锁把库复制到应用 vendor，并写 vendor 锁。
    #[test]
    fn vendor_copies_locked_libraries() {
        let base = temp_dir("vendor");
        let src = make_lib(&base.join("src"), "alice", "VendorLib");
        let root = base.join("pkg");
        install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                allow_unsigned: true,
                ..InstallOptions::default()
            },
        )
        .expect("install");
        let app = base.join("app");
        let copied = vendor(&root, &app).expect("vendor");
        assert_eq!(copied, vec!["alice/VendorLib".to_string()]);
        assert!(app.join("vendor/alice/VendorLib/main.n").is_file());
        let lock = LockFile::read(&app.join("vendor"));
        assert!(lock.resolve("github.com/alice/VendorLib").is_some());
        assert!(lock.resolve("VendorLib").is_some());
        let _ = fs::remove_dir_all(&base);
    }

    /// vendor：单文件库按锁复制为 <库名>.n，并保留可解析的 vendor 锁。
    #[test]
    fn vendor_copies_single_file_library() {
        let base = temp_dir("vendor_file");
        let root = base.join("pkg");
        fs::create_dir_all(root.join("alice")).unwrap();
        fs::write(root.join("alice/Single.n"), "\n[公开函数]问候\n你好\n").unwrap();
        let mut lock = LockFile::default();
        lock.upsert(LockEntry {
            module: "github.com/alice/Single".to_string(),
            local: "alice/Single".to_string(),
            version: "1.0.0".to_string(),
            source: "github.com/alice/Single".to_string(),
            hash: String::new(),
            ..LockEntry::default()
        });
        lock.add_alias("Single", "github.com/alice/Single");
        lock.write(&root).unwrap();

        let app = base.join("app");
        let copied = vendor(&root, &app).expect("vendor");
        assert_eq!(copied, vec!["alice/Single".to_string()]);
        assert!(app.join("vendor/alice/Single.n").is_file());
        let vlock = LockFile::read(&app.join("vendor"));
        assert!(vlock.resolve("Single").is_some());
        assert!(vlock.resolve("github.com/alice/Single").is_some());
        let _ = fs::remove_dir_all(&base);
    }

    /// 启动器补锁：已有的模块条目保留，短名重名时撤掉别名，全名仍可解析。
    #[test]
    fn ensure_lock_removes_ambiguous_short_alias() {
        let base = temp_dir("ensure_lock");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        for author in ["alice", "bob"] {
            let src = make_lib(&base.join(author), author, "Greet");
            install(src.to_str().unwrap(), &opts).expect("install");
        }
        let mut lock = LockFile::read(&root);
        assert!(lock.resolve("Greet").is_some());
        assert!(ensure_lock(&root).expect("ensure lock") == 0);
        lock = LockFile::read(&root);
        assert!(
            lock.resolve("Greet").is_none(),
            "重名短名不应静默指向其中一个"
        );
        assert!(lock.resolve("alice/Greet").is_some());
        assert!(lock.resolve("bob/Greet").is_some());
        assert!(lock.resolve("github.com/alice/Greet").is_some());
        let _ = fs::remove_dir_all(&base);
    }

    /// 刷新锁：库内容改动后 `refresh_lock` 重算哈希但不改别名。
    #[test]
    fn refresh_lock_updates_hash_after_content_change() {
        let base = temp_dir("refresh_lock");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let src = make_lib(&base.join("src"), "alice", "Greet");
        install(src.to_str().unwrap(), &opts).expect("install");
        let before = LockFile::read(&root)
            .resolve("github.com/alice/Greet")
            .expect("lock entry")
            .0
            .hash
            .clone();
        assert!(before.starts_with("sha256:"), "{before}");

        fs::write(root.join("alice/Greet/main.n"), "\n[公开函数]问候\n再见\n").unwrap();
        assert!(refresh_lock(&root).expect("refresh lock") == 1);
        let lock = LockFile::read(&root);
        let after = lock
            .resolve("github.com/alice/Greet")
            .expect("lock entry")
            .0
            .hash
            .clone();
        assert_ne!(before, after);
        assert_eq!(after, dir_hash(&root.join("alice/Greet")));
        assert!(lock.resolve("Greet").is_some(), "别名应保留");
        let _ = fs::remove_dir_all(&base);
    }

    /// 未签名包默认拒绝，避免供应链投放。
    #[test]
    fn unsigned_install_is_rejected_by_default() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("unsigned");
        let src = make_lib(&base.join("src"), "alice", "Unsigned");
        let root = base.join("pkg");
        let err = install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                ..InstallOptions::default()
            },
        )
        .err()
        .expect("unsigned must fail");
        assert!(err.contains("包未签名"), "{err}");
        assert!(!root.join("alice/Unsigned").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 显式提供公钥时安装签名包，并把签名者写进锁文件。
    #[test]
    fn signed_install_with_explicit_trust_records_signer() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("signed");
        let src = make_lib(&base.join("src"), "alice", "Signed");
        let key = signature::PackageKey::generate("alice").expect("keygen");
        key.sign_package(&src).expect("sign");
        let public = base.join("alice.pub");
        key.save_public(&public, false).expect("public");
        let root = base.join("pkg");
        let result = install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                trust_key: Some(public),
                ..InstallOptions::default()
            },
        )
        .expect("signed install");
        assert!(result.signed);
        assert_eq!(result.publisher, "alice");
        assert_eq!(result.key_id, key.key_id);
        let lock = LockFile::read(&root);
        let (entry, _) = lock.resolve("alice/Signed").expect("lock");
        assert_eq!(entry.signer, "alice");
        assert_eq!(entry.key_id, key.key_id);
        let _ = fs::remove_dir_all(&base);
    }

    /// 签名包被篡改后安装必须失败。
    #[test]
    fn tampered_signed_install_is_rejected() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("signed_tamper");
        let src = make_lib(&base.join("src"), "alice", "Tampered");
        let key = signature::PackageKey::generate("alice").expect("keygen");
        key.sign_package(&src).expect("sign");
        let public = base.join("alice.pub");
        key.save_public(&public, false).expect("public");
        fs::write(src.join("main.n"), "篡改后的内容").unwrap();
        let root = base.join("pkg");
        let err = install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                trust_key: Some(public),
                ..InstallOptions::default()
            },
        )
        .err()
        .expect("tamper must fail");
        assert!(err.contains("内容校验失败"), "{err}");
        assert!(!root.join("alice/Tampered").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 未知签名密钥默认拒绝。
    #[test]
    fn signed_install_requires_trust() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("signed_untrusted");
        let src = make_lib(&base.join("src"), "alice", "Untrusted");
        let key = signature::PackageKey::generate("alice").expect("keygen");
        key.sign_package(&src).expect("sign");
        let root = base.join("pkg");
        let err = install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                ..InstallOptions::default()
            },
        )
        .err()
        .expect("untrusted must fail");
        assert!(err.contains("未知发布者密钥"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    /// 本地 zip 安装：顶层目录自动剥掉，作者取清单。
    #[test]
    fn install_local_zip() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("zip");
        let zip_path = base.join("lib.zip");
        let file = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            (
                "repo-main/nebula.ini".to_string(),
                "名称 = ZipLib\n作者 = bob\n版本 = 2.0.0\n"
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "repo-main/main.n".to_string(),
                "\n[公开函数]问候\nzip 你好\n".as_bytes().to_vec(),
            ),
        ] {
            zw.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut zw, &data).unwrap();
        }
        zw.finish().unwrap();
        let root = base.join("pkg");
        let r = install(
            zip_path.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                allow_unsigned: true,
                ..InstallOptions::default()
            },
        )
        .expect("install zip");
        assert_eq!(r.name, "bob/ZipLib");
        assert!(root.join("bob/ZipLib/main.n").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    /// GitHub 来源解析：owner/repo、#分支、URL /tree/分支。
    #[test]
    fn parses_github_specs() {
        let r = parse_github_spec("cjxpj/rust-nebula").expect("repo");
        assert_eq!(
            (r.owner.as_str(), r.repo.as_str()),
            ("cjxpj", "rust-nebula")
        );
        assert!(r.branch.is_none());
        let r = parse_github_spec("cjxpj/rust-nebula#dev").expect("branch");
        assert_eq!(r.branch.as_deref(), Some("dev"));
        let r = parse_github_spec("cjxpj/rust-nebula@v1.2.3").expect("version");
        assert_eq!(r.branch.as_deref(), Some("v1.2.3"));
        let r = parse_github_spec("https://github.com/cjxpj/rust-nebula/tree/feat/x")
            .expect("tree url");
        assert_eq!(r.branch.as_deref(), Some("feat/x"));
        assert!(parse_github_spec("not a repo").is_none());
    }

    /// GitHub 模块路径：owner/repo/子目录@版本。
    #[test]
    fn parses_module_spec() {
        let m = parse_module_spec("github.com/acme/demo/libs/面板@v1.2.3").expect("module");
        assert_eq!(m.owner, "acme");
        assert_eq!(m.repo, "demo");
        assert_eq!(m.subdir, "libs/面板");
        assert_eq!(m.module, "github.com/acme/demo/libs/面板");
        assert_eq!(m.version, "v1.2.3");
        let m = parse_module_spec("github.com/acme/demo").expect("repo module");
        assert_eq!(m.subdir, "");
        assert_eq!(m.module, "github.com/acme/demo");
        assert!(parse_module_spec("acme/demo").is_none());
    }

    /// 内容哈希覆盖文件内容与布局，而不只是路径。
    #[test]
    fn dir_hash_tracks_content_and_layout() {
        let base = temp_dir("hash");
        let lib = base.join("lib");
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("a.txt"), "one").unwrap();
        let h1 = dir_hash(&lib);
        assert!(h1.starts_with("sha256:"));
        fs::write(lib.join("a.txt"), "two").unwrap();
        let h2 = dir_hash(&lib);
        assert_ne!(h1, h2, "内容变化必须改变哈希");
        fs::write(lib.join("b.txt"), "one").unwrap();
        let h3 = dir_hash(&lib);
        assert_ne!(h2, h3, "新增文件必须改变哈希");
        let _ = fs::remove_dir_all(&base);
    }

    /// vendor 拒绝被篡改的目录库；安装时写入的强哈希应能匹配。
    #[test]
    fn vendor_rejects_tampered_directory_library() {
        let base = temp_dir("vendor_tamper");
        let src = make_lib(&base.join("src"), "alice", "TamperLib");
        let root = base.join("pkg");
        install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                allow_unsigned: true,
                ..InstallOptions::default()
            },
        )
        .expect("install");
        let lock = LockFile::read(&root);
        let (entry, _) = lock.resolve("alice/TamperLib").expect("lock");
        assert!(entry.hash.starts_with("sha256:"), "{}", entry.hash);
        fs::write(root.join("alice/TamperLib/main.n"), "被篡改").unwrap();
        let app = base.join("app");
        let err = vendor(&root, &app).expect_err("篡改必须被拒绝");
        assert!(err.contains("内容校验失败"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    /// vendor 拒绝被篡改的单文件库。
    #[test]
    fn vendor_rejects_tampered_single_file_library() {
        let base = temp_dir("vendor_file_tamper");
        let root = base.join("pkg");
        fs::create_dir_all(root.join("alice")).unwrap();
        let file = root.join("alice/Single.n");
        fs::write(&file, "\n[公开函数]问候\n你好\n").unwrap();
        let mut lock = LockFile::default();
        lock.upsert(LockEntry {
            module: "github.com/alice/Single".to_string(),
            local: "alice/Single".to_string(),
            version: "1.0.0".to_string(),
            source: "github.com/alice/Single".to_string(),
            hash: file_hash(&file),
            ..LockEntry::default()
        });
        lock.add_alias("Single", "github.com/alice/Single");
        lock.write(&root).unwrap();
        fs::write(&file, "被篡改").unwrap();
        let app = base.join("app");
        let err = vendor(&root, &app).expect_err("篡改必须被拒绝");
        assert!(err.contains("内容校验失败"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    /// 旧面板命令：np -g owner/repo。
    #[test]
    fn parses_np_command() {
        assert_eq!(
            parse_np_command("np -g cjxpj/rust-nebula").unwrap(),
            ("cjxpj/rust-nebula".to_string(), Some(true))
        );
        assert_eq!(
            parse_np_command("np cjxpj/rust-nebula").unwrap(),
            ("cjxpj/rust-nebula".to_string(), None)
        );
        assert!(parse_np_command("np").is_err());
    }

    fn make_lib_with_deps(
        base: &Path,
        author: &str,
        name: &str,
        version: &str,
        deps: &[&str],
    ) -> PathBuf {
        let dir = make_lib(base, author, name);
        let mut text = fs::read_to_string(dir.join("nebula.ini")).unwrap();
        text = text.replace("版本 = 1.0.0", &format!("版本 = {}", version));
        for dep in deps {
            text.push_str(&format!("依赖 = {}\n", dep));
        }
        fs::write(dir.join("nebula.ini"), text).unwrap();
        dir
    }

    /// 依赖闭包：A <- B <- C，安装 C 时逐层校验已安装依赖。
    #[test]
    fn installs_local_dependency_closure() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_closure");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let a = make_lib_with_deps(&base.join("a"), "alice", "工具", "1.0.0", &[]);
        install(a.to_str().unwrap(), &opts).expect("install A");
        let b = make_lib_with_deps(&base.join("b"), "bob", "库", "1.0.0", &["alice/工具@1.0.0"]);
        install(b.to_str().unwrap(), &opts).expect("install B");
        let c = make_lib_with_deps(
            &base.join("c"),
            "carol",
            "应用",
            "1.0.0",
            &["bob/库@^1.0.0"],
        );
        let result = install(c.to_str().unwrap(), &opts).expect("install C");
        assert_eq!(result.dependencies, vec!["bob/库@^1.0.0".to_string()]);
        assert!(root.join("alice/工具/main.n").is_file());
        assert!(root.join("bob/库/main.n").is_file());
        assert!(root.join("carol/应用/main.n").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    /// 本地依赖缺失时安装失败，并提示先安装依赖。
    #[test]
    fn missing_local_dependency_is_reported() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_missing");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let src = make_lib_with_deps(
            &base.join("src"),
            "carol",
            "应用",
            "1.0.0",
            &["bob/工具@1.0.0"],
        );
        let err = install(src.to_str().unwrap(), &opts).expect_err("missing dependency");
        assert!(err.contains("未安装"), "{err}");
        assert!(err.contains("bob/工具"), "{err}");
        if !crate::test_support::deletes_are_virtualized() {
            assert!(!root.join("carol/应用").exists(), "依赖失败时主库必须回滚");
            assert!(
                !root.join(crate::lock::LOCK_FILE).exists(),
                "没有原锁文件时回滚应把它删掉"
            );
            assert!(
                !temp_leftovers(&root),
                "回滚应清理安装临时目录：{:?}",
                list_entries(&root)
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    /// 覆盖安装后依赖失败：旧目录与锁条目都要还原。
    #[test]
    fn failed_dependency_restores_replaced_package_and_lock() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_rollback_upgrade");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let v1 = make_lib_with_deps(&base.join("v1"), "carol", "应用", "1.0.0", &[]);
        install(v1.to_str().unwrap(), &opts).expect("install v1");
        let lock = LockFile::read(&root);
        let (entry, _) = lock.resolve("carol/应用").expect("lock v1");
        assert_eq!(entry.version, "1.0.0");

        let v2 = make_lib_with_deps(
            &base.join("v2"),
            "carol",
            "应用",
            "2.0.0",
            &["bob/工具@1.0.0"],
        );
        let err = install(
            v2.to_str().unwrap(),
            &InstallOptions {
                force: true,
                ..opts.clone()
            },
        )
        .expect_err("missing dependency");
        assert!(err.contains("未安装"), "{err}");
        if crate::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证覆盖回滚");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        let ini = fs::read_to_string(root.join("carol/应用/nebula.ini")).unwrap();
        assert!(ini.contains("版本 = 1.0.0"), "旧版本目录应被还原：{ini}");
        let lock = LockFile::read(&root);
        let (entry, _) = lock.resolve("carol/应用").expect("lock v1 restored");
        assert_eq!(entry.version, "1.0.0");
        assert!(!temp_leftovers(&root), "{:?}", list_entries(&root));
        let _ = fs::remove_dir_all(&base);
    }

    /// 事务里先后落盘的两个库，任意一步失败后都要按顺序撤销。
    #[test]
    fn rollback_removes_all_packages_installed_in_transaction() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_rollback_multi");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let a = make_lib(&base.join("a"), "alice", "工具");
        let bad = make_lib_with_deps(
            &base.join("bad"),
            "carol",
            "应用",
            "1.0.0",
            &["bob/工具@1.0.0"],
        );
        let mut txn = InstallTxn::new(&root).expect("txn");
        let mut seen = HashSet::new();
        install_with_deps(a.to_str().unwrap(), &opts, &mut seen, 0, &mut txn).expect("install A");
        assert!(root.join("alice/工具").is_dir());
        let err = install_with_deps(bad.to_str().unwrap(), &opts, &mut seen, 0, &mut txn)
            .expect_err("missing dependency");
        assert!(err.contains("未安装"), "{err}");
        if crate::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证事务回滚");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        txn.rollback();
        assert!(!root.join("alice/工具").exists(), "先前安装的依赖应撤销");
        assert!(!root.join("carol/应用").exists(), "失败的主库应撤销");
        assert!(!root.join(crate::lock::LOCK_FILE).exists());
        assert!(!temp_leftovers(&root), "{:?}", list_entries(&root));
        let _ = fs::remove_dir_all(&base);
    }

    fn list_entries(root: &Path) -> Vec<String> {
        fs::read_dir(root)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn temp_leftovers(root: &Path) -> bool {
        list_entries(root)
            .iter()
            .any(|n| n.starts_with(".np-tmp-") || n.starts_with(".np-txn-"))
    }

    /// 已安装版本不满足约束时默认拒绝升级，--force 才覆盖。
    #[test]
    fn dependency_version_mismatch_requires_force() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_mismatch");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let dep = make_lib_with_deps(&base.join("dep"), "alice", "工具", "1.0.0", &[]);
        install(dep.to_str().unwrap(), &opts).expect("install dependency");
        let src = make_lib_with_deps(
            &base.join("src"),
            "bob",
            "应用",
            "1.0.0",
            &["alice/工具@2.0.0"],
        );
        let err = install(src.to_str().unwrap(), &opts).expect_err("version mismatch");
        assert!(err.contains("使用 --force 升级"), "{err}");
        assert!(err.contains("v1.0.0"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    /// 删除被依赖的库默认拒绝；--force 才删除。
    #[test]
    fn remove_refuses_when_depended_on() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_remove");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let dep = make_lib_with_deps(&base.join("dep"), "alice", "工具", "1.0.0", &[]);
        install(dep.to_str().unwrap(), &opts).expect("install dependency");
        let src = make_lib_with_deps(
            &base.join("src"),
            "bob",
            "应用",
            "1.0.0",
            &["alice/工具@1.0.0"],
        );
        install(src.to_str().unwrap(), &opts).expect("install dependent");
        let err = remove(&root, "alice/工具", false).expect_err("应拒绝删除被依赖库");
        assert!(err.contains("被以下库依赖"), "{err}");
        assert!(err.contains("bob/应用"), "{err}");
        if crate::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证 --force 删除");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        remove(&root, "alice/工具", true).expect("force remove");
        assert!(!root.join("alice/工具").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 依赖声明非法时给出明确错误。
    #[test]
    fn invalid_dependency_declaration_is_reported() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_invalid");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let src = make_lib_with_deps(
            &base.join("src"),
            "carol",
            "应用",
            "1.0.0",
            &["bob 工具@1.0.0"],
        );
        let err = install(src.to_str().unwrap(), &opts).expect_err("invalid dependency");
        assert!(err.contains("依赖"), "{err}");
        assert!(err.contains("无效"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    /// 依赖环 A -> B -> A：已安装依赖复用，解析不会无限递归。
    #[test]
    fn dependency_cycle_terminates() {
        let _g = crate::test_support::audit_guard();
        let base = temp_dir("dep_cycle");
        let root = base.join("pkg");
        for (author, name, dep) in [
            ("alice", "工具", "bob/库@2.0.0"),
            ("bob", "库", "alice/工具@2.0.0"),
        ] {
            let dir = root.join(author).join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("nebula.ini"),
                format!(
                    "名称 = {}\n作者 = {}\n版本 = 2.0.0\n模块 = github.com/{}/{}\n依赖 = {}\n",
                    name, author, author, name, dep
                ),
            )
            .unwrap();
            fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
        }
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            force: true,
            ..InstallOptions::default()
        };
        let src = make_lib_with_deps(
            &base.join("src"),
            "alice",
            "工具",
            "2.0.0",
            &["bob/库@2.0.0"],
        );
        install(src.to_str().unwrap(), &opts).expect("cycle install");
        let _ = fs::remove_dir_all(&base);
    }

    /// 安装 / 删除成功各写一条审计事件，字段覆盖包名、版本、内容哈希与结果。
    #[test]
    fn install_and_remove_write_audit_events() {
        use crate::audit;

        let _g = crate::test_support::audit_guard();
        if crate::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证 remove 审计事件");
            return;
        }
        let base = temp_dir("audit_events");
        let src = make_lib(&base.join("src"), "alice", "Greet");
        let root = base.join("pkg");
        let log = base.join("audit.jsonl");
        audit::close_file();
        audit::set_file(&log, 1_000_000, 5).unwrap();
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let installed = install(src.to_str().unwrap(), &opts).expect("install");
        let removed = remove(&root, &installed.name, true).expect("remove");
        audit::close_file();

        let rows: Vec<serde_json::Value> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0]["event"], "pkg.install");
        assert_eq!(rows[0]["outcome"], "success");
        assert_eq!(rows[0]["fields"]["package"], installed.name);
        assert_eq!(rows[0]["fields"]["version"], "1.0.0");
        assert_eq!(rows[0]["fields"]["signed"], "false");
        let hash = rows[0]["fields"]["content_hash"].as_str().unwrap();
        assert!(hash.starts_with("sha256:"), "{hash}");
        assert_eq!(rows[1]["event"], "pkg.remove");
        assert_eq!(rows[1]["outcome"], "success");
        assert_eq!(rows[1]["fields"]["package"], removed.name);
        let report = audit::verify(&log).unwrap();
        assert_eq!(report.records, 2);
        let _ = fs::remove_dir_all(&base);
    }

    /// 覆盖已有库时记 pkg.upgrade：缺 --force 的失败与强制覆盖成功都写。
    #[test]
    fn upgrade_events_cover_failure_and_success() {
        use crate::audit;

        let _g = crate::test_support::audit_guard();
        if crate::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证强制覆盖的升级事件");
            return;
        }
        let base = temp_dir("audit_upgrade");
        let src = make_lib(&base.join("src"), "alice", "Greet");
        let root = base.join("pkg");
        let log = base.join("audit.jsonl");
        audit::close_file();
        audit::set_file(&log, 1_000_000, 5).unwrap();
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        install(src.to_str().unwrap(), &opts).expect("first install");
        let err = install(src.to_str().unwrap(), &opts).expect_err("目标已存在应失败");
        assert!(err.contains("目标已存在"), "{err}");
        let force = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            force: true,
            ..InstallOptions::default()
        };
        install(src.to_str().unwrap(), &force).expect("forced upgrade");
        audit::close_file();

        let rows: Vec<serde_json::Value> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert_eq!(rows[0]["event"], "pkg.install");
        assert_eq!(rows[1]["event"], "pkg.upgrade");
        assert_eq!(rows[1]["outcome"], "failure");
        assert!(rows[1]["fields"]["error"]
            .as_str()
            .unwrap()
            .contains("目标已存在"));
        assert_eq!(rows[2]["event"], "pkg.upgrade");
        assert_eq!(rows[2]["outcome"], "success");
        assert_eq!(audit::verify(&log).unwrap().records, 3);
        let _ = fs::remove_dir_all(&base);
    }

    /// 安装失败也写失败事件，错误摘要落盘且链仍可校验。
    #[test]
    fn failed_install_writes_failure_event() {
        use crate::audit;

        let _g = crate::test_support::audit_guard();
        let base = temp_dir("audit_failure");
        let log = base.join("audit.jsonl");
        audit::close_file();
        audit::set_file(&log, 1_000_000, 5).unwrap();
        install(
            base.join("missing").to_str().unwrap(),
            &InstallOptions {
                root: base.join("pkg"),
                ..InstallOptions::default()
            },
        )
        .expect_err("missing source");
        audit::close_file();

        let rows: Vec<serde_json::Value> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["event"], "pkg.install");
        assert_eq!(rows[0]["outcome"], "failure");
        let error = rows[0]["fields"]["error"].as_str().unwrap();
        assert!(!error.is_empty());
        assert!(audit::verify(&log).is_ok());
        let _ = fs::remove_dir_all(&base);
    }
}
