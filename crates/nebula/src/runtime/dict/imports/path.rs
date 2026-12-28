use super::*;



/// 把可能是绝对路径的词库路径归一为虚拟路径（private/... / lib/... / pkg/...）。
pub(super) fn to_app_rel(dic_path: &str) -> String {
    match app_rel_path(dic_path) {
        Some(v) => v,
        None => to_slash(dic_path),
    }
}








/// 绝对路径 / 虚拟路径 → 统一的虚拟路径（private/...、lib/...、pkg/...）。
pub fn app_rel_path(path: &str) -> Option<String> {
    if !Path::new(path).is_absolute() && !has_drive_prefix(path) {
        let rel = path_join("", &to_slash(path));
        if rel.is_empty() || rel == "." || rel == ".." || rel.starts_with("../") {
            return None;
        }
        return Some(rel);
    }
    let abs = normalize_abs(Path::new(path));
    let app = normalize_abs(&crate::base::paths::app_dir_path());
    if is_within(&app, &abs) {
        let rel = to_slash(&rel_from(&app, &abs).to_string_lossy());
        if rel.is_empty() || rel == "." {
            return None;
        }
        return Some(rel);
    }
    let pkg = normalize_abs(&crate::base::paths::pkg_root());
    if is_within(&pkg, &abs) {
        let rel = to_slash(&rel_from(&pkg, &abs).to_string_lossy());
        if rel.is_empty() || rel == "." {
            return None;
        }
        return Some(format!("{}/{}", crate::base::paths::PACKAGE_DIR_NAME, rel));
    }
    if let Some(cloud) = crate::base::paths::cloud_pkg_root() {
        let cloud = normalize_abs(&cloud);
        if is_within(&cloud, &abs) {
            let rel = to_slash(&rel_from(&cloud, &abs).to_string_lossy());
            if rel.is_empty() || rel == "." {
                return None;
            }
            return Some(format!("{}/{}", crate::base::paths::CLOUD_PACKAGE_DIR_NAME, rel));
        }
    }
    None
}

/// 从词库路径解析所属库名：`pkg/<库名>/...` 与源码树 `cloud-pkg/<库名>/...` 属于库，其它路径返回 None。
pub fn lib_owner_from_path(path: &str) -> Option<String> {
    let abs = import_target_abs(path);
    owner_from_root(&crate::base::paths::pkg_root(), &abs).or_else(|| {
        crate::base::paths::cloud_pkg_root()
            .and_then(|cloud| owner_from_root(&cloud, &abs))
    })
}

/// 库根清单里声明的适配号：`适配版本 = N` / `[engine] adapter = N`。返回 (库根, 库名, 字段原文)。
/// 覆盖全局 pkg、cloud-pkg 与多根工作区里的本地库；不在库目录内返回 None。
pub(super) fn lib_adapter_decl(entry: &str) -> Option<(String, String, String)> {
    let root = lib_root_of(entry)?;
    let owner = root
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())?
        .to_string();
    let ini = path_join(&root, "nebula.ini");
    if let Some(text) = read_app_text(&ini) {
        for raw in text.lines() {
            if let Some((k, v)) = raw.trim().split_once('=') {
                if k.trim() == "适配版本" {
                    let v = v.trim();
                    if !v.is_empty() {
                        return Some((root, owner, v.to_string()));
                    }
                }
            }
        }
    }
    let toml = path_join(&root, "nebula.toml");
    let text = read_app_text(&toml)?;
    let mut in_engine = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_engine = line == "[engine]";
            continue;
        }
        if !in_engine {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "adapter" {
                let v = v.trim().trim_matches('"');
                if !v.is_empty() {
                    return Some((root, owner, v.to_string()));
                }
            }
        }
    }
    None
}

/// 适配号不一致时的警告文案；一致返回 None，非法值也给出提示。
pub(super) fn adapter_mismatch_text(lib: &str, declared: &str, current: u32) -> Option<String> {
    let Ok(v) = declared.trim().parse::<u32>() else {
        return Some(format!(
            "库「{lib}」的 适配版本「{declared}」不是正整数，无法判断兼容性；请检查库根 nebula.ini。"
        ));
    };
    if v == current {
        return None;
    }
    if v < current {
        Some(format!(
            "库「{lib}」适配版本 {v} 低于当前引擎适配版本 {current}：库未跟上引擎更新，可能不兼容，请更新该库。"
        ))
    } else {
        Some(format!(
            "库「{lib}」适配版本 {v} 高于当前引擎适配版本 {current}：库需要更新的引擎，请升级引擎后再使用。"
        ))
    }
}

