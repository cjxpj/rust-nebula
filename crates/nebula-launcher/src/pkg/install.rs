//! 库安装 / 删除：GitHub / Gitee 仓库、zip 直链、本地目录与本地 zip。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::pkg::dependency::{self, DependencySpec};
use crate::pkg::manifest::{is_safe_segment, read_manifest, Manifest};
use crate::pkg::package::{find, scan, Package};
use crate::pkg::security::{self, SecurityWarning};
use crate::pkg::signature::{self, TrustStore};

const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DEP_DEPTH: usize = 32;
/// 连接超时：失联镜像尽早失败，避免每个候选地址都等满总超时。
const DOWNLOAD_CONNECT_TIMEOUT_SECS: u64 = 8;
/// 单次读取超时：只限制「长时间没有新数据」，不限制大仓库的正常下载总时长。
const DOWNLOAD_READ_TIMEOUT_SECS: u64 = 20;
/// 镜像探测超时：只等响应头，失联镜像最多卡这么久就被跳过。
const MIRROR_PROBE_TIMEOUT_SECS: u64 = 10;
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;

/// 安装选项；`root` 是库根（通常是 `<程序目录>/pkg` 或当前目录）。
#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub root: PathBuf,
    /// 覆盖落盘名（默认取仓库 / 目录末段）；库目录就是库名，同名时改名即可。
    pub name: Option<String>,
    /// 作者元信息（默认取清单 `作者`、仓库 owner，最后回退 `local`）；只写入清单 / 审计，不决定目录。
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
    /// 远程来源源码里的高风险调用；只提示，不阻断安装。
    pub warnings: Vec<SecurityWarning>,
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
            "warnings": self.warnings.iter().map(|w| w.json()).collect::<Vec<_>>(),
            "warning_count": self.warnings.len(),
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
    version: String,
    /// 是否来自远程下载（GitHub 仓库 / zip 直链）；只有远程来源做安全检测。
    remote: bool,
}

/// 一次安装事务里已经落盘的动作；回滚时按相反顺序撤销。
enum TxnAction {
    New(PathBuf),
    Replaced { dest: PathBuf, backup: PathBuf },
}

/// 面板下载队列传入的任务标记；用于取消后按标记清理本次安装的临时目录。未设置时为空。
fn install_token() -> String {
    std::env::var("NEBULA_INSTALL_TOKEN")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect()
}

/// 临时目录名里的标记段（带结尾 `-`，空标记时也是空串）。
fn token_tag() -> String {
    let token = install_token();
    if token.is_empty() {
        String::new()
    } else {
        format!("{token}-")
    }
}

/// 安装事务：任一依赖失败时，把本次已落盘的库还原到安装前状态。
///
/// 顶层库先于依赖落盘，因此依赖失败必须回滚顶层库；升级场景还要把被覆盖的旧目录
/// 从备份移回。
struct InstallTxn {
    dir: PathBuf,
    actions: Vec<TxnAction>,
    /// 本次事务里所有已落盘库（含依赖）的高风险调用告警。
    warnings: Vec<SecurityWarning>,
}

