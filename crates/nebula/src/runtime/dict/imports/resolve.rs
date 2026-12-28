use super::*;

pub(super) struct DicFileContent {
    pub(super) lines: Vec<String>,
    pub(super) raw: Vec<u8>,
    pub(super) encrypted: bool,
}

/// 读取词库文件内容：单行密文则整块解密后重新切分。
pub(super) fn read_dic_file_content(file_path: &str) -> Result<DicFileContent> {
    check_import_file_size(file_path)?;
    let data = read_app_bytes(file_path)
        .ok_or_else(|| EngineError::new(format!("词库文件读取失败：{}", file_path)))?;
    let mut lines = crate::base::util::split_lines(&data);
    let mut raw = data;
    let mut encrypted = false;
    if lines.len() == 1 {
        let key = dic_key();
        if let Ok(plain) = decrypt_dic(&crate::base::util::remove_comments(&lines[0]), &key) {
            lines = plain.split('\n').map(|s| s.to_string()).collect();
            raw = plain.into_bytes();
            encrypted = true;
        }
    }
    Ok(DicFileContent {
        lines,
        raw,
        encrypted,
    })
}

/// 目录引入的入口文件：只认 main.n。
pub(super) fn dir_entry_file(dir: &str) -> Option<String> {
    let p = path_join(dir, "main.n");
    if app_file_exists(&p) {
        Some(p)
    } else {
        None
    }
}