pub(super) fn owner_from_root(root: &Path, abs: &Path) -> Option<String> {
    let root = normalize_abs(root);
    let abs = normalize_abs(abs);
    if !is_within(&root, &abs) {
        return None;
    }
    let rel = to_slash(&rel_from(&root, &abs).to_string_lossy());
    let first = rel.split('/').find(|s| !s.is_empty())?;
    if is_package_dir(&to_slash(&root.join(first).to_string_lossy()))
        || crate::runtime::dict::compiled::is_compiled_library(first)
    {
        return Some(first.to_string());
    }
    None
}

/// 读取 pkg/ / 私有目录下的文件字节：只读磁盘。
pub fn read_app_bytes(path: &str) -> Option<Vec<u8>> {
    fs::read(import_target_abs(path)).ok()
}

/// 读取应用数据目录下的文本文件（只读磁盘）。
pub fn read_app_text(path: &str) -> Option<String> {
    read_app_bytes(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// 路径对应的文件是否存在（只读磁盘）。
pub(super) fn app_file_exists(path: &str) -> bool {
    import_target_abs(path).is_file()
}

/// 按 / 拼接并消解 . / ..，统一正斜杠；任一侧是绝对路径时保留根（Linux 的 `/`）。
pub(super) fn path_join(a: &str, b: &str) -> String {
    let rooted = a.starts_with('/') || b.starts_with('/');
    let mut segs: Vec<&str> = Vec::new();
    for part in a.split('/').chain(b.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    if rooted {
        format!("/{}", segs.join("/"))
    } else {
        segs.join("/")
    }
}


/// 判断单个路径分量是否为目录回退（..）。
pub(super) fn is_parent_traversal(seg: &str) -> bool {
    if seg == ".." {
        return true;
    }
    if seg.trim_matches([' ', '.']).is_empty() && seg.matches('.').count() >= 2 {
        return true;
    }
    seg.trim_end_matches(' ') == ".."
}

/// 判断单个路径分量是否为 Windows 保留设备名。
pub(super) fn is_windows_reserved_name(seg: &str) -> bool {
    let name = match seg.find('.') {
        Some(i) => &seg[..i],
        None => seg,
    };
    let name = name.trim().to_ascii_uppercase();
    if matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    name.len() == 4
        && (name.starts_with("COM") || name.starts_with("LPT"))
        && name.as_bytes()[3].is_ascii_digit()
}

/// 校验编译期文件读取指令的目标路径。
pub fn validate_import_target(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        return Err(EngineError::new(format!(
            "不支持 URL 引入：{}；请先 install <模块>@<版本> -g",
            raw
        )));
    }
    let p = trimmed.strip_suffix("/*").unwrap_or(trimmed);
    if p.is_empty() {
        return Err(EngineError::new(format!("引入目标为空：{}", raw)));
    }
    if Path::new(p).is_absolute()
        || has_drive_prefix(p)
        || p.starts_with('/')
        || p.starts_with('\\')
    {
        return Err(EngineError::new(format!("禁止绝对路径或跨区路径：{}", raw)));
    }
    let p = to_slash(p);
    for seg in p.split('/') {
        if is_parent_traversal(seg) {
            return Err(EngineError::new(format!("禁止目录回退（..）：{}", raw)));
        }
        if seg.contains(':') {
            return Err(EngineError::new(format!("禁止包含冒号的路径分量：{}", raw)));
        }
        if is_windows_reserved_name(seg.trim_end_matches([' ', '.'])) {
            return Err(EngineError::new(format!(
                "禁止 Windows 保留设备名：{}",
                raw
            )));
        }
    }
    Ok(())
}

/// 校验目标确实位于本次编译允许的私有目录之内。
pub fn ensure_within_private(rel_path: &str, private_rel: &str) -> Result<()> {
    let abs_target = import_target_abs(rel_path);
    if Path::new(rel_path).is_absolute() || has_drive_prefix(rel_path) {
        for extra in crate::base::paths::extra_library_roots() {
            if is_within(&extra, &abs_target) {
                if path_has_reparse_point(&extra, &abs_target)? {
                    return Err(EngineError::new(format!(
                        "引入目标经符号链接/目录联接越界：{}",
                        rel_path
                    )));
                }
                return Ok(());
            }
        }
        return Err(EngineError::new(format!("禁止绝对路径：{}", rel_path)));
    }
    let base = crate::base::paths::app_dir_path();
    let abs_base = normalize_abs(&base);
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        private_rel.to_string()
    };
    let root = normalize_abs(&abs_base.join(Path::new(&to_slash(&private_rel))));
    if !is_within(&root, &abs_target) {
        let mut shared_dirs = vec![
            normalize_abs(&crate::base::paths::pkg_root()),
            normalize_abs(&abs_base.join(Path::new(crate::base::paths::LIB_DIR_NAME))),
            normalize_abs(&abs_base.join("start")),
        ];
        if let Some(cloud) = crate::base::paths::cloud_pkg_root() {
            shared_dirs.push(normalize_abs(&cloud));
        }
        for shared in shared_dirs {
            if is_within(&shared, &abs_target) {
                if path_has_reparse_point(&shared, &abs_target)? {
                    return Err(EngineError::new(format!(
                        "引入目标经符号链接/目录联接越界：{}",
                        rel_path
                    )));
                }
                return Ok(());
            }
        }
        return Err(EngineError::new(format!(
            "引入目标越界（须在私有目录内）：{}",
            rel_path
        )));
    }
    if path_has_reparse_point(&root, &abs_target)? {
        return Err(EngineError::new(format!(
            "引入目标经符号链接/目录联接越界：{}",
            rel_path
        )));
    }
    Ok(())
}

/// 读取前校验文件大小上限（文件不存在交由后续读取处理）。
pub fn check_import_file_size(rel_path: &str) -> Result<()> {
    let p = import_target_abs(rel_path);
    let md = match fs::metadata(&p) {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    if md.is_dir() {
        return Err(EngineError::new(format!(
            "引入目标是目录，非文件：{}",
            rel_path
        )));
    }
    if md.len() > MAX_IMPORT_FILE_SIZE {
        return Err(EngineError::new(format!(
            "引入文件超过大小上限（{} 字节）：{}",
            MAX_IMPORT_FILE_SIZE, rel_path
        )));
    }
    Ok(())
}

/// 将顶层词库 / 资源路径规范化为统一的文件路径（<私有目录>/xxx.n）。
pub fn import_file_path(name: &str, private_rel: &str) -> String {
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        private_rel.to_string()
    };
    let name = to_slash(name);
    if Path::new(&name).is_absolute() || has_drive_prefix(&name) {
        return name;
    }
    let prefix = format!("{}/", to_slash(&private_rel));
    let mut name = if name.starts_with(&prefix) {
        name
    } else {
        path_join(&private_rel, &name)
    };
    if !name.ends_with(".n") {
        name.push_str(".n");
    }
    name
}

/// 解析库目标的虚拟路径（相对当前词库文件所在目录，即 dic_path 的父目录）。
pub fn resolve_import_path(dic_path: &str, target: &str, private_rel: &str) -> String {
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        to_slash(private_rel)
    };
    let target = to_slash(target);
    let dic = to_app_rel(dic_path);
    let dir = match dic.rfind('/') {
        Some(i) => dic[..i].to_string(),
        None => String::new(),
    };
    if dir.is_empty() {
        path_join(&private_rel, &target)
    } else if Path::new(&dir).is_absolute() || has_drive_prefix(&dir) {
        to_slash(&normalize_abs(&Path::new(&dir).join(&target)).to_string_lossy())
    } else {
        path_join(&dir, &target)
    }
}

pub use crate::base::paths::is_within;
pub(crate) use crate::base::paths::{to_slash, current_dir_path, normalize_abs, component_eq, rel_from, path_has_reparse_point, import_target_abs, abs_path_of, has_drive_prefix};
