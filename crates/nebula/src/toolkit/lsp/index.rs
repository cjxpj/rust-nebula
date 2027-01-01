//! LSP 工作区符号索引。
//!
//! 从启动词库（`start.n` / `start/main.n`）沿 `$引入` 收集整棵库依赖树，再合并
//! 当前文件所属库，生成「名字 → 文件/行」索引；结果缓存到 `<工作区根>/.nebula/index.json`，
//! 文件修改时间不变时直接复用，避免每次 Ctrl+点击都递归扫描目录。

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const CACHE_VERSION: i64 = 4;
const MAX_FILES: usize = 5000;
const MAX_DEPTH: usize = 6;

/// 一条词条定义。
pub(crate) struct IndexEntry {
    pub file: PathBuf,
    pub line: usize,
    pub name: String,
    pub display: String,
    pub category: String,
    pub class: String,
}

/// 索引时记录的源文件状态：mtime（毫秒）+ 字节数。
pub(crate) struct FileStamp {
    pub path: PathBuf,
    pub mtime: u64,
    pub size: u64,
}

/// 一棵从启动词库展开的符号索引。
pub(crate) struct LspIndex {
    pub root: PathBuf,
    /// 参与索引的库根（用于判断当前文件库是否已在索引里）。
    pub libs: Vec<PathBuf>,
    pub entries: Vec<IndexEntry>,
    pub files: Vec<FileStamp>,
}

impl LspIndex {
    /// 按名字查找定义；优先同一库（`prefer` 库根下的文件）。
    /// 找不到时按类命名空间名落到该类的成员声明（如点击 `数据库` 找 `[函数:数据库]new`）。
    pub fn lookup(&self, name: &str, prefer: &Path) -> Option<&IndexEntry> {
        let pick = |pred: &dyn Fn(&IndexEntry) -> bool| -> Option<&IndexEntry> {
            let mut fallback = None;
            for entry in &self.entries {
                if !pred(entry) {
                    continue;
                }
                if entry.file.starts_with(prefer) {
                    return Some(entry);
                }
                if fallback.is_none() {
                    fallback = Some(entry);
                }
            }
            fallback
        };
        pick(&|e| e.name == name || e.display == name)
            .or_else(|| pick(&|e| !e.class.is_empty() && e.class == name && e.category != "注册"))
            .or_else(|| pick(&|e| !e.class.is_empty() && e.class == name))
    }
}

/// 构建索引：启动词库依赖树 + 当前文件库。
pub(crate) fn build(root: &Path, extra_lib: &Path) -> LspIndex {
    let root = normalize(root);
    let start = find_start(&root);
    let pkgs = pkg_roots(&root, start.as_deref());

    let mut libs: Vec<PathBuf> = Vec::new();
    let mut queue: Vec<PathBuf> = Vec::new();
    if let Some(start_file) = start.as_deref() {
        if let Some(dir) = start_file.parent() {
            push_lib(&mut libs, &mut queue, dir);
            // 启动目录里的其它 .n（路由 / 终端）与启动词库同属一个词库。
            let mut local = BTreeSet::new();
            collect_dic_files(dir, &mut local, 0);
            for file in &local {
                add_import_dirs(file, &pkgs, &mut queue);
            }
        }
    }
    let extra = normalize(extra_lib);
    let extra_lib = lib_root_from(&extra);
    push_lib(&mut libs, &mut queue, &extra_lib);

    let mut files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = queue.pop() {
        let dir = normalize(&dir);
        if !seen_dirs.insert(dir.clone()) {
            continue;
        }
        // 单文件引入：只收这一个文件，不扫描父目录，避免把同目录的无关词库带进来。
        if dir.is_file() {
            files.insert(dir.clone());
            add_import_dirs(&dir, &pkgs, &mut queue);
            continue;
        }
        // 图上展开的每个库都记进 libs，打开其中任一文件时可直接复用缓存。
        if !libs.iter().any(|l| same_path(l, &dir)) {
            libs.push(dir.clone());
        }
        let mut local = BTreeSet::new();
        collect_dic_files(&dir, &mut local, 0);
        for file in &local {
            files.insert(file.clone());
            add_import_dirs(file, &pkgs, &mut queue);
        }
    }

    let mut entries = Vec::new();
    let mut stamps = Vec::new();
    for file in &files {
        let Some(meta) = file_stamp(file) else {
            continue;
        };
        stamps.push(FileStamp {
            path: file.clone(),
            mtime: meta.0,
            size: meta.1,
        });
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        collect_file_entries(file, &text, &mut entries);
    }
    sort_entries(&mut entries);

    LspIndex {
        root,
        libs,
        entries,
        files: stamps,
    }
}