/// 库入口文件所属的库根目录（`pkg/库名/main.n` → `pkg/库名`）。
pub(super) fn entry_parent(entry: &str) -> String {
    entry
        .rsplit_once(['/', '\\'])
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

/// 目录是否为库根：存在入口 main.n。
pub(super) fn lib_dir_here(dir: &str) -> bool {
    app_file_exists(&path_join(dir, "main.n"))
}

/// 文件是否为包入口 main.n。
pub(super) fn file_name_is_main(path: &str) -> bool {
    path.rsplit_once(['/', '\\'])
        .map(|(_, n)| n.eq_ignore_ascii_case("main.n"))
        .unwrap_or(false)
}

/// 目录是否按「词库包」整体编译：含 main.n，且是库根（有 nebula.ini）或库内子包目录（无 nebula.ini）。
/// 库根与子包都按包语义合并同目录全部顶层 .n；`_` / `.` 开头的文件是独立执行入口，不参与合并。
pub fn is_package_dir(dir: &str) -> bool {
    let base = dir.rsplit(['/', '\\']).next().unwrap_or(dir);
    let parent = entry_parent(dir);
    let is_lib_root = |d: &str| {
        app_file_exists(&path_join(d, "nebula.ini")) || app_file_exists(&path_join(d, "nebula.toml"))
    };
    let under_library = !parent.is_empty() && is_lib_root(&parent);
    // 库内 `_` / `.` 开头目录（如 `_测试`）是私有辅助，不作子包；pkg 根下名为 `_xxx` 的库仍正常识别。
    if base.starts_with('.') || (base.starts_with('_') && under_library) {
        return false;
    }
    if !lib_dir_here(dir) {
        return false;
    }
    if is_lib_root(dir) {
        return true;
    }
    under_library
}

/// 包目录下参与合并的顶层 .n：跳过 `.` / `_` 开头的文件，main.n 排最前。
pub(crate) fn package_entry_files(dir: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let Ok(rd) = fs::read_dir(import_target_abs(dir)) else {
        return Vec::new();
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.to_ascii_lowercase().ends_with(".n") {
            continue;
        }
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        names.push(name);
    }
    names.sort_by(|a, b| {
        let am = a.eq_ignore_ascii_case("main.n");
        let bm = b.eq_ignore_ascii_case("main.n");
        bm.cmp(&am)
            .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
    });
    names.into_iter().map(|n| path_join(dir, &n)).collect()
}

/// 给定入口文件是 main.n 且所在目录为词库包时，返回该目录；否则 None。
pub fn package_main_dir(path: &str) -> Option<String> {
    let dir = entry_parent(path);
    let name = path
        .rsplit_once(['/', '\\'])
        .map(|(_, n)| n)
        .unwrap_or(path);
    if !name.eq_ignore_ascii_case("main.n") || !is_package_dir(&dir) {
        return None;
    }
    Some(dir)
}

/// 词库包指纹的目录签名记忆：成员文件名 / 大小 / 修改时间都不变时复用上次结果。
pub(super) static PACKAGE_HASH_MEMO: LazyLock<
    Mutex<HashMap<String, (Vec<(String, u64, Option<std::time::SystemTime>)>, String)>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// 词库包的内容指纹：main.n 与同目录其余顶层 .n 的哈希拼接，供编译缓存判定过期。
pub fn package_hash(path: &str) -> Option<String> {
    let dir = package_main_dir(path)?;
    let files = package_entry_files(&dir);
    // 先取成员签名：文件都没动时直接复用整包指纹，避免逐文件读盘哈希。
    let mut sig = Vec::with_capacity(files.len());
    for f in &files {
        let meta = fs::metadata(import_target_abs(f)).ok()?;
        sig.push((f.clone(), meta.len(), meta.modified().ok()));
    }
    {
        let g = PACKAGE_HASH_MEMO.lock().unwrap();
        if let Some((s, h)) = g.get(&dir) {
            if *s == sig {
                return Some(h.clone());
            }
        }
    }
    let mut acc = String::new();
    for f in &files {
        acc.push_str(&memoized_file_hash(f)?.0);
        acc.push('|');
    }
    let hash = dic_hash(&acc);
    let mut g = PACKAGE_HASH_MEMO.lock().unwrap();
    if g.len() >= FILE_HASH_MEMO_MAX {
        g.clear();
    }
    g.insert(dir, (sig, hash.clone()));
    Some(hash)
}

/// 把 main.n 所在目录按词库包整体编译（包语义）。
pub fn build_package_from_main(main_path: &str) -> Result<BuildValue> {
    let dir = import_target_abs(&entry_parent(main_path));
    build_dic_from_dir(&dir)
}

/// 当前词库文件所属库根（虚拟路径，如 `pkg/管理面板` / `cloud-pkg/管理面板`）；
/// 文件不在含 main.n 的库里时返回 None。`@/` 引入与路径读写都以它为基准。
pub(crate) fn lib_root_of(dic_path: &str) -> Option<String> {
    let abs = normalize_abs(&import_target_abs(dic_path));
    for (root, dir_name) in [
        (crate::base::paths::pkg_root(), crate::base::paths::PACKAGE_DIR_NAME),
        (
            crate::base::paths::cloud_pkg_root(),
            crate::base::paths::CLOUD_PACKAGE_DIR_NAME,
        ),
    ] {
        let Some(owner) = owner_from_root(&root, &abs) else {
            continue;
        };
        let cand = path_join(dir_name, &owner);
        if lib_dir_here(&cand) || crate::runtime::dict::compiled::is_compiled_library(&owner) {
            return Some(cand);
        }
    }
    // 独立库目录（多根工作区里的单独库仓库）：向上找同时含 nebula.ini 与 main.n 的目录。
    for extra in crate::base::paths::extra_library_roots() {
        if !is_within(&extra, &abs) {
            continue;
        }
        let mut cur = abs.parent().map(|p| p.to_path_buf());
        while let Some(d) = cur {
            if (d.join("nebula.ini").is_file() || d.join("nebula.toml").is_file())
                && d.join("main.n").is_file()
            {
                return Some(to_slash(&normalize_abs(&d).to_string_lossy()));
            }
            if !is_within(&extra, &d) {
                break;
            }
            if d == extra {
                break;
            }
            cur = d.parent().map(|p| p.to_path_buf());
        }
    }
    None
}

/// 库目标形态：只有 1 段平铺库名；含 `/` 的目标按「库/子包」或文件解析，返回 None。
/// 纯名字，不含扩展名 / 通配 / 相对前缀。
pub(crate) fn lib_target_name(target: &str) -> Option<String> {
    let t = target.trim();
    if t.is_empty()
        || t.starts_with('@')
        || t.starts_with('.')
        || t.starts_with('/')
        || t.starts_with("pkg/")
        || t.contains('\\')
        || t.contains('*')
        || t.ends_with(".n")
    {
        return None;
    }
    let t = to_slash(t);
    let segs: Vec<&str> = t.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() != 1 {
        return None;
    }
    Some(segs[0].to_string())
}

/// 解析 `@/` 引入目标：相对当前词库所属库根（不在库内时相对当前词库目录），
/// 目标必须是含 main.n 的子库目录。
pub(super) fn resolve_at_import(
    dic_path: &str,
    private_rel: &str,
    target: &str,
) -> Result<(String, String)> {
    let rest = target
        .trim()
        .strip_prefix("@/")
        .unwrap_or("")
        .trim_start_matches(['/', '\\']);
    if rest.is_empty() {
        return Err(EngineError::new(format!(
            "引入目标为空（@/ 后需写库内子库路径）：{}",
            target
        )));
    }
    let base = if let Some(root) = lib_root_of(dic_path) {
        path_join(&root, rest)
    } else {
        resolve_import_path(dic_path, rest, private_rel)
    };
    if let Some(entry) = dir_entry_file(&base) {
        return Ok((base, entry));
    }
    // 库根散装词库（如 `@/公共` → `<库根>/公共.n`）：库内显式引入同一份命名空间。
    let file = format!("{base}.n");
    if app_file_exists(&file) {
        return Ok((entry_parent(&file), file));
    }
    if import_target_abs(&base).is_dir() {
        return Err(EngineError::new(format!(
            "目录引入缺少入口词库（main.n）：{}",
            target
        )));
    }
    Err(EngineError::new(format!(
        "库不存在（@/ 相对当前库根，须为含 main.n 的目录）：{}",
        target
    )))
}

/// 解析普通引入目标：只在 `<程序目录>/pkg/` 下按平铺库解析（静态检查期回退 `cloud-pkg/`）。
/// 返回 (库名/路径, 入口文件, 是否全局 pkg 库)。
pub(super) fn resolve_pkg_library(target: &str) -> Result<(String, String, bool)> {
    let t = to_slash(target.trim());
    let t = t.trim_start_matches("./").trim_matches('/');
    if t.is_empty() {
        return Err(EngineError::new(format!("引入目标为空：{}", target)));
    }
    if t.starts_with('@') {
        return Err(EngineError::new(format!(
            "不支持的引入目标（库内子库请用 @/ 前缀）：{}",
            target
        )));
    }
    let segs: Vec<&str> = t.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Err(EngineError::new(format!("引入目标为空：{}", target)));
    }
    for (prefix, is_pkg) in [
        (crate::base::paths::PACKAGE_DIR_NAME, true),
        (crate::base::paths::CLOUD_PACKAGE_DIR_NAME, false),
    ] {
        let base = path_join(prefix, t);
        if segs.len() == 1 {
            if import_target_abs(&base).is_dir() {
                return match dir_entry_file(&base) {
                    Some(entry) => {
                        if is_pkg {
                            crate::runtime::dict::pkg_index::ensure_imported_library_indexed(
                                &t,
                                &crate::base::paths::lib_dir(&t),
                            );
                        }
                        Ok((t.to_string(), entry, is_pkg))
                    }
                    None => Err(EngineError::new(format!(
                        "库缺少入口词库（main.n）：{}",
                        target
                    ))),
                };
            }
        } else {
            // 第一段必须是真实存在的平铺库目录，避免把任意目录当成库子包。
            if !lib_dir_here(&path_join(prefix, segs[0])) {
                continue;
            }
            if let Some(entry) = dir_entry_file(&base) {
                if is_pkg {
                    crate::runtime::dict::pkg_index::ensure_imported_library_indexed(
                        segs[0],
                        &crate::base::paths::lib_dir(segs[0]),
                    );
                }
                return Ok((t.to_string(), entry, false));
            }
            return Err(EngineError::new(format!(
                "目录引入缺少入口词库（main.n）：{}",
                target
            )));
        }
    }
    // 多根工作区 / 多工作目录：额外工作目录里登记的独立库（已按名称缓存，不反复扫描）。
    if let Some(lib_dir) = crate::base::paths::extra_library_dir(segs[0]) {
        let rel = segs[1..].join("/");
        if rel.is_empty() {
            if lib_dir.join("main.n").is_file() {
                let entry = lib_dir.join("main.n");
                return Ok((
                    t.to_string(),
                    to_slash(&normalize_abs(&entry).to_string_lossy()),
                    true,
                ));
            }
        } else {
            let entry = lib_dir.join(&rel).join("main.n");
            if entry.is_file() {
                return Ok((
                    t.to_string(),
                    to_slash(&normalize_abs(&entry).to_string_lossy()),
                    false,
                ));
            }
            return Err(EngineError::new(format!(
                "目录引入缺少入口词库（main.n）：{}",
                target
            )));
        }
    }
    Err(EngineError::new(format!(
        "库不存在（库必须是 pkg/ 下含 main.n 的目录；只写「库名」）：{}",
        target
    )))
}