impl InstallTxn {
    fn new(root: &Path) -> Result<Self, String> {
        let dir = root.join(format!(
            ".np-txn-{}{}-{}",
            token_tag(),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir)
            .map_err(|e| format!("创建安装事务目录失败（{}）：{e}", dir.display()))?;
        Ok(Self {
            dir,
            actions: Vec::new(),
            warnings: Vec::new(),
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

    /// 安装失败：撤销已落盘的库。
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
/// 整个解析过程在一个事务里：任何一步失败都会撤掉本次新装的库、还原被覆盖的目录，
/// 避免留下「主库已装、依赖缺失」的半成品。
pub fn install(spec: &str, opts: &InstallOptions) -> Result<InstallResult, String> {
    if opts.root.as_os_str().is_empty() {
        return Err("缺少库根目录（--root）".to_string());
    }
    let mut txn = InstallTxn::new(&opts.root)?;
    let mut seen = HashSet::new();
    match install_with_deps(spec, opts, &mut seen, 0, &mut txn) {
        Ok(mut result) => {
            result.warnings = std::mem::take(&mut txn.warnings);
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
    install_impl(spec, opts, txn)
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
    if crate::pkg::manifest::looks_like_module(target) {
        let target = target.trim().trim_end_matches('/');
        return Ok(scan(root)
            .into_iter()
            .find(|p| p.manifest.address.trim().trim_end_matches('/') == target));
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
    if crate::pkg::manifest::looks_like_module(&dep.target) {
        return Some(format!("{}@{}", dep.target, version));
    }
    let pkg = installed?;
    let address = pkg.manifest.address.trim().trim_end_matches('/');
    if !address.is_empty() {
        return Some(format!("{}@{}", address, version));
    }
    None
}

fn install_impl(
    spec: &str,
    opts: &InstallOptions,
    txn: &mut InstallTxn,
) -> Result<InstallResult, String> {
    if opts.root.as_os_str().is_empty() {
        return Err("缺少库根目录（--root）".to_string());
    }
    fs::create_dir_all(&opts.root)
        .map_err(|e| format!("创建库根失败（{}）：{e}", opts.root.display()))?;
    let staging = make_staging(&opts.root)?;
    let out = install_inner(spec, opts, &staging, txn);
    let _ = fs::remove_dir_all(&staging);
    out
}

fn install_inner(
    spec: &str,
    opts: &InstallOptions,
    staging: &Path,
    txn: &mut InstallTxn,
) -> Result<InstallResult, String> {
    let prepared = prepare_source(spec, staging)?;
    write_stage("正在安装");
    let src = prepared.src.clone();
    let fallback_name = prepared.fallback_name.clone();
    let manifest = read_manifest(&src).unwrap_or_else(|| Manifest {
        name: fallback_name.clone(),
        ..Manifest::default()
    });

    let module = {
        let m = if manifest.address.trim().is_empty() {
            prepared.module.trim()
        } else {
            manifest.address.trim()
        };
        m.trim_end_matches('/').to_string()
    };
    let module_short = module
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let requested = opts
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
    // 库目录就是库名：平铺落到 pkg/<库名>；同名冲突时用户自行改库名。
    let short = requested;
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
    let name = short.clone();
    let dest = opts.root.join(&short);
    let replaced = dest.exists();

    let entry = "main.n";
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

    // 远程来源（GitHub / Gitee 仓库 / zip 直链）拉入后先做高风险调用提示，不阻断安装。
    if prepared.remote {
        txn.warnings.extend(security::scan(&short, &src));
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
            .map_err(|e| format!("创建库目录失败（{}）：{e}", parent.display()))?;
    }
    move_dir(&src, &dest)?;

    let version = non_empty(&manifest.version).unwrap_or_else(|| prepared.version.clone());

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
        warnings: Vec::new(),
    })
}

/// 删除一个库；`name` 为平铺文件夹名。
pub fn remove(root: &Path, name: &str, force: bool) -> Result<RemoveResult, String> {
    remove_impl(root, name, force)
}

fn remove_impl(root: &Path, name: &str, force: bool) -> Result<RemoveResult, String> {
    let p: Package = find(root, name)?;
    let dependents = crate::pkg::dependency::dependents(root, &p);
    if !force && !dependents.is_empty() {
        return Err(format!(
            "库「{}」被以下库依赖：{}；请先删除依赖方，或使用 --force",
            p.name,
            dependents.join("、")
        ));
    }
    let target = &p.dir;
    let root_abs = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let target_abs = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if !target_abs.starts_with(&root_abs) || target_abs == root_abs {
        return Err(format!("拒绝删除库根之外的路径：{}", target.display()));
    }
    remove_path(target)?;
    Ok(RemoveResult {
        name: p.name,
        dir: p.dir,
    })
}

fn make_staging(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join(format!(
        ".np-tmp-{}{}-{}",
        token_tag(),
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
    write_stage("正在解析来源");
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
                version: String::new(),
                remote: false,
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
                write_stage("正在解压");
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
                version: String::new(),
                remote: false,
            });
        }
    }

    if spec.starts_with("http://") || spec.starts_with("https://") {
        if spec.split('?').next().unwrap_or(spec).ends_with(".zip") {
            let raw = staging.join("unzip");
            let bytes = download_any(spec)?;
            write_stage("正在解压");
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
                version: String::new(),
                remote: true,
            });
        }
        if let Some(repo) = parse_github_spec(spec) {
            return download_repo(&repo, staging, spec, "", "", "", &repo.repo, RemoteHost::GitHub);
        }
        if let Some(repo) = parse_gitee_spec(spec) {
            return download_repo(&repo, staging, spec, "", "", "", &repo.repo, RemoteHost::Gitee);
        }
        return Err(format!(
            "不支持的 URL：{spec}（仅支持 zip 直链、GitHub / Gitee 仓库）"
        ));
    }

    if let Some(module) = parse_module_spec(spec) {
        return download_module(module, staging, RemoteHost::GitHub);
    }
    if let Some(module) = parse_gitee_module_spec(spec) {
        return download_module(module, staging, RemoteHost::Gitee);
    }

    if let Some(repo) = parse_github_spec(spec) {
        let source = format!("github.com/{}/{}", repo.owner, repo.repo);
        return download_repo(
            &repo,
            staging,
            &source,
            "",
            "",
            "",
            &repo.repo,
            RemoteHost::GitHub,
        );
    }
    Err(format!(
        "无法识别的库来源：{spec}（支持 GitHub / Gitee 模块路径与仓库、zip 直链、本地目录 / zip）"
    ))
}

/// 按模块路径下载：仓库根或子目录，`地址` 与 `nebula.ini` 对齐。
fn download_module(
    module: ModuleSpec,
    staging: &Path,
    host: RemoteHost,
) -> Result<Prepared, String> {
    let repo = RepoSpec {
        owner: module.owner,
        repo: module.repo,
        branch: non_empty(&module.version),
    };
    let source = format!("{}/{}/{}", host.host_name(), repo.owner, repo.repo);
    let fallback = module
        .subdir
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(&repo.repo)
        .to_string();
    download_repo(
        &repo,
        staging,
        &source,
        &module.module,
        &module.subdir,
        &module.version,
        &fallback,
        host,
    )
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
    parse_module_spec_for(spec, "github.com")
}

/// `gitee.com/owner/repo[/子目录][@版本或分支]`。
fn parse_gitee_module_spec(spec: &str) -> Option<ModuleSpec> {
    parse_module_spec_for(spec, "gitee.com")
}

fn parse_module_spec_for(spec: &str, host: &str) -> Option<ModuleSpec> {
    let s = spec.trim().trim_end_matches('/');
    let prefix = format!("{host}/");
    if !s.starts_with(&prefix) || s.contains("://") {
        return None;
    }
    let (body, version) = match s.rsplit_once('@') {
        Some((b, v)) if !v.trim().is_empty() => (b, v.trim().to_string()),
        Some((b, _)) => (b, String::new()),
        None => (s, String::new()),
    };
    let segs: Vec<&str> = body.split('/').filter(|x| !x.is_empty()).collect();
    if segs.len() < 3 || segs[0] != host {
        return None;
    }
    let owner = segs[1].to_string();
    let repo = segs[2].to_string();
    let subdir = segs[3..].join("/");
    let module = if subdir.is_empty() {
        format!("{host}/{owner}/{repo}")
    } else {
        format!("{host}/{owner}/{repo}/{subdir}")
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
        .or_else(|| s.strip_prefix("https://www.github.com/"))
        .or_else(|| s.strip_prefix("http://www.github.com/"))
    {
        // 浏览器地址栏复制来的链接常带 ?tab=readme 或 #readme，先去掉。
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let rest = rest.trim_end_matches('/');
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

/// Gitee 仓库 URL：`https://gitee.com/owner/repo[/tree/分支]`。
fn parse_gitee_spec(spec: &str) -> Option<RepoSpec> {
    let s = spec.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let rest = s
        .strip_prefix("https://gitee.com/")
        .or_else(|| s.strip_prefix("http://gitee.com/"))
        .or_else(|| s.strip_prefix("https://www.gitee.com/"))
        .or_else(|| s.strip_prefix("http://www.gitee.com/"))?;
    // 浏览器地址栏复制来的链接常带 ?查询 或 #锚点，先去掉。
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let rest = rest.trim_end_matches('/');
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
    valid_repo(owner, repo, branch)
}

/// 远程仓库主机。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteHost {
    GitHub,
    Gitee,
}

impl RemoteHost {
    fn host_name(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::Gitee => "gitee.com",
        }
    }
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

/// GitHub 仓库归档的全部候选地址；指定分支时额外尝试 tag 与短地址。
/// 只生成 `github.com/.../archive`：加速镜像基本只代理 github.com，前缀拼 codeload 会挂到超时；
/// 直连时 github.com 的归档地址本身会 302 到 codeload，由 HTTP 客户端跟随。
fn github_repo_urls(repo: &RepoSpec) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    // 未指定分支时先试 HEAD（GitHub 会解析成仓库默认分支），避免 main / master 猜错多等一轮。
    if repo.branch.is_none() {
        urls.push(format!(
            "https://github.com/{}/{}/archive/HEAD.zip",
            repo.owner, repo.repo
        ));
    }
    let branches: Vec<&str> = match &repo.branch {
        Some(branch) => vec![branch.as_str()],
        None => vec!["main", "master"],
    };
    for branch in branches {
        urls.push(format!(
            "https://github.com/{}/{}/archive/refs/heads/{}.zip",
            repo.owner, repo.repo, branch
        ));
    }
    if let Some(branch) = &repo.branch {
        urls.push(format!(
            "https://github.com/{}/{}/archive/refs/tags/{}.zip",
            repo.owner, repo.repo, branch
        ));
        urls.push(format!(
            "https://github.com/{}/{}/archive/{}.zip",
            repo.owner, repo.repo, branch
        ));
    }
    urls.dedup();
    urls
}

fn download_repo(
    repo: &RepoSpec,
    staging: &Path,
    source: &str,
    module: &str,
    subdir: &str,
    version: &str,
    fallback_name: &str,
    host: RemoteHost,
) -> Result<Prepared, String> {
    if host == RemoteHost::Gitee {
        return download_gitee_repo(repo, staging, source, module, subdir, version, fallback_name);
    }
    let raw = staging.join("repo");
    let urls = github_repo_urls(repo);

    let mut errors: Vec<String> = Vec::new();
    for url in urls {
        let _ = fs::remove_dir_all(&raw);
        match download_any(&url) {
            Ok(bytes) => {
                write_stage("正在解压");
                match unzip_bytes(&bytes, &raw) {
                Ok(_) => {
                    let repo_root = collapse_single_dir(&raw);
                    let src = if subdir.trim().is_empty() {
                        repo_root
                    } else {
                        let wanted = repo_root.join(subdir.trim());
                        if wanted.is_dir() {
                            wanted
                        } else {
                            match find_module_dir(&repo_root, module) {
                                Some(p) => p,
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
                        version: version.to_string(),
                        remote: true,
                    });
                }
                Err(e) => errors.push(format!("{url}（解压失败：{e}）")),
                }
            }
            Err(e) => errors.push(e),
        }
    }
    Err(format!("下载仓库失败：{}", errors.join("；")))
}

/// Gitee 仓库下载：归档 zip 需要登录 / 验证码，改用公开 API 列文件树，
/// 再逐文件从 raw 地址取内容。
fn download_gitee_repo(
    repo: &RepoSpec,
    staging: &Path,
    source: &str,
    module: &str,
    subdir: &str,
    version: &str,
    fallback_name: &str,
) -> Result<Prepared, String> {
    let mut errors: Vec<String> = Vec::new();
    for git_ref in gitee_refs(repo) {
        match gitee_download_tree(repo, &git_ref, staging) {
            Ok(raw) => match gitee_repo_src(&raw, subdir, module) {
                Ok(src) => {
                    return Ok(Prepared {
                        src,
                        fallback_name: fallback_name.to_string(),
                        fallback_author: repo.owner.clone(),
                        source: source.to_string(),
                        module: module.to_string(),
                        version: version.to_string(),
                        remote: true,
                    });
                }
                Err(e) => errors.push(format!("{git_ref}（{e}）")),
            },
            Err(e) => errors.push(format!("{git_ref}（{e}）")),
        }
    }
    Err(format!("下载 Gitee 仓库失败：{}", errors.join("；")))
}

/// 未写分支时优先用仓库的 `default_branch`，再回退 master / main。
fn gitee_refs(repo: &RepoSpec) -> Vec<String> {
    if let Some(branch) = &repo.branch {
        return vec![branch.clone()];
    }
    let mut refs: Vec<String> = Vec::new();
    if let Some(branch) = gitee_default_branch(repo) {
        refs.push(branch);
    }
    for branch in ["master", "main"] {
        if !refs.iter().any(|r| r == branch) {
            refs.push(branch.to_string());
        }
    }
    refs
}

fn gitee_default_branch(repo: &RepoSpec) -> Option<String> {
    let url = format!(
        "https://gitee.com/api/v5/repos/{}/{}",
        encode_component(&repo.owner),
        encode_component(&repo.repo)
    );
    let bytes = download(&url, DOWNLOAD_TIMEOUT_SECS).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v.get("default_branch")
        .and_then(|x| x.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// 用 Gitee API 拿到递归文件树，再逐个下载 raw 文件到 `staging/repo`。
fn gitee_download_tree(repo: &RepoSpec, git_ref: &str, staging: &Path) -> Result<PathBuf, String> {
    let url = format!(
        "https://gitee.com/api/v5/repos/{}/{}/git/trees/{}?recursive=1",
        encode_component(&repo.owner),
        encode_component(&repo.repo),
        encode_component(git_ref)
    );
    let bytes = download(&url, DOWNLOAD_TIMEOUT_SECS)?;
    let v: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("仓库文件树不是有效 JSON：{e}"))?;
    let tree = v
        .get("tree")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "仓库文件树缺少 tree 字段".to_string())?;
    if tree.len() > MAX_ENTRIES {
        return Err(format!("仓库条目过多（{}）", tree.len()));
    }

    let raw = staging.join("repo");
    let _ = fs::remove_dir_all(&raw);
    fs::create_dir_all(&raw).map_err(|e| format!("创建仓库目录失败：{e}"))?;

    // 文件树里的 blob 自带 size：先登记整个仓库的目标总量，逐文件下载时进度条才会按真实百分比推进。
    let mut planned: Vec<&str> = Vec::new();
    let mut planned_total = 0u64;
    for item in tree {
        if item.get("type").and_then(|x| x.as_str()) != Some("blob") {
            continue;
        }
        // 符号链接不落盘，避免指向仓库外的路径。
        if item.get("mode").and_then(|x| x.as_str()) == Some("120000") {
            continue;
        }
        let Some(path) = item.get("path").and_then(|x| x.as_str()) else {
            continue;
        };
        if !is_safe_repo_path(path) {
            continue;
        }
        planned_total =
            planned_total.saturating_add(item.get("size").and_then(|x| x.as_u64()).unwrap_or(0));
        planned.push(path);
    }
    meter_expect(planned_total);
    meter_emit();

    let mut written = 0u64;
    let mut files = 0usize;
    for path in planned {
        let data =
            download_grouped(&gitee_raw_url(repo, git_ref, path), DOWNLOAD_TIMEOUT_SECS)
                .map_err(|e| format!("下载 {path} 失败：{e}"))?;
        if data.len() as u64 > MAX_ENTRY_BYTES {
            return Err(format!("文件超出限制：{path}"));
        }
        written = written.saturating_add(data.len() as u64);
        if written > MAX_TOTAL_BYTES {
            return Err("仓库文件总大小超出限制".to_string());
        }
        let target = raw.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        fs::write(&target, &data).map_err(|e| format!("写入 {path} 失败：{e}"))?;
        files += 1;
    }
    if files == 0 {
        return Err("仓库为空或没有可下载文件".to_string());
    }
    Ok(raw)
}

/// 选定仓库内实际要安装的目录：仓库根、`subdir`，或按清单 `地址` 匹配的模块目录。
fn gitee_repo_src(raw: &Path, subdir: &str, module: &str) -> Result<PathBuf, String> {
    let subdir = subdir.trim();
    if subdir.is_empty() {
        return Ok(raw.to_path_buf());
    }
    let wanted = raw.join(subdir);
    if wanted.is_dir() {
        return Ok(wanted);
    }
    find_module_dir(raw, module).ok_or_else(|| format!("仓库内找不到模块：{module}"))
}

fn gitee_raw_url(repo: &RepoSpec, git_ref: &str, path: &str) -> String {
    let encoded_path = path
        .split('/')
        .map(encode_component)
        .collect::<Vec<_>>()
        .join("/");
    format!(
        "https://gitee.com/{}/{}/raw/{}/{}",
        encode_component(&repo.owner),
        encode_component(&repo.repo),
        encode_component(git_ref),
        encoded_path
    )
}

/// 相对仓库路径只能由普通段组成，拒绝绝对路径与 `..`。
fn is_safe_repo_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// URL 路径段转义（保留 `/` 结构；调用方按段使用）。
fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 在仓库内按 `nebula.ini` 的 `地址` 找库目录（地址不要求等于仓库子目录名）。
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
            if m.address.trim().trim_end_matches('/') == module {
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

/// 下载地址是否指向 GitHub（含 codeload / raw 等子域）。
fn is_github_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?']).next().unwrap_or("");
    matches!(
        host,
        "github.com"
            | "www.github.com"
            | "codeload.github.com"
            | "raw.githubusercontent.com"
            | "objects.githubusercontent.com"
            | "gist.githubusercontent.com"
    )
}

/// 给 GitHub 地址套上镜像前缀。
fn mirror_url(prefix: &str, url: &str) -> String {
    format!("{}/{}", prefix.trim().trim_end_matches('/'), url)
}

/// 镜像归一化 key：忽略大小写与结尾 `/`，用于去重和失联记录。
fn mirror_key(prefix: &str) -> String {
    prefix.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// 本次进程内已判定不可用的镜像前缀；一个地址超时后，后续候选地址不再重复等超时。
fn dead_mirrors() -> &'static Mutex<HashSet<String>> {
    static DEAD: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    DEAD.get_or_init(|| Mutex::new(HashSet::new()))
}

fn mirror_dead(prefix: &str) -> bool {
    dead_mirrors()
        .lock()
        .map(|s| s.contains(&mirror_key(prefix)))
        .unwrap_or(false)
}

fn mark_mirror_dead(prefix: &str) {
    if let Ok(mut s) = dead_mirrors().lock() {
        s.insert(mirror_key(prefix));
    }
}

/// 追加镜像前缀并去重；空项忽略。
fn push_mirror(list: &mut Vec<String>, prefix: &str) {
    let trimmed = prefix.trim();
    if trimmed.is_empty() || list.iter().any(|p| mirror_key(p) == mirror_key(trimmed)) {
        return;
    }
    list.push(trimmed.to_string());
}

/// 下载镜像列表：环境变量 `NEBULA_GITHUB_MIRRORS`（分号分隔）排在内置镜像前面，
/// 由面板「安装库 → 代理设置」按镜像前缀传入。
fn github_mirrors() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    if let Ok(raw) = std::env::var("NEBULA_GITHUB_MIRRORS") {
        for s in raw.split(';') {
            push_mirror(&mut list, s);
        }
    }
    for s in crate::pkg::settings::GITHUB_MIRRORS {
        push_mirror(&mut list, s);
    }
    list
}

/// 下载用 Agent：`NEBULA_HTTP_PROXY` 指定 HTTP 代理时走代理（面板装库弹窗传入）。
fn download_agent() -> ureq::AgentBuilder {
    let builder = ureq::AgentBuilder::new();
    match std::env::var("NEBULA_HTTP_PROXY") {
        Ok(raw) if !raw.trim().is_empty() => match ureq::Proxy::new(raw.trim()) {
            Ok(proxy) => builder.proxy(proxy),
            Err(_) => builder,
        },
        _ => builder,
    }
}

/// 探测镜像是否可用：返回 HTTP 状态码；传输层失败 / 超时返回 None。
/// 只等响应头、不读正文，避免「镜像失联」的等待拖成大仓库下载的总超时。
fn probe_mirror(url: &str) -> Option<u16> {
    let agent = download_agent()
        .timeout_connect(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(MIRROR_PROBE_TIMEOUT_SECS))
        .build();
    match agent
        .get(url)
        .set(
            "User-Agent",
            concat!("nebula-pkg/", env!("CARGO_PKG_VERSION")),
        )
        .call()
    {
        Ok(resp) => Some(resp.status()),
        Err(ureq::Error::Status(code, _)) => Some(code),
        Err(ureq::Error::Transport(_)) => None,
    }
}

/// GitHub 地址默认先走国内镜像，镜像全部失败后才请求官方地址；非 GitHub 地址直接下载。
fn download_any(url: &str) -> Result<Vec<u8>, String> {
    if !is_github_url(url) {
        return download(url, DOWNLOAD_TIMEOUT_SECS);
    }
    // GitHub 归档常以 chunked 返回、没有 Content-Length；把原始地址当提示，由下载层探测目标大小。
    let archive_hint = if url.contains("/archive/") {
        Some(url)
    } else {
        None
    };
    let mut errors: Vec<String> = Vec::new();
    for prefix in github_mirrors() {
        if mirror_dead(&prefix) {
            continue;
        }
        let mirrored = mirror_url(&prefix, url);
        match probe_mirror(&mirrored) {
            None => {
                // 传输层失败（DNS / 连接 / TLS / 超时）说明镜像本身不可用，本次进程内不再重试。
                mark_mirror_dead(&prefix);
                errors.push(format!("{mirrored}（镜像无响应）"));
                continue;
            }
            Some(code) if code >= 400 => {
                // 404 等状态错误可能只是分支不存在，镜像本身可用，不能标记失联。
                errors.push(format!("{mirrored}（HTTP {code}）"));
                continue;
            }
            Some(_) => {}
        }
        match download_detailed(&mirrored, DOWNLOAD_TIMEOUT_SECS, archive_hint, true) {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                if e.transport {
                    mark_mirror_dead(&prefix);
                }
                errors.push(format!("{mirrored}（{}）", e.message));
            }
        }
    }
    match download_detailed(url, DOWNLOAD_TIMEOUT_SECS, archive_hint, true) {
        Ok(bytes) => Ok(bytes),
        Err(e) => {
            errors.push(format!("{url}（{}）", e.message));
            Err(format!("下载失败：{}", errors.join("；")))
        }
    }
}

/// 下载失败信息；`transport` 表示网络层失败（镜像本身不可用）。
struct DownloadError {
    message: String,
    transport: bool,
}

fn download(url: &str, timeout_secs: u64) -> Result<Vec<u8>, String> {
    download_detailed(url, timeout_secs, None, true).map_err(|e| e.message)
}

/// 多文件下载的单个文件：目标总量已由调用方统一登记，这里不再按响应 Content-Length 重复累加。
fn download_grouped(url: &str, timeout_secs: u64) -> Result<Vec<u8>, String> {
    download_detailed(url, timeout_secs, None, false).map_err(|e| e.message)
}

/// 面板下载队列的进度文件（环境变量传入）；未设置时返回 None。
fn progress_file() -> Option<PathBuf> {
    std::env::var("NEBULA_INSTALL_PROGRESS_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// 覆盖写入一行进度（父进程按固定间隔读取，只关心最新一行）。
fn write_progress(line: &str) {
    let Some(path) = progress_file() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, line);
}

/// 覆盖写入当前阶段（面板队列在下载进度出现前显示「正在连接 / 正在解压」等状态）。
pub(crate) fn write_stage(stage: &str) {
    write_progress(&format!("状态|{stage}"));
}

/// 面板下载队列的累计进度：跨一次安装里的多次请求累加字节与目标总量，并按时间窗口估算速度。
struct DownloadMeter {
    done: u64,
    total: u64,
    last_done: u64,
    last_at: Instant,
    speed: u64,
}

static DOWNLOAD_METER: OnceLock<Mutex<DownloadMeter>> = OnceLock::new();

fn download_meter() -> &'static Mutex<DownloadMeter> {
    DOWNLOAD_METER.get_or_init(|| {
        Mutex::new(DownloadMeter {
            done: 0,
            total: 0,
            last_done: 0,
            last_at: Instant::now(),
            speed: 0,
        })
    })
}

/// 登记本次安装的目标总量；0 表示未知。多次登记会累加，用来覆盖多文件下载。
fn meter_expect(total: u64) {
    if total == 0 {
        return;
    }
    let Ok(mut m) = download_meter().lock() else {
        return;
    };
    m.total = m.total.saturating_add(total);
}

/// 累加已下载字节，并按 100ms 窗口估算速度；暂停太久后的第一块只重置窗口，避免速度被拉低。
fn meter_add(bytes: u64) {
    let Ok(mut m) = download_meter().lock() else {
        return;
    };
    m.done = m.done.saturating_add(bytes);
    let now = Instant::now();
    let elapsed = now - m.last_at;
    if elapsed >= Duration::from_millis(100) {
        if elapsed <= Duration::from_secs(2) {
            let delta = m.done.saturating_sub(m.last_done);
            let instant = delta as f64 / elapsed.as_secs_f64();
            m.speed = if m.speed == 0 {
                instant as u64
            } else {
                (m.speed as f64 * 0.6 + instant * 0.4) as u64
            };
        }
        m.last_done = m.done;
        m.last_at = now;
    }
}

/// 把当前累计进度写成面板轮询的 `进度|已下载|总量|速度` 行。
fn meter_emit() {
    let Ok(m) = download_meter().lock() else {
        return;
    };
    write_progress(&format!("进度|{}|{}|{}", m.done, m.total, m.speed));
}

/// 单文件下载结束后总量仍未知时，用实际下载字节补齐，避免进度条一直停在不定态。
fn meter_adopt_unknown() {
    let Ok(mut m) = download_meter().lock() else {
        return;
    };
    if m.total < m.done {
        m.total = m.done;
    }
}

/// GitHub 归档大小探测缓存：同一个归档地址在重试时不再重复联网。
fn archive_size_cache() -> &'static Mutex<HashMap<String, Option<u64>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<u64>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 直连探测 GitHub 归档的目标大小。
///
/// HEAD / 分支归档通常以 chunked 流式返回、没有 Content-Length，但 GitHub 会 302 到带提交 SHA 的
/// 归档地址，该地址在归档已生成 / 已缓存时会给出 Content-Length。归档正在生成时首个响应仍是 chunked，
/// 所以这里短间隔重试几次（生成完成后即可命中缓存）。只读响应头，拿到大小后立即丢弃正文。
fn probe_archive_size(url: &str) -> Option<u64> {
    if let Ok(cache) = archive_size_cache().lock() {
        if let Some(found) = cache.get(url) {
            return *found;
        }
    }
    let mut found = None;
    for attempt in 0..4u64 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(350));
        }
        match probe_archive_size_once(url) {
            ProbeResult::Size(n) => {
                found = Some(n);
                break;
            }
            // 归档还在生成：等一会儿再试。
            ProbeResult::Streaming => {}
            // 网络层失败：直连不可用，重试也不会变好。
            ProbeResult::Failed => break,
        }
    }
    if let Ok(mut cache) = archive_size_cache().lock() {
        cache.insert(url.to_string(), found);
    }
    found
}