/// 只更新单个文件的条目与时间戳（保存 / 打开时用），不重新扫描启动词库。
///
/// 返回 `true` 表示内存索引已变化、需要写回缓存；文件不属于已索引的库时
/// 返回 `false`，交给后续 `build` 补全。
pub(crate) fn refresh_file(index: &mut LspIndex, path: &Path, text: Option<&str>) -> bool {
    let path = normalize(path);
    let Some(dir) = path.parent() else {
        return false;
    };
    let lib = lib_root_from(dir);
    if !index.libs.iter().any(|l| same_path(l, &lib)) {
        return false;
    }
    index.entries.retain(|e| !same_path(&e.file, &path));
    index.files.retain(|f| !same_path(&f.path, &path));
    let content = match text {
        Some(text) => Some(text.to_string()),
        None => std::fs::read_to_string(&path).ok(),
    };
    let Some(content) = content else {
        // 文件已删除：条目与时间戳一并移除。
        return true;
    };
    if let Some((mtime, size)) = file_stamp(&path) {
        index.files.push(FileStamp {
            path: path.clone(),
            mtime,
            size,
        });
    }
    collect_file_entries(&path, &content, &mut index.entries);
    sort_entries(&mut index.entries);
    true
}

/// 扫描单个文件的词条定义，写入索引：
/// 普通词条按 `类.名` / 名称记录；`//@注册` / `//@注入` 额外记录一条索引名 / 别名条目，
/// 指向紧邻的函数定义行，供 Ctrl+点击注册名跳转。
fn collect_file_entries(path: &Path, text: &str, entries: &mut Vec<IndexEntry>) {
    let mut pending_reg: Option<(String, String)> = None;
    for (line, raw) in text.lines().enumerate() {
        let t = raw.trim();
        let spec = ["//@注册", "//@注入", "//注入"].iter().find_map(|p| {
            t.strip_prefix(p)
                .filter(|r| r.is_empty() || r.starts_with([' ', '\t']))
                .map(|r| r.trim())
        });
        if let Some(spec) = spec {
            let mut parts = spec.split_whitespace();
            let target = parts.next().unwrap_or("").to_string();
            let alias = match (parts.next(), parts.next(), parts.next()) {
                (Some("别名"), Some(n), None) => Some(n.to_string()),
                _ => None,
            };
            let index =
                alias.unwrap_or_else(|| target.rsplit('.').next().unwrap_or(&target).to_string());
            pending_reg = Some((index, target));
            continue;
        }
        let Some(head) = crate::lang::syntax::parse_entry_head(raw) else {
            if !t.is_empty() && !t.starts_with("//") {
                pending_reg = None;
            }
            continue;
        };
        if let Some((index, target)) = pending_reg.take() {
            if !index.is_empty() {
                entries.push(IndexEntry {
                    file: path.to_path_buf(),
                    line,
                    name: index.clone(),
                    display: index,
                    category: "注册".to_string(),
                    class: target,
                });
            }
        }
        for name in crate::lang::syntax::entry_names(&head) {
            let display = if head.class.is_empty() {
                name.to_string()
            } else {
                format!("{}.{}", head.class, name)
            };
            entries.push(IndexEntry {
                file: path.to_path_buf(),
                line,
                name: name.to_string(),
                display,
                category: head.category.clone(),
                class: head.class.clone(),
            });
        }
    }
}

fn sort_entries(entries: &mut [IndexEntry]) {
    entries.sort_by(|a, b| {
        (a.file.as_path(), a.line, a.name.as_str()).cmp(&(
            b.file.as_path(),
            b.line,
            b.name.as_str(),
        ))
    });
}

/// 工作区是不是 Nebula 项目：只有项目才建索引、写 `.nebula/`。
///
/// 判定只看磁盘上的项目标记，不扫描源码内容：`nebula.toml` / `nebula.ini` / `nebula.lock` /
/// 启动词库（`start.n` 或 `start/main.n`）/ 含库清单的 `pkg/`。
pub(crate) fn is_nebula_project(root: &Path) -> bool {
    if root.join("nebula.toml").is_file()
        || root.join("nebula.ini").is_file()
        || root.join("nebula.lock").is_file()
    {
        return true;
    }
    if root.join("start.n").is_file() || root.join("start").join("main.n").is_file() {
        return true;
    }
    if pkg_has_library(&root.join("pkg")) {
        return true;
    }
    // 本仓库自身：词库在内置资源目录 `crates/nebula-launcher/assets/pkg/`。
    root.join("crates/nebula-launcher/assets/pkg").is_dir()
}