/// 解析后的引入目标（已去掉版本约束、完成锁映射）。
pub(super) struct ImportResolution {
    /// 用于绑定 / 诊断的逻辑目标（去掉版本约束后的原文）。
    pub lookup: String,
    /// 入口文件路径（虚拟 `pkg/...` 或绝对路径）。
    pub entry: String,
    /// 是否 pkg 下的整库引入（需要登记 imported_libs 与 owner）。
    pub is_pkg_lib: bool,
    /// 整库引入时的本地库名（目录名）。
    pub lib_name: Option<String>,
    /// 版本约束原文（已通过锁校验）。
    pub constraint: Option<String>,
}

/// 把本地路径转成引擎虚拟引入路径：pkg / cloud-pkg 下转 `pkg/...` / `cloud-pkg/...`，否则保留绝对路径。
fn to_import_path(p: &Path) -> String {
    let abs = normalize_abs(p);
    for (root, prefix) in [
        (normalize_abs(&crate::base::paths::pkg_root()), "pkg"),
        (normalize_abs(&crate::base::paths::cloud_pkg_root()), "cloud-pkg"),
    ] {
        if is_within(&root, &abs) {
            let rel = to_slash(&rel_from(&root, &abs).to_string_lossy());
            if rel.is_empty() || rel == "." {
                return prefix.to_string();
            }
            return format!("{}/{}", prefix, rel);
        }
    }
    to_slash(&abs.to_string_lossy())
}

