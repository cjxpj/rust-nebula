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
    let under_library =
        !parent.is_empty() && app_file_exists(&path_join(&parent, "nebula.ini"));
    // 库内 `_` / `.` 开头目录（如 `_测试`）是私有辅助，不作子包；pkg 根下名为 `_xxx` 的库仍正常识别。
    if base.starts_with('.') || (base.starts_with('_') && under_library) {
        return false;
    }
    if !lib_dir_here(dir) {
        return false;
    }
    if app_file_exists(&path_join(dir, "nebula.ini")) {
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
            if d.join("nebula.ini").is_file() && d.join("main.n").is_file() {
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