/// `pkg/` 下至少有一个库（含清单或成员 .n 的目录）。
fn pkg_has_library(pkg: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(pkg) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && (path.join("nebula.ini").is_file()
                || path.join("nebula.toml").is_file()
                || crate::runtime::dict::imports::is_package_dir(&path.to_string_lossy()))
        {
            return true;
        }
    }
    false
}

/// 缓存文件路径：`<工作区根>/.nebula/index.json`。
pub(crate) fn cache_path(root: &Path) -> PathBuf {
    root.join(".nebula").join("index.json")
}

/// 读取缓存；文件不存在、版本不符或当前库不在索引里时返回 `None`。
///
/// 这里**不做**全量文件状态校验：保存 / 打开走增量更新，跳转时只校验当前文件，
/// 只有缓存缺失时才从启动词库重建。
pub(crate) fn load(root: &Path, extra_lib: &Path) -> Option<LspIndex> {
    let root = normalize(root);
    let text = std::fs::read_to_string(cache_path(&root)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if value.get("version").and_then(Value::as_i64) != Some(CACHE_VERSION) {
        return None;
    }
    let resolve = |s: &str| -> PathBuf {
        let p = PathBuf::from(s.replace('/', std::path::MAIN_SEPARATOR_STR));
        if p.is_absolute() {
            p
        } else {
            root.join(p)
        }
    };
    let mut files = Vec::new();
    for item in value.get("files")?.as_array()? {
        let rel = item.get("path")?.as_str()?;
        let path = resolve(rel);
        let mtime = item.get("mtime")?.as_u64()?;
        let size = item.get("size")?.as_u64()?;
        files.push(FileStamp { path, mtime, size });
    }
    let extra = lib_root_from(&normalize(extra_lib));
    let libs: Vec<PathBuf> = value
        .get("libs")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(&resolve)
        .collect();
    if !libs.iter().any(|lib| same_path(lib, &extra)) {
        return None;
    }
    let entries = value
        .get("entries")?
        .as_array()?
        .iter()
        .filter_map(|item| {
            Some(IndexEntry {
                file: resolve(item.get("file")?.as_str()?),
                line: item.get("line")?.as_u64()? as usize,
                name: item.get("name")?.as_str()?.to_string(),
                display: item.get("display")?.as_str()?.to_string(),
                category: item.get("category")?.as_str()?.to_string(),
                class: item.get("class")?.as_str()?.to_string(),
            })
        })
        .collect();
    Some(LspIndex {
        root,
        libs,
        entries,
        files,
    })
}

/// 写缓存；目录不可写等失败静默忽略（索引仍可内存使用）。
///
/// 先写同目录临时文件再 `rename`：进程在写入途中退出时不会留下半个 JSON，
/// 旧缓存要么完整保留、要么被完整替换。
pub(crate) fn save(index: &LspIndex) {
    let path = cache_path(&index.root);
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let rel = |p: &Path| {
        p.strip_prefix(&index.root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    // 多根工作区索引可能包含工作区外的库文件：此时 rel 保留绝对路径，读取侧按绝对路径还原。
    let value = json!({
        "version": CACHE_VERSION,
        "libs": index.libs.iter().map(|p| rel(p)).collect::<Vec<_>>(),
        "files": index
            .files
            .iter()
            .map(|f| json!({"path": rel(&f.path), "mtime": f.mtime, "size": f.size}))
            .collect::<Vec<_>>(),
        "entries": index
            .entries
            .iter()
            .map(|e| json!({
                "file": rel(&e.file),
                "line": e.line,
                "name": e.name,
                "display": e.display,
                "category": e.category,
                "class": e.class,
            }))
            .collect::<Vec<_>>(),
    });
    let Ok(text) = serde_json::to_string(&value) else {
        return;
    };
    let tmp = dir.join(format!(".index.json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// 递归收集目录下的 `.n` / `.wn`（跳过 target / .git / node_modules）。
pub(crate) fn collect_dic_files(dir: &Path, out: &mut BTreeSet<PathBuf>, depth: usize) {
    if depth > MAX_DEPTH || out.len() > MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() > MAX_FILES {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if matches!(
                    name,
                    "target" | ".git" | "node_modules" | ".vscode" | ".nebula"
                ) {
                    continue;
                }
            }
            collect_dic_files(&path, out, depth + 1);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("n") || ext.eq_ignore_ascii_case("wn"))
        {
            out.insert(path);
        }
    }
}

/// 当前文件的库根：向上找最近的 `nebula.toml` / `nebula.ini`；没有则用文件目录。
pub(crate) fn lib_root_from(dir: &Path) -> PathBuf {
    let mut cur = Some(dir);
    let mut depth = 0;
    while let Some(d) = cur {
        if d.join("nebula.toml").is_file() || d.join("nebula.ini").is_file() {
            return d.to_path_buf();
        }
        cur = d.parent();
        depth += 1;
        if depth > 16 {
            break;
        }
    }
    dir.to_path_buf()
}

fn find_start(root: &Path) -> Option<PathBuf> {
    for rel in [
        "start.n",
        "start/main.n",
        "crates/nebula-launcher/assets/start/main.n",
    ] {
        let path = root.join(rel);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn pkg_roots(root: &Path, start: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    // 库根目录名与运行时保持一致（`layout::LIBRARY_DIR_NAMES`：pkg + cloud-pkg），
    // 否则 `$引入 某云端库$` 在预检里解析不到源码树，和运行时的结论对不上。
    let mut push_bases = |base: &Path| {
        for name in crate::base::paths::LIBRARY_DIR_NAMES {
            let pkg = base.join(name);
            if pkg.is_dir() {
                out.push(pkg);
            }
        }
    };
    if let Some(dir) = start.and_then(Path::parent) {
        push_bases(dir);
        if let Some(parent) = dir.parent() {
            push_bases(parent);
        }
    }
    push_bases(root);
    // 引擎自带库的源码位置（随启动器打包，不在运行目录下）。
    let bundled = root.join("crates/nebula-launcher/assets/pkg");
    if bundled.is_dir() {
        out.push(bundled);
    }
    out.dedup();
    out
}

fn push_lib(libs: &mut Vec<PathBuf>, queue: &mut Vec<PathBuf>, dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    let dir = normalize(dir);
    if !libs.iter().any(|l| same_path(l, &dir)) {
        libs.push(dir.clone());
    }
    queue.push(dir);
}

/// 解析一个文件里的 `$引入 目标$`，把命中的库 / 子包目录加入队列。
fn add_import_dirs(file: &Path, pkgs: &[PathBuf], queue: &mut Vec<PathBuf>) {
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    let Some(dir) = file.parent() else {
        return;
    };
    let lib = lib_root_from(dir);
    for raw in text.lines() {
        let Some((_alias, target)) = crate::lang::syntax::parse_import_line(raw.trim()) else {
            continue;
        };
        if let Some(found) = resolve_target(dir, &lib, &target, pkgs) {
            queue.push(found);
        }
    }
}

fn resolve_target(dir: &Path, lib: &Path, target: &str, pkgs: &[PathBuf]) -> Option<PathBuf> {
    // 版本约束只影响运行时锁校验；解析本地目录时先去掉 `@约束`。
    let stripped = crate::runtime::dict::imports::strip_version_constraint(target.trim());
    let target = stripped.trim();
    if target.is_empty() {
        return None;
    }
    let rel = target.replace('\\', "/");
    if let Some(rest) = rel.strip_prefix("@/") {
        let rest = rest.trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            return None;
        }
        let path = lib.join(rest);
        if crate::runtime::dict::imports::is_package_dir(&path.to_string_lossy()) {
            return Some(path);
        }
        let file = lib.join(format!("{rest}.n"));
        return file.is_file().then_some(lib.to_path_buf());
    }
    let rel = rel.trim_start_matches("./").trim_matches('/');
    if rel.is_empty() || rel.starts_with('@') {
        return None;
    }
    if let Some(found) = resolve_extra_library_target(rel) {
        return Some(found);
    }
    // 完整地址：经最近的 nebula.lock 映射到本地库目录。
    if let Some(found) = resolve_locked_address(dir, rel, pkgs) {
        return Some(found);
    }
    let mut names = vec![rel.to_string()];
    if let Some(last) = rel.rsplit('/').next() {
        if !last.is_empty() && last != rel {
            names.push(last.to_string());
        }
    }
    for base in pkgs {
        for name in &names {
            let path = base.join(name);
            if path.is_file() {
                return Some(path);
            }
            if !crate::runtime::dict::imports::is_package_dir(&path.to_string_lossy()) {
                continue;
            }
            let first = name.split('/').find(|s| !s.is_empty()).unwrap_or(name);
            if !name.contains('/') {
                // 顶层库目录必须带 nebula.ini，普通目录不当库。
                if !path.join(crate::base::paths::PKG_MANIFEST_FILE).is_file() {
                    continue;
                }
            } else if !crate::runtime::dict::imports::is_package_dir(
                &base.join(first).to_string_lossy(),
            ) {
                // 多段路径的第一段必须也是库，避免普通目录被误当子包。
                continue;
            }
            return Some(path);
        }
    }
    let _ = dir;
    None
}

/// 完整地址引入：从文件目录向上找 `nebula.lock`，按 `address` 映射到本地库目录。
fn resolve_locked_address(dir: &Path, rel: &str, pkgs: &[PathBuf]) -> Option<PathBuf> {
    let first = rel.split('/').next().unwrap_or("");
    if !first.contains('.') || first.contains(':') {
        return None;
    }
    let mut cur = Some(dir);
    let mut depth = 0;
    while let Some(d) = cur {
        for lock_path in [d.join("nebula.lock"), d.join("pkg").join("nebula.lock")] {
            let Ok(text) = std::fs::read_to_string(&lock_path) else {
                continue;
            };
            let Ok(lock) = crate::runtime::dict::imports::ProjectLock::parse(&text) else {
                continue;
            };
            let Some((key, pkg)) = lock.find_by_address(rel) else {
                continue;
            };
            let mut cands: Vec<PathBuf> = Vec::new();
            if !pkg.path.trim().is_empty() {
                if let Some(lock_dir) = lock_path.parent() {
                    cands.push(lock_dir.join(pkg.path.trim()));
                }
            }
            for base in pkgs {
                cands.push(base.join(key.as_str()));
            }
            for c in cands {
                if crate::runtime::dict::imports::is_package_dir(&c.to_string_lossy()) {
                    return Some(c);
                }
            }
        }
        cur = d.parent();
        depth += 1;
        if depth > 8 {
            break;
        }
    }
    None
}

/// 读取项目根的 `nebula.toml` 与 `nebula.lock`，给出缺失依赖 / 版本不满足诊断（LSP 用）。
#[allow(dead_code)]
pub(crate) fn project_dependency_diagnostics(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let manifest_path = root.join("nebula.toml");
    let Ok(text) = std::fs::read_to_string(&manifest_path) else {
        return out;
    };
    let Ok(manifest) = crate::runtime::dict::imports::parse_toml_manifest(&text) else {
        return out;
    };
    let lock_path = root.join("nebula.lock");
    let lock = match std::fs::read_to_string(&lock_path) {
        Ok(t) => match crate::runtime::dict::imports::ProjectLock::parse(&t) {
            Ok(l) => Some(l),
            Err(e) => {
                out.push(format!("nebula.lock 无法解析：{e}；请运行 np lock"));
                None
            }
        },
        Err(_) => None,
    };
    for (name, decl) in &manifest.deps {
        let requires_lock = decl
            .address
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
            || decl
                .path
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
        if !requires_lock {
            continue;
        }
        let Some(lock) = lock.as_ref() else {
            out.push(format!(
                "依赖「{name}」缺少 nebula.lock：请运行 np lock 或 np install"
            ));
            continue;
        };
        let locked = lock.packages.get(name).or_else(|| {
            decl.address
                .as_deref()
                .and_then(|a| lock.find_by_address(a).map(|(_, p)| p))
        });
        let Some(pkg) = locked else {
            out.push(format!(
                "依赖「{name}」未写入 nebula.lock：请运行 np install（或 np lock）"
            ));
            continue;
        };
        if let Ok(req) = crate::runtime::dict::imports::VersionReq::parse(&decl.version) {
            if !req.matches(&pkg.version) {
                out.push(format!(
                    "依赖「{name}」要求 {}，锁中版本 {} 不满足：请运行 np update 或 np install",
                    req.display(),
                    pkg.version
                ));
            }
        }
    }
    out
}

/// 多根工作区 / 多工作目录：按库名在额外工作目录里解析 `$引入 库名[/子包]$`。
pub(crate) fn resolve_extra_library_target(target: &str) -> Option<PathBuf> {
    let rel = target.trim().replace('\\', "/");
    let rel = rel.trim_start_matches("./").trim_matches('/');
    if rel.is_empty() || rel.starts_with('@') {
        return None;
    }
    let mut segs = rel.split('/').filter(|s| !s.is_empty());
    let first = segs.next()?;
    let lib_dir = crate::base::paths::extra_library_dir(first)?;
    let rest: Vec<&str> = segs.collect();
    if rest.is_empty() {
        return crate::runtime::dict::imports::is_package_dir(&lib_dir.to_string_lossy())
            .then_some(lib_dir);
    }
    let path = lib_dir.join(rest.join("/"));
    crate::runtime::dict::imports::is_package_dir(&path.to_string_lossy()).then_some(path)
}

/// 单个文件是否仍与索引记录一致（增量校验用，只 stat 一个文件）。
pub(crate) fn file_matches(path: &Path, mtime: u64, size: u64) -> bool {
    file_stamp(path) == Some((mtime, size))
}

fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    Some((mtime, meta.len()))
}

/// 从启动词库出发，沿 `$引入` 收集整棵依赖树的词库文件，并带上自动引入的 `lib/`
/// （运行时目录与仓库内的引擎库）。供 `nebula lint` 全量预检使用。
pub(crate) fn dependency_files(root: &Path) -> Vec<PathBuf> {
    let root = normalize(root);
    let start = find_start(&root);
    let pkgs = pkg_roots(&root, start.as_deref());

    let mut files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: Vec<PathBuf> = Vec::new();
    if let Some(start_file) = start.as_deref() {
        if let Some(dir) = start_file.parent() {
            queue.push(dir.to_path_buf());
        }
    }
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = queue.pop() {
        let dir = normalize(&dir);
        if !seen_dirs.insert(dir.clone()) || seen_dirs.len() > MAX_FILES {
            continue;
        }
        // 单文件引入只收该文件本身，不展开父目录里的兄弟词库。
        if dir.is_file() {
            files.insert(dir.clone());
            add_import_dirs(&dir, &pkgs, &mut queue);
            continue;
        }
        let mut local = BTreeSet::new();
        collect_dic_files(&dir, &mut local, 0);
        for file in &local {
            files.insert(file.clone());
            add_import_dirs(file, &pkgs, &mut queue);
        }
    }
    for rel in ["lib", "crates/nebula/assets/lib"] {
        let dir = root.join(rel);
        if dir.is_dir() {
            collect_dic_files(&dir, &mut files, 0);
        }
    }
    files.into_iter().collect()
}

fn normalize(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    normalize(a) == normalize(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_lsp_index_{}_{}_{}",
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

    /// 项目根识别：只有 `nebula.toml`（没有 ini / lock）也算 Nebula 项目。
    #[test]
    fn recognizes_project_by_toml_manifest() {
        let dir = temp_dir("toml_root");
        assert!(!is_nebula_project(&dir));
        std::fs::write(dir.join("nebula.toml"), "[package]\nname = \"x\"\n").unwrap();
        assert!(is_nebula_project(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 项目依赖诊断：缺少锁、版本不满足给出明确提示。
    #[test]
    fn reports_missing_lock_and_unsatisfied_versions() {
        let dir = temp_dir("dep_diag");
        std::fs::write(
            dir.join("nebula.toml"),
            "[package]\nname = \"订单\"\nversion = \"0.1.0\"\nkind = \"app\"\n\n[dependencies]\n\"工具\" = { version = \"^2.0\", address = \"github.com/acme/tools/工具\" }\n",
        )
        .unwrap();
        let issues = project_dependency_diagnostics(&dir);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("缺少 nebula.lock"), "{issues:?}");

        std::fs::write(
            dir.join("nebula.lock"),
            "version = 1\n\n[packages.\"工具\"]\nversion = \"1.9.0\"\nsource = \"git\"\naddress = \"github.com/acme/tools/工具\"\nchecksum = \"sha256:x\"\ndependencies = []\npath = \"pkg/工具\"\n",
        )
        .unwrap();
        let issues = project_dependency_diagnostics(&dir);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("不满足"), "{issues:?}");

        std::fs::write(
            dir.join("nebula.lock"),
            "version = 1\n\n[packages.\"工具\"]\nversion = \"2.1.0\"\nsource = \"git\"\naddress = \"github.com/acme/tools/工具\"\nchecksum = \"sha256:x\"\ndependencies = []\npath = \"pkg/工具\"\n",
        )
        .unwrap();
        assert!(project_dependency_diagnostics(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