/// 入口文件所在的本地目录（绝对路径）。
fn lib_dir_abs_of_entry(entry: &str) -> PathBuf {
    let abs = import_target_abs(entry);
    abs.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// 在本地库目录里按可选子路径定位入口 main.n；返回（入口路径, 是否整库）。
fn entry_in_lib(dir: &Path, rest: &str, lookup: &str) -> std::result::Result<(String, bool), String> {
    let base = if rest.trim().is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(rest.trim_matches(['/', '\\']))
    };
    let main = base.join("main.n");
    if main.is_file() {
        let virtual_dir = to_import_path(&base);
        let entry = if virtual_dir == "pkg" || virtual_dir == "cloud-pkg" {
            main.to_string_lossy().replace('\\', "/")
        } else if Path::new(&virtual_dir).is_absolute() {
            main.to_string_lossy().replace('\\', "/")
        } else {
            format!("{}/main.n", virtual_dir)
        };
        return Ok((entry, rest.trim().is_empty()));
    }
    if base.is_dir() {
        return Err(format!(
            "目录引入缺少入口词库（main.n）：{}（目录：{}）",
            lookup,
            base.display()
        ));
    }
    Err(format!("库不存在：{}（本地目录：{}）", lookup, dir.display()))
}

/// 项目清单依赖经 `nebula.lock` / `path` 映射到本地库目录。
fn resolve_project_dep(base: &str, ctx: &ProjectContext) -> std::result::Result<Option<ImportResolution>, String> {
    let Some(manifest) = ctx.manifest.as_ref() else {
        return Ok(None);
    };
    let Some(decl) = manifest.decl_for(base) else {
        return Ok(None);
    };
    // 目标相对依赖别名 / 地址的剩余子包路径。
    let rest = {
        let b = base.trim().trim_matches('/');
        let alias = decl.name.trim();
        let addr = decl.address.as_deref().map(str::trim).unwrap_or("");
        if !alias.is_empty() && b.starts_with(&format!("{}/", alias)) {
            b[alias.len() + 1..].to_string()
        } else if !addr.is_empty() && b.starts_with(&format!("{}/", addr)) {
            b[addr.len() + 1..].to_string()
        } else {
            String::new()
        }
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = decl.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(ctx.root.join(path));
        if let Some(parent) = ctx.root.parent() {
            let alt = parent.join(path);
            if !candidates.contains(&alt) {
                candidates.push(alt);
            }
        }
    } else if let Some(address) = decl.address.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        if let Some(err) = &ctx.lock_error {
            return Err(format!(
                "依赖「{}」经 nebula.lock 映射失败：{}；请运行 np install 重新生成锁文件",
                decl.name, err
            ));
        }
        let lookup_key = manifest.decl_for(base).map(|_| decl.name.as_str()).unwrap_or("");
        let lock_entry = ctx.lock.as_ref().and_then(|lock| {
            lock.packages
                .get_key_value(lookup_key)
                .or_else(|| lock.find_by_address(address))
        });
        match lock_entry {
            Some((key, pkg)) => {
                let mut push = |c: PathBuf| {
                    if !candidates.contains(&c) {
                        candidates.push(c);
                    }
                };
                if !pkg.path.trim().is_empty() {
                    push(ctx.root.join(pkg.path.trim()));
                }
                push(crate::base::paths::pkg_root().join(key));
                push(crate::base::paths::pkg_root().join(&decl.name));
                if let Some(last) = address.rsplit('/').next() {
                    if !last.is_empty() {
                        push(crate::base::paths::pkg_root().join(last));
                    }
                }
            }
            None => {
                if ctx.lock.is_none() {
                    return Err(format!(
                        "依赖「{}」声明了地址 {}，但缺少 nebula.lock；请运行 np install（或 np add {}）生成锁文件",
                        decl.name, address, decl.name
                    ));
                }
                return Err(format!(
                    "nebula.lock 中没有依赖「{}」（地址 {}）的映射；请运行 np install（或 np add {}）写入锁",
                    decl.name, address, decl.name
                ));
            }
        }
    } else {
        // 只有版本约束的本地依赖：交给 pkg 目录解析（库名 = 依赖别名）。
        return Ok(None);
    }
    for dir in &candidates {
        if dir.join("main.n").is_file() || (!rest.is_empty() && dir.join(&rest).join("main.n").is_file()) {
            let (entry, whole) = entry_in_lib(dir, &rest, base)?;
            let lib_name = whole.then(|| {
                dir.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| decl.name.clone())
            });
            return Ok(Some(ImportResolution {
                lookup: base.to_string(),
                entry,
                is_pkg_lib: whole,
                lib_name,
                constraint: None,
            }));
        }
    }
    Ok(None)
}