enum ProbeResult {
    Size(u64),
    Streaming,
    Failed,
}

fn probe_archive_size_once(url: &str) -> ProbeResult {
    let agent = download_agent()
        .timeout_connect(Duration::from_secs(4))
        .timeout_read(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build();
    let resp = match agent
        .get(url)
        .set(
            "User-Agent",
            concat!("nebula-pkg/", env!("CARGO_PKG_VERSION")),
        )
        .call()
    {
        Ok(resp) => resp,
        Err(_) => return ProbeResult::Failed,
    };
    match resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n > 0)
    {
        Some(n) => ProbeResult::Size(n),
        None => ProbeResult::Streaming,
    }
}


/// 面板下载队列的暂停文件（环境变量传入）；文件存在时下载循环原地等待。
fn pause_file() -> Option<PathBuf> {
    std::env::var("NEBULA_INSTALL_PAUSE_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// 面板下载队列的取消文件（环境变量传入）；存在时暂停 / 下载循环立即退出。
fn cancel_file() -> Option<PathBuf> {
    std::env::var("NEBULA_INSTALL_CANCEL_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// 暂停时阻塞下载线程，直到面板删掉暂停文件（继续）或出现取消文件（取消）。
///
/// 取消文件同时兜底「面板强杀失败」的情况：进程不会一直卡在暂停循环里，
/// 而是下一轮检查就返回错误，由 `np` 正常收尾退出。
fn wait_while_paused() -> Result<(), String> {
    wait_pause_paths(pause_file(), cancel_file())
}

/// [wait_while_paused] 的可测试实现：暂停路径为空表示从未暂停。
fn wait_pause_paths(pause: Option<PathBuf>, cancel: Option<PathBuf>) -> Result<(), String> {
    let canceled = || cancel.as_ref().is_some_and(|path| path.exists());
    if canceled() {
        return Err("已取消".to_string());
    }
    let Some(pause) = pause else {
        return Ok(());
    };
    while pause.exists() {
        if canceled() {
            return Err("已取消".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    if canceled() {
        return Err("已取消".to_string());
    }
    Ok(())
}

fn download_detailed(
    url: &str,
    timeout_secs: u64,
    archive_hint: Option<&str>,
    register_total: bool,
) -> Result<Vec<u8>, DownloadError> {
    wait_while_paused().map_err(|message| DownloadError {
        message,
        transport: false,
    })?;
    let mut builder = download_agent()
        .timeout_connect(std::time::Duration::from_secs(DOWNLOAD_CONNECT_TIMEOUT_SECS))
        .timeout_read(std::time::Duration::from_secs(DOWNLOAD_READ_TIMEOUT_SECS));
    // 面板下载带暂停文件：暂停时长不能计入总超时，否则恢复时会被当作超时失败。
    if pause_file().is_none() {
        builder = builder.timeout(std::time::Duration::from_secs(timeout_secs));
    }
    let agent = builder.build();
    write_stage("正在连接");
    let resp = agent
        .get(url)
        .set(
            "User-Agent",
            concat!("nebula-pkg/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|e| DownloadError {
            message: format!("请求失败：{e}"),
            transport: matches!(e, ureq::Error::Transport(_)),
        })?;
    let mut total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    // GitHub 归档是 chunked、没有 Content-Length：直连探测一次目标大小，面板才能显示真实进度。
    if total == 0 {
        if let Some(hint) = archive_hint {
            total = probe_archive_size(hint).unwrap_or(0);
        }
    }
    // 单文件下载才按自身大小累加总量；多文件由调用方先登记仓库总量，避免百分比来回跳。
    if register_total {
        meter_expect(total);
    }
    meter_emit();
    let mut reader = resp.into_reader().take(MAX_DOWNLOAD + 1);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    let mut last = std::time::Instant::now();
    loop {
        wait_while_paused().map_err(|message| DownloadError {
            message,
            transport: false,
        })?;
        let n = reader.read(&mut chunk).map_err(|e| DownloadError {
            message: format!("读取响应失败：{e}"),
            transport: true,
        })?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        meter_add(n as u64);
        if last.elapsed() >= std::time::Duration::from_millis(100) {
            meter_emit();
            last = std::time::Instant::now();
        }
    }
    // 单文件仍然不知道总量（服务器既没给 Content-Length，探测也失败）：用实际字节补齐。
    if register_total && total == 0 {
        meter_adopt_unknown();
    }
    meter_emit();
    if buf.len() as u64 > MAX_DOWNLOAD {
        return Err(DownloadError {
            message: format!(
                "下载内容超过上限（{} MB）",
                MAX_DOWNLOAD / 1024 / 1024
            ),
            transport: false,
        });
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
            return Err(format!(
                "压缩包包含非法路径：{}",
                String::from_utf8_lossy(entry.name_raw())
            ));
        };
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(format!(
                "压缩包包含符号链接条目：{}",
                String::from_utf8_lossy(entry.name_raw())
            ));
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
            return Err(format!(
                "条目解压后体积超出限制：{}",
                String::from_utf8_lossy(entry.name_raw())
            ));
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
                "名称 = {name}\n作者 = {author}\n版本 = 1.0.0\n地址 = github.com/{author}/{name}\n描述 = 测试库\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
        fs::write(dir.join("资源").join("a.txt"), "seed").unwrap();
        dir
    }

    /// 本地目录安装：默认平铺到 `pkg/<库名>/`，可覆盖与删除。
    #[test]
    fn install_local_dir_and_remove() {
        let base = temp_dir("local");
        let src = make_lib(&base.join("src"), "alice", "Greet");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let r = install(src.to_str().unwrap(), &opts).expect("install");
        assert_eq!(r.name, "Greet");
        assert_eq!(r.author, "alice");
        assert_eq!(r.module, "github.com/alice/Greet");
        assert!(root.join("Greet/main.n").is_file());
        assert!(root.join("Greet/资源/a.txt").is_file());

        assert!(install(src.to_str().unwrap(), &opts).is_err(), "默认不覆盖");
        if crate::pkg::test_support::deletes_are_virtualized() {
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

        let removed = remove(&root, "Greet", false).expect("remove");
        assert_eq!(removed.name, "Greet");
        assert!(!root.join("Greet").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 同名冲突：用 `--name` 换一个文件夹名，库身份就是新名字。
    #[test]
    fn install_renamed_package() {
        let base = temp_dir("renamed");
        let src = make_lib(&base.join("src"), "alice", "Greet");
        let root = base.join("pkg");
        let r = install(
            src.to_str().unwrap(),
            &InstallOptions {
                root: root.clone(),
                name: Some("Greet2".to_string()),
                allow_unsigned: true,
                ..InstallOptions::default()
            },
        )
        .expect("install renamed");
        assert_eq!(r.name, "Greet2");
        assert_eq!(r.author, "alice");
        assert!(root.join("Greet2/main.n").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    /// 未签名包默认拒绝，避免供应链投放。
    #[test]
    fn unsigned_install_is_rejected_by_default() {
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
        assert!(!root.join("Unsigned").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 显式提供公钥时安装签名包，并记录签名者。
    #[test]
    fn signed_install_with_explicit_trust_records_signer() {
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
        let _ = fs::remove_dir_all(&base);
    }

    /// 签名包被篡改后安装必须失败。
    #[test]
    fn tampered_signed_install_is_rejected() {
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
        assert!(!root.join("Tampered").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 未知签名密钥默认拒绝。
    #[test]
    fn signed_install_requires_trust() {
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
        assert_eq!(r.name, "ZipLib");
        assert!(root.join("ZipLib/main.n").is_file());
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
        // 浏览器地址栏复制来的链接：去掉 ?查询 / #锚点与 .git 后缀。
        let r = parse_github_spec("https://github.com/cjxpj/rust-nebula.git?tab=readme#top")
            .expect("url with query");
        assert_eq!(
            (r.owner.as_str(), r.repo.as_str()),
            ("cjxpj", "rust-nebula")
        );
        assert!(r.branch.is_none());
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
        assert!(parse_module_spec("gitee.com/acme/demo").is_none());
    }

    /// Gitee 来源解析：仓库 URL、/tree/分支、模块路径与默认分支归档地址。
    #[test]
    fn parses_gitee_specs() {
        let r = parse_gitee_spec("https://gitee.com/acme/demo").expect("repo url");
        assert_eq!((r.owner.as_str(), r.repo.as_str()), ("acme", "demo"));
        assert!(r.branch.is_none());
        let r = parse_gitee_spec("https://gitee.com/acme/demo/tree/dev").expect("tree url");
        assert_eq!(r.branch.as_deref(), Some("dev"));
        let r = parse_gitee_spec("https://gitee.com/acme/demo.git?tab=readme#top")
            .expect("url with query");
        assert_eq!(r.repo, "demo");
        assert!(parse_gitee_spec("https://github.com/acme/demo").is_none());

        let m = parse_gitee_module_spec("gitee.com/acme/demo/libs/面板@v1.2.3").expect("module");
        assert_eq!(m.owner, "acme");
        assert_eq!(m.repo, "demo");
        assert_eq!(m.subdir, "libs/面板");
        assert_eq!(m.module, "gitee.com/acme/demo/libs/面板");
        assert_eq!(m.version, "v1.2.3");
        assert!(parse_gitee_module_spec("gitee.com/acme").is_none());
        assert!(parse_module_spec("gitee.com/acme/demo").is_none());

        let repo = RepoSpec {
            owner: "acme".to_string(),
            repo: "demo".to_string(),
            branch: Some("dev".to_string()),
        };
        assert_eq!(
            gitee_raw_url(&repo, "dev", "资源/说明 文档.md"),
            "https://gitee.com/acme/demo/raw/dev/%E8%B5%84%E6%BA%90/%E8%AF%B4%E6%98%8E%20%E6%96%87%E6%A1%A3.md"
        );
        assert!(is_safe_repo_path("main.n"));
        assert!(is_safe_repo_path("资源/a.txt"));
        assert!(!is_safe_repo_path("../a.n"));
        assert!(!is_safe_repo_path("/etc/passwd"));
        assert!(!is_safe_repo_path("a\\b.n"));

        let repo = RepoSpec {
            owner: "acme".to_string(),
            repo: "demo".to_string(),
            branch: None,
        };
        let urls = github_repo_urls(&repo);
        // 只保留 github.com 归档地址：镜像只代理 github.com，codeload 走镜像会一直等到超时。
        // 未指定分支时先试 HEAD（默认分支），再回退 main / master。
        assert!(urls[0].ends_with("github.com/acme/demo/archive/HEAD.zip"));
        assert!(urls
            .iter()
            .all(|u| u.starts_with("https://github.com/acme/demo/archive/")));
        assert!(urls
            .iter()
            .any(|u| u.ends_with("github.com/acme/demo/archive/refs/heads/main.zip")));
        assert!(urls
            .iter()
            .any(|u| u.ends_with("github.com/acme/demo/archive/refs/heads/master.zip")));
    }

    /// GitHub 地址识别：只有 GitHub 域名才加镜像前缀，其它地址走原始下载。
    #[test]
    fn detects_github_urls() {
        assert!(is_github_url(
            "https://github.com/acme/demo/archive/refs/heads/main.zip"
        ));
        assert!(is_github_url("https://codeload.github.com/acme/demo/zip/main"));
        assert!(is_github_url(
            "https://raw.githubusercontent.com/acme/demo/main/a.n"
        ));
        assert!(!is_github_url("https://example.com/demo.zip"));
        assert!(!is_github_url("https://notgithub.com/acme/demo.zip"));
        assert!(!is_github_url("./本地库"));
    }

    /// 镜像地址 = 镜像前缀 + 原 GitHub 地址；配置为空时不产生镜像请求。
    #[test]
    fn builds_mirror_urls() {
        assert_eq!(
            mirror_url("https://ghproxy.net/", "https://github.com/a/b.zip"),
            "https://ghproxy.net/https://github.com/a/b.zip"
        );
        assert_eq!(
            mirror_url("https://gh-proxy.com", "https://github.com/a/b.zip"),
            "https://gh-proxy.com/https://github.com/a/b.zip"
        );
    }

    /// 自定义前缀排在内置镜像前，重复前缀只保留第一次出现。
    #[test]
    fn merges_custom_mirror_with_builtin() {
        let mut list: Vec<String> = Vec::new();
        push_mirror(&mut list, " https://gh-proxy.com ");
        push_mirror(&mut list, "");
        push_mirror(&mut list, "https://gh-proxy.com/");
        push_mirror(&mut list, "https://example.com/mirror/");
        assert_eq!(
            list,
            vec!["https://gh-proxy.com", "https://example.com/mirror/"]
        );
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
        let base = temp_dir("dep_closure");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let a = make_lib_with_deps(&base.join("a"), "alice", "工具", "1.0.0", &[]);
        install(a.to_str().unwrap(), &opts).expect("install A");
        let b = make_lib_with_deps(&base.join("b"), "bob", "库", "1.0.0", &["工具@1.0.0"]);
        install(b.to_str().unwrap(), &opts).expect("install B");
        let c = make_lib_with_deps(
            &base.join("c"),
            "carol",
            "应用",
            "1.0.0",
            &["库@^1.0.0"],
        );
        let result = install(c.to_str().unwrap(), &opts).expect("install C");
        assert_eq!(result.dependencies, vec!["库@^1.0.0".to_string()]);
        assert!(root.join("工具/main.n").is_file());
        assert!(root.join("库/main.n").is_file());
        assert!(root.join("应用/main.n").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    /// 本地依赖缺失时安装失败，并提示先安装依赖。
    #[test]
    fn missing_local_dependency_is_reported() {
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
            &["工具@1.0.0"],
        );
        let err = install(src.to_str().unwrap(), &opts).expect_err("missing dependency");
        assert!(err.contains("未安装"), "{err}");
        assert!(err.contains("工具"), "{err}");
        if !crate::pkg::test_support::deletes_are_virtualized() {
            assert!(!root.join("应用").exists(), "依赖失败时主库必须回滚");
            assert!(
                !temp_leftovers(&root),
                "回滚应清理安装临时目录：{:?}",
                list_entries(&root)
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    /// 覆盖安装后依赖失败：被覆盖的旧目录要还原。
    #[test]
    fn failed_dependency_restores_replaced_package() {
        let base = temp_dir("dep_rollback_upgrade");
        let root = base.join("pkg");
        let opts = InstallOptions {
            root: root.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        let v1 = make_lib_with_deps(&base.join("v1"), "carol", "应用", "1.0.0", &[]);
        install(v1.to_str().unwrap(), &opts).expect("install v1");

        let v2 = make_lib_with_deps(
            &base.join("v2"),
            "carol",
            "应用",
            "2.0.0",
            &["工具@1.0.0"],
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
        if crate::pkg::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证覆盖回滚");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        let ini = fs::read_to_string(root.join("应用/nebula.ini")).unwrap();
        assert!(ini.contains("版本 = 1.0.0"), "旧版本目录应被还原：{ini}");
        assert!(!temp_leftovers(&root), "{:?}", list_entries(&root));
        let _ = fs::remove_dir_all(&base);
    }

    /// 事务里先后落盘的两个库，任意一步失败后都要按顺序撤销。
    #[test]
    fn rollback_removes_all_packages_installed_in_transaction() {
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
            &["缺失工具@1.0.0"],
        );
        let mut txn = InstallTxn::new(&root).expect("txn");
        let mut seen = HashSet::new();
        install_with_deps(a.to_str().unwrap(), &opts, &mut seen, 0, &mut txn).expect("install A");
        assert!(root.join("工具").is_dir());
        let err = install_with_deps(bad.to_str().unwrap(), &opts, &mut seen, 0, &mut txn)
            .expect_err("missing dependency");
        assert!(err.contains("未安装"), "{err}");
        if crate::pkg::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证事务回滚");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        txn.rollback();
        assert!(!root.join("工具").exists(), "先前安装的依赖应撤销");
        assert!(!root.join("应用").exists(), "失败的主库应撤销");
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
            &["工具@2.0.0"],
        );
        let err = install(src.to_str().unwrap(), &opts).expect_err("version mismatch");
        assert!(err.contains("使用 --force 升级"), "{err}");
        assert!(err.contains("v1.0.0"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    /// 删除被依赖的库默认拒绝；--force 才删除。
    #[test]
    fn remove_refuses_when_depended_on() {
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
            &["工具@1.0.0"],
        );
        install(src.to_str().unwrap(), &opts).expect("install dependent");
        let err = remove(&root, "工具", false).expect_err("应拒绝删除被依赖库");
        assert!(err.contains("被以下库依赖"), "{err}");
        assert!(err.contains("应用"), "{err}");
        if crate::pkg::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证 --force 删除");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        remove(&root, "工具", true).expect("force remove");
        assert!(!root.join("工具").exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 依赖声明非法时给出明确错误。
    #[test]
    fn invalid_dependency_declaration_is_reported() {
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
        let base = temp_dir("dep_cycle");
        let root = base.join("pkg");
        for (author, name, dep) in [
            ("alice", "工具", "库@2.0.0"),
            ("bob", "库", "工具@2.0.0"),
        ] {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("nebula.ini"),
                format!(
                    "名称 = {}\n作者 = {}\n版本 = 2.0.0\n地址 = github.com/{}/{}\n依赖 = {}\n",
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
            &["库@2.0.0"],
        );
        install(src.to_str().unwrap(), &opts).expect("cycle install");
        let _ = fs::remove_dir_all(&base);
    }

    /// 暂停等待中写入取消文件：循环必须尽快返回错误，不能一直卡住。
    #[test]
    fn pause_wait_stops_when_cancel_file_appears() {
        let base = temp_dir("pause_cancel");
        let pause = base.join("task.pause");
        let cancel = base.join("task.cancel");
        fs::write(&pause, "1").unwrap();
        let cancel_bg = cancel.clone();
        let pause_bg = pause.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            fs::write(&cancel_bg, "1").unwrap();
            let _ = fs::remove_file(&pause_bg);
        });
        let started = std::time::Instant::now();
        let result = wait_pause_paths(Some(pause), Some(cancel));
        assert_eq!(result, Err("已取消".to_string()));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "取消后暂停等待没有及时返回"
        );
        worker.join().unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    /// 暂停文件被删除且没有取消文件：循环正常返回，继续下载。
    #[test]
    fn pause_wait_resumes_after_pause_file_removed() {
        let base = temp_dir("pause_resume");
        let pause = base.join("task.pause");
        fs::write(&pause, "1").unwrap();
        let pause_bg = pause.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let _ = fs::remove_file(&pause_bg);
        });
        let result = wait_pause_paths(Some(pause), Some(base.join("task.cancel")));
        assert_eq!(result, Ok(()));
        worker.join().unwrap();
        let _ = fs::remove_dir_all(&base);
    }
}