/// 完整地址引入：只经 `nebula.lock` 的地址映射到本地库；锁缺失 / 无映射明确报错。
fn resolve_full_address(
    base: &str,
    ctx: &ProjectContext,
) -> std::result::Result<ImportResolution, String> {
    if let Some(err) = &ctx.lock_error {
        return Err(format!(
            "完整地址引入「{}」需要有效的 nebula.lock：{}；请运行 np install 重新生成锁文件",
            base, err
        ));
    }
    let Some(lock) = ctx.lock.as_ref() else {
        return Err(format!(
            "完整地址引入「{}」需要 nebula.lock 映射，但未找到锁文件；请运行 np install（或 np add <库>）生成锁（引擎不联网解析地址）",
            base
        ));
    };
    let Some((key, pkg)) = lock.find_by_address(base) else {
        return Err(format!(
            "nebula.lock 中没有地址「{}」的映射；请运行 np add / np install 写入锁",
            base
        ));
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |c: PathBuf| {
        if !candidates.contains(&c) {
            candidates.push(c);
        }
    };
    if !pkg.path.trim().is_empty() {
        push(ctx.root.join(pkg.path.trim()));
    }
    push(crate::base::paths::pkg_root().join(key));
    if let Some(last) = base.rsplit('/').next() {
        if !last.is_empty() {
            push(crate::base::paths::pkg_root().join(last));
        }
    }
    for dir in &candidates {
        if dir.join("main.n").is_file() {
            let (entry, whole) = entry_in_lib(dir, "", base)?;
            let lib_name = whole.then(|| {
                dir.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| key.clone())
            });
            return Ok(ImportResolution {
                lookup: base.to_string(),
                entry,
                is_pkg_lib: whole,
                lib_name,
                constraint: None,
            });
        }
    }
    Err(format!(
        "库不存在：nebula.lock 将地址「{}」映射到本地库「{}」，但本地未找到 main.n（候选：{}）；请运行 np install 安装",
        base,
        key,
        candidates
            .iter()
            .map(|c| c.display().to_string())
            .collect::<Vec<_>>()
            .join("、")
    ))
}

/// 版本约束引入：只读 `nebula.lock` 校验解析版本满足约束；不联网。
fn verify_version_constraint(
    ctx: &ProjectContext,
    target: &str,
    res: &ImportResolution,
    constraint: Option<&str>,
) -> std::result::Result<(), String> {
    let Some(raw) = constraint else {
        return Ok(());
    };
    let req = VersionReq::parse(raw)
        .map_err(|e| format!("引入版本约束无效（{}@{}）：{}", target, raw, e))?;
    let name = res
        .lib_name
        .clone()
        .unwrap_or_else(|| target.to_string());
    if let Some(err) = &ctx.lock_error {
        return Err(format!(
            "版本约束引入「{}@{}」需要有效的 nebula.lock：{}；请运行 np install 重新生成锁文件",
            name, raw, err
        ));
    }
    let dir = lib_dir_abs_of_entry(&res.entry);
    let local = read_manifest_info(&dir);
    let local_version = local
        .as_ref()
        .map(|m| m.version.trim().to_string())
        .unwrap_or_default();
    let local_address = local
        .as_ref()
        .map(|m| m.address.trim().to_string())
        .unwrap_or_default();
    let Some(lock) = ctx.lock.as_ref() else {
        return Err(format!(
            "版本约束引入「{}@{}」需要 nebula.lock 校验解析版本，但未找到锁文件；请运行 np install（或 np add {}@{}）生成 nebula.lock",
            name, raw, name, raw
        ));
    };
    let Some((key, pkg)) = lock.find_for_lib(&name, &local_address) else {
        return Err(format!(
            "nebula.lock 中没有库「{}」的版本记录，无法校验约束 {}；请运行 np install（或 np add {}@{}）写入锁",
            name, raw, name, raw
        ));
    };
    if pkg.version.trim().is_empty() {
        return Err(format!(
            "nebula.lock 中库「{}」缺少版本号；请运行 np install 重新生成锁",
            key
        ));
    }
    if !req.matches(&pkg.version) {
        return Err(format!(
            "库「{}」不满足版本约束 {}：nebula.lock 锁定版本为 {}；请运行 np install（或 np update）安装满足约束的版本",
            name,
            req.display(),
            pkg.version
        ));
    }
    if !local_version.is_empty() && local_version != pkg.version.trim() {
        return Err(format!(
            "本地库「{}」版本 {} 与 nebula.lock 锁定版本 {} 不一致；请运行 np install 重新安装",
            name, local_version, pkg.version
        ));
    }
    Ok(())
}

/// 解析 `$引入` 目标：`@/` 相对 → 项目清单依赖经锁映射 → 运行目录自带本地库 → 明确错误。
pub(super) fn resolve_import_target(
    dic_path: &str,
    private_rel: &str,
    raw_target: &str,
) -> std::result::Result<ImportResolution, String> {
    let (base, constraint) = split_target_constraint(raw_target);
    if base.starts_with("@/") {
        let (_, entry) = resolve_at_import(dic_path, private_rel, &base).map_err(|e| e.message)?;
        return Ok(ImportResolution {
            lookup: base,
            entry,
            is_pkg_lib: false,
            lib_name: None,
            constraint: None,
        });
    }
    if base.contains("://") {
        return Err(format!(
            "不支持 URL 引入：{}；请先 install <来源> 安装到本地库",
            raw_target
        ));
    }
    let ctx = project_context();
    // 完整地址：只经锁映射。
    if looks_like_module(&base) {
        let mut res = resolve_full_address(&base, &ctx)?;
        verify_version_constraint(&ctx, &base, &res, constraint.as_deref())?;
        res.constraint = constraint;
        return Ok(res);
    }
    // 项目清单依赖经锁 / path 映射。
    if let Some(mut res) = resolve_project_dep(&base, &ctx)? {
        verify_version_constraint(&ctx, &base, &res, constraint.as_deref())?;
        res.constraint = constraint;
        return Ok(res);
    }
    // 运行目录自带的本地库（pkg / cloud-pkg / 额外工作目录）。
    match resolve_pkg_library(&base) {
        Ok((full, entry, is_pkg_lib)) => {
            let lib_name = is_pkg_lib.then(|| full.clone());
            let mut res = ImportResolution {
                lookup: full,
                entry,
                is_pkg_lib,
                lib_name,
                constraint: None,
            };
            verify_version_constraint(&ctx, &base, &res, constraint.as_deref())?;
            res.constraint = constraint;
            Ok(res)
        }
        Err(e) => {
            let mut msg = e.message;
            if msg.starts_with("库不存在") {
                match constraint.as_deref() {
                    Some(raw) => msg = format!(
                        "{msg}；版本约束引入需安装满足约束的版本：请运行 np install（或 np add {}@{}）",
                        base, raw
                    ),
                    None => msg = format!("{msg}；请运行 np add {} 或 np install 添加该库", base),
                }
            }
            Err(msg)
        }
    }
}
