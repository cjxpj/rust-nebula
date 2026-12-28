use std::fs;
use std::path::{Component, Path, PathBuf};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::base::error::Result;

/// 额外工作目录（LSP 多根 / 多工作目录）：库名 → 独立库目录的映射缓存。
#[derive(Default)]
struct ExtraLibraryRoots {
    roots: Vec<PathBuf>,
    aliases: Vec<(String, PathBuf)>,
}

fn extra_roots_slot() -> &'static Mutex<ExtraLibraryRoots> {
    static E: OnceLock<Mutex<ExtraLibraryRoots>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(ExtraLibraryRoots::default()))
}

/// 读取目录库清单里的 `名称`。
fn manifest_name(dir: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(dir.join(PKG_MANIFEST_FILE)) else {
        return String::new();
    };
    for raw in text.lines() {
        let Some((k, v)) = raw.trim().split_once('=') else {
            continue;
        };
        if k.trim() == "名称" {
            return v.trim().to_string();
        }
    }
    String::new()
}

/// 登记一个库目录的别名：目录名与清单 `名称`。
fn push_lib_aliases(aliases: &mut Vec<(String, PathBuf)>, lib_dir: &Path) {
    let mut names: Vec<String> = Vec::new();
    if let Some(n) = lib_dir.file_name() {
        names.push(n.to_string_lossy().into_owned());
    }
    let m = manifest_name(lib_dir);
    if !m.is_empty() {
        names.push(m);
    }
    for name in names {
        let name = name.trim();
        if name.is_empty() || aliases.iter().any(|(n, _)| n == name) {
            continue;
        }
        aliases.push((name.to_string(), lib_dir.to_path_buf()));
    }
}

/// 目录是否包含至少一个顶层成员 .n（目录即包，无入口文件）。
fn dir_has_package_files(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        let p = e.path();
        if !p.is_file() {
            return false;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        name.to_ascii_lowercase().ends_with(".n")
            && !name.starts_with('.')
            && !name.starts_with('_')
    })
}

/// 设置额外工作目录并一次性建立库目录索引（多根工作区 / 多工作目录设置）。
/// 每个目录可以是独立库目录（含 `nebula.ini` 与成员 .n），或含 `pkg/<库名>/` 的根目录。
pub fn set_extra_library_roots(roots: &[PathBuf]) {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut aliases: Vec<(String, PathBuf)> = Vec::new();
    for root in roots {
        let abs = normalize_abs(root);
        if !abs.is_dir() {
            continue;
        }
        if seen
            .iter()
            .any(|p| is_within(p, &abs) && is_within(&abs, p))
        {
            continue;
        }
        seen.push(abs.clone());
        if dir_has_package_files(&abs) && abs.join(PKG_MANIFEST_FILE).is_file() {
            push_lib_aliases(&mut aliases, &abs);
        }
        let pkg = abs.join(PACKAGE_DIR_NAME);
        if let Ok(rd) = std::fs::read_dir(&pkg) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && dir_has_package_files(p)
                        && p.join(PKG_MANIFEST_FILE).is_file()
                })
                .collect();
            dirs.sort();
            for dir in dirs {
                push_lib_aliases(&mut aliases, &dir);
            }
        }
    }
    let mut slot = extra_roots_slot().lock().unwrap();
    *slot = ExtraLibraryRoots {
        roots: seen,
        aliases,
    };
}

/// 当前额外工作目录列表。
pub fn extra_library_roots() -> Vec<PathBuf> {
    extra_roots_slot().lock().unwrap().roots.clone()
}

/// 按库名在额外工作目录里查库目录（已缓存，不反复扫描文件夹）。
pub fn extra_library_dir(name: &str) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    extra_roots_slot()
        .lock()
        .unwrap()
        .aliases
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, dir)| dir.clone())
}

/// 路径是否位于额外工作目录里登记的真实库目录内（供静态检查按库文件处理）。
pub fn is_extra_library_path(path: &str) -> bool {
    let abs = normalize_abs(Path::new(path));
    extra_roots_slot()
        .lock()
        .unwrap()
        .aliases
        .iter()
        .any(|(_, dir)| is_within(dir, &abs))
}

#[derive(Clone, Debug, Default)]
pub struct AccountLayout {
    pub my_dic_dir: String,
    pub my_store_dir: String,
    pub my_cloud_dir: String,
    pub database_dir: String,
    pub bot_dic_dir: String,
    pub private_dir: String,
    pub site_prefix: String,
}

/// 内置默认值。
pub fn defaults() -> AccountLayout {
    AccountLayout {
        my_dic_dir: "机器人词库".to_string(),
        my_store_dir: "储存".to_string(),
        my_cloud_dir: "网站词库".to_string(),
        database_dir: "database".to_string(),
        bot_dic_dir: "dic".to_string(),
        private_dir: "private".to_string(),
        site_prefix: String::new(),
    }
}

fn layout_slot() -> &'static Mutex<AccountLayout> {
    static L: OnceLock<Mutex<AccountLayout>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(defaults()))
}

/// 下发账号目录布局：空字段回退到默认值。
pub fn set_account_layout(mut a: AccountLayout) {
    let d = defaults();
    if a.my_dic_dir.is_empty() {
        a.my_dic_dir = d.my_dic_dir;
    }
    if a.my_store_dir.is_empty() {
        a.my_store_dir = d.my_store_dir;
    }
    if a.my_cloud_dir.is_empty() {
        a.my_cloud_dir = d.my_cloud_dir;
    }
    if a.database_dir.is_empty() {
        a.database_dir = d.database_dir;
    }
    if a.bot_dic_dir.is_empty() {
        a.bot_dic_dir = d.bot_dic_dir;
    }
    if a.private_dir.is_empty() {
        a.private_dir = d.private_dir;
    }
    *layout_slot().lock().unwrap() = a;
}

/// 当前账号目录布局。
pub fn account_layout() -> AccountLayout {
    layout_slot().lock().unwrap().clone()
}

pub const LIB_DIR_NAME: &str = "lib";

pub const PACKAGE_DIR_NAME: &str = "pkg";

/// 可选库源码目录名：仓库根下随源码分发，不进发布包。
pub const CLOUD_PACKAGE_DIR_NAME: &str = "cloud-pkg";

/// 静态检查认定的库根目录名：内置库 + 可选库源码。
/// 新增库源码目录时只改这里，parser / LSP 共同消费。
pub const LIBRARY_DIR_NAMES: &[&str] = &[PACKAGE_DIR_NAME, CLOUD_PACKAGE_DIR_NAME];

/// 路径是否指向库内文件（`<库根>/<库名>/...`）。
/// 只按路径段判断，不依赖进程内布局：静态检查据此跳过跨文件模块变量的误报。
pub fn is_library_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let segs: Vec<&str> = normalized
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    LIBRARY_DIR_NAMES.iter().any(|name| {
        segs.iter()
            .position(|s| s == name)
            .is_some_and(|pos| segs.len() > pos + 2)
    })
}

pub const EXT_DIR_NAME: &str = "扩展";

pub const PKG_MANIFEST_FILE: &str = "nebula.ini";

fn program_dir_slot() -> &'static Mutex<String> {
    static P: OnceLock<Mutex<String>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(String::new()))
}

/// 显式指定程序所在目录（宿主 / 测试用），覆盖进程内缓存。
pub fn set_program_dir(dir: &str) {
    let dir = dir.trim();
    if dir.is_empty() {
        return;
    }
    *program_dir_slot().lock().unwrap() = dir.to_string();
}

/// 程序所在目录（current_exe 的父目录，规范化绝对路径）。
pub fn program_dir() -> String {
    let mut slot = program_dir_slot().lock().unwrap();
    if !slot.trim().is_empty() {
        return slot.clone();
    }
    let raw = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(app_dir_path);
    let abs = normalize_abs(&raw);
    let s = if abs.as_os_str().is_empty() {
        raw.to_string_lossy().into_owned()
    } else {
        abs.to_string_lossy().into_owned()
    };
    *slot = s.clone();
    s
}

/// 程序所在目录（PathBuf）。
pub fn program_dir_path() -> PathBuf {
    PathBuf::from(program_dir())
}

/// 程序自身的可执行文件（current_exe，规范化绝对路径）。
pub fn program_file() -> String {
    let raw = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return program_dir(),
    };
    let abs = normalize_abs(&raw);
    if abs.as_os_str().is_empty() {
        raw.to_string_lossy().into_owned()
    } else {
        abs.to_string_lossy().into_owned()
    }
}

/// 全局依赖根 <程序所在目录>/pkg。
pub fn pkg_root() -> PathBuf {
    program_dir_path().join(PACKAGE_DIR_NAME)
}

/// 源码树 `cloud-pkg/` 是否参与解析：只在 debug 构建启用，发布态一律走 `pkg/`。
pub fn cloud_pkg_enabled() -> bool {
    cfg!(debug_assertions)
}

/// 可选库源码根 <程序所在目录>/cloud-pkg：只在 debug 构建（源码树 / 静态检查）开放。
pub fn cloud_pkg_root() -> Option<PathBuf> {
    cloud_pkg_enabled().then(|| program_dir_path().join(CLOUD_PACKAGE_DIR_NAME))
}

/// 静态检查用程序目录：从文件目录向上找最近的库根目录（`pkg/` / `cloud-pkg/`），返回它的父目录。
pub fn program_dir_for_path(path: &Path) -> Option<PathBuf> {
    let mut cur = path.parent();
    let mut depth = 0;
    while let Some(dir) = cur {
        if dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| LIBRARY_DIR_NAMES.contains(&n))
        {
            return dir
                .parent()
                .map(|p| normalize_abs(p));
        }
        cur = dir.parent();
        depth += 1;
        if depth > 24 {
            break;
        }
    }
    None
}

/// 平铺库名 → 程序目录 pkg 下的库目录；源码树里未安装到 pkg 时回退 cloud-pkg。
pub fn lib_dir(name: &str) -> PathBuf {
    let mut p = pkg_root();
    for seg in name.split(['/', '\\']).filter(|s| !s.is_empty()) {
        p.push(seg);
    }
    if !p.exists() {
        if let Some(mut c) = cloud_pkg_root() {
            for seg in name.split(['/', '\\']).filter(|s| !s.is_empty()) {
                c.push(seg);
            }
            if c.exists() {
                return c;
            }
        }
    }
    p
}

/// 私有目录名（默认 private）：词库引入与编译期资源的唯一来源。
pub fn private_dir_name() -> String {
    let n = layout_slot().lock().unwrap().private_dir.clone();
    if n.is_empty() {
        defaults().private_dir
    } else {
        n
    }
}

fn app_dir_slot() -> &'static Mutex<String> {
    static A: OnceLock<Mutex<String>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(String::new()))
}

/// 数据目录是否由平台锁定（锁定后 `$设置工作目录` 不再覆盖）。
fn app_dir_lock() -> &'static AtomicBool {
    static L: OnceLock<AtomicBool> = OnceLock::new();
    L.get_or_init(|| AtomicBool::new(false))
}

/// 确定应用数据目录：只允许生效一次（进程内首个非空调用生效，之后的调用忽略）。
pub fn set_app_dir(dir: &str) {
    let dir = dir.trim();
    if dir.is_empty() {
        return;
    }
    let mut slot = app_dir_slot().lock().unwrap();
    if slot.trim().is_empty() {
        *slot = dir.to_string();
    }
}

/// 平台下发数据目录并锁定：覆盖已有值，之后 `$设置工作目录` 不再覆盖。
pub fn lock_app_dir(dir: &str) {
    let dir = dir.trim();
    if dir.is_empty() {
        return;
    }
    *app_dir_slot().lock().unwrap() = dir.to_string();
    app_dir_lock().store(true, Ordering::Relaxed);
}

/// 数据目录是否已被平台锁定。
pub fn app_dir_is_locked() -> bool {
    app_dir_lock().load(Ordering::Relaxed)
}

/// 显式切换数据目录（`$设置工作目录` 专用）：平台下发并锁定时不覆盖。
pub fn set_app_dir_force(dir: &str) {
    let dir = dir.trim();
    if dir.is_empty() || app_dir_is_locked() {
        return;
    }
    *app_dir_slot().lock().unwrap() = dir.to_string();
}

/// 把用户给的路径解析到当前数据根：绝对路径原样，相对路径拼到 `app_dir`（租户内即租户根）。
pub fn resolve_app_path(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        app_dir_path().join(p)
    }
}

/// 应用数据目录（规范化绝对路径）：冻结值 → 进程当前工作目录。
/// 当前线程若处于租户作用域，返回该租户的数据根，租户之间互不可见。
pub fn app_dir() -> String {
    if let Some(root) = current_tenant_root() {
        return root;
    }
    base_app_dir()
}

/// 应用级根目录（不受租户作用域影响）：租户根自身也挂在这里。
pub(crate) fn base_app_dir() -> String {
    let frozen = app_dir_slot().lock().unwrap().clone();
    let raw = if !frozen.trim().is_empty() {
        frozen
    } else {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".to_string())
    };
    let abs = normalize_abs(Path::new(&raw));
    if abs.as_os_str().is_empty() {
        raw
    } else {
        abs.to_string_lossy().into_owned()
    }
}

/// 应用级根目录（PathBuf），忽略租户作用域。
pub(crate) fn base_app_dir_path() -> PathBuf {
    PathBuf::from(base_app_dir())
}

/// 应用数据目录（PathBuf）：当前租户存在时返回租户根。
pub fn app_dir_path() -> PathBuf {
    PathBuf::from(app_dir())
}

/// 目录名 base 是否为账号根目录下的固定子目录（含网站目录前缀）。
fn is_account_sub_dir(base: &str, a: &AccountLayout) -> bool {
    for name in [
        &a.my_dic_dir,
        &a.my_store_dir,
        &a.my_cloud_dir,
        &a.private_dir,
    ] {
        if !name.is_empty() && base == name {
            return true;
        }
    }
    !a.site_prefix.is_empty() && base.starts_with(&a.site_prefix)
}

/// 从路径 p 向上查找账号根目录：命中任一账号子目录名时返回其父目录（即账号目录）。
pub fn account_root_of(p: &str) -> Option<String> {
    if p.trim().is_empty() {
        return None;
    }
    let a = account_layout();
    let mut dir = normalize_abs(Path::new(p));
    loop {
        let base = dir
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_account_sub_dir(&base, &a) {
            return dir
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty());
        }
        match dir.parent() {
            Some(par) if par != dir => dir = par.to_path_buf(),
            _ => return None,
        }
    }
}

/// 词库路径 p 所属账号目录相对应用数据目录的路径（正斜杠分隔）；不在任何账号目录内时返回 None。
fn account_rel_of(p: &str) -> Option<String> {
    if p.trim().is_empty() {
        return None;
    }
    let base = normalize_abs(&app_dir_path());
    let pp = Path::new(p);
    let abs_p = if pp.is_absolute() {
        normalize_abs(pp)
    } else {
        normalize_abs(&base.join(pp))
    };
    let mut dir = abs_p.parent()?.to_path_buf();
    loop {
        let parent = dir.parent()?.to_path_buf();
        if parent == base {
            let rel = rel_from(&base, &dir)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.is_empty() || rel == "." || rel == ".." || rel.starts_with("../") {
                return None;
            }
            return Some(rel);
        }
        if parent == dir {
            return None;
        }
        dir = parent;
    }
}

/// 某词库的私有目录「相对应用数据目录」的路径（正斜杠分隔），供 $引入 / 资源读取与越界校验共用： - 词库位于账号目录内时取 <账号相对路径>/<私有目录名>（每个账号各自独立、互不可见的私有目录）； - 其余（词库本就在私有目录、库目录…
pub fn private_root_rel(dic_path: &str) -> String {
    let name = private_dir_name();
    let base = normalize_abs(&app_dir_path());
    let abs_p = abs_path_of(dic_path);
    let roots = [
        normalize_abs(&base.join(Path::new(name.as_str()))),
        normalize_abs(&base.join(Path::new(LIB_DIR_NAME))),
        normalize_abs(&pkg_root()),
    ];
    for r in roots {
        if is_within(&r, &abs_p) {
            return name;
        }
    }
    match account_rel_of(dic_path) {
        Some(rel) => format!("{}/{}", rel, name),
        None => name,
    }
}

pub(crate) fn to_slash(p: &str) -> String {
    p.replace('\\', "/")
}

pub(crate) fn current_dir_path() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

/// 词法规范化：转绝对路径并消解 . / ..（不解析符号链接，等价 filepath.Abs+Clean）。
pub(crate) fn normalize_abs(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        match current_dir_path() {
            Some(c) => c.join(p),
            None => p.to_path_buf(),
        }
    };
    let mut prefix: Option<std::ffi::OsString> = None;
    let mut root = false;
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(pfx) => prefix = Some(pfx.as_os_str().to_os_string()),
            Component::RootDir => root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(s) => stack.push(s.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    if let Some(pfx) = prefix {
        out.push(pfx);
    }
    if root {
        out.push(Component::RootDir.as_os_str());
    }
    for s in stack {
        out.push(s);
    }
    out
}

/// 组件比较：Windows 路径不区分大小写，逐字节比较会把 `c:` 与 `C:` 当成不同路径，
/// 从而把同一目录下的目标误判为越界。
pub(crate) fn component_eq(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        let l = left.to_string_lossy();
        let r = right.to_string_lossy();
        return l.eq_ignore_ascii_case(&r);
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// 词法相对路径（等价 filepath.Rel，不解析符号链接）。
pub(crate) fn rel_from(root: &Path, target: &Path) -> PathBuf {
    let root = normalize_abs(root);
    let target = normalize_abs(target);
    let rc: Vec<std::ffi::OsString> = root
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let tc: Vec<std::ffi::OsString> = target
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let mut common = 0;
    while common < rc.len() && common < tc.len() && component_eq(&rc[common], &tc[common]) {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..rc.len() {
        out.push("..");
    }
    for c in &tc[common..] {
        out.push(c);
    }
    out
}

/// 判断 target 是否位于 root 之内（含 root 本身）。
pub fn is_within(root: &Path, target: &Path) -> bool {
    let rel = rel_from(root, target);
    if rel.as_os_str().is_empty() {
        return true;
    }
    for comp in rel.components() {
        if matches!(comp, Component::ParentDir) {
            return false;
        }
    }
    true
}

/// 逐个分量检查 target（须位于 root 内）路径上是否存在重解析点 （符号链接 / 目录联接等）。
pub(crate) fn path_has_reparse_point(root: &Path, target: &Path) -> Result<bool> {
    let rel = rel_from(root, target);
    if rel.as_os_str().is_empty() {
        return Ok(false);
    }
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => cur.push(s),
            _ => continue,
        }
        match fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    return Ok(true);
                }
            }
            // 无法检查（权限/竞态）时按存在重解析点处理，宁可拒绝也不放行。
            Err(_) => return Ok(true),
        }
    }
    Ok(false)
}

/// 虚拟路径 → 绝对路径：pkg/... 走全局根 <程序目录>/pkg，cloud-pkg/... 走源码树根，其余走应用数据目录。
pub(crate) fn import_target_abs(rel_path: &str) -> PathBuf {
    if Path::new(rel_path).is_absolute() || has_drive_prefix(rel_path) {
        return normalize_abs(Path::new(rel_path));
    }
    let s = to_slash(rel_path);
    let trimmed = s.trim_start_matches("./");
    let pkg_prefix = format!("{}/", crate::base::paths::PACKAGE_DIR_NAME);
    if trimmed == crate::base::paths::PACKAGE_DIR_NAME {
        return normalize_abs(&crate::base::paths::pkg_root());
    }
    if let Some(rest) = trimmed.strip_prefix(&pkg_prefix) {
        return normalize_abs(&crate::base::paths::pkg_root().join(rest));
    }
    let cloud = crate::base::paths::program_dir_path().join(crate::base::paths::CLOUD_PACKAGE_DIR_NAME);
    let cloud_prefix = format!("{}/", crate::base::paths::CLOUD_PACKAGE_DIR_NAME);
    if trimmed == crate::base::paths::CLOUD_PACKAGE_DIR_NAME {
        return normalize_abs(&cloud);
    }
    if let Some(rest) = trimmed.strip_prefix(&cloud_prefix) {
        return normalize_abs(&cloud.join(rest));
    }
    normalize_abs(&crate::base::paths::app_dir_path().join(rel_path))
}

/// 供 layout 等模块按同一套基准解析虚拟路径。
pub(crate) fn abs_path_of(path: &str) -> PathBuf {
    import_target_abs(path)
}

/// 判断路径是否以 Windows 盘符前缀开头（如 C:）。
pub(crate) fn has_drive_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    if b.len() < 2 || b[1] != b':' {
        return false;
    }
    b[0].is_ascii_alphabetic()
}

type TenantRootHook = fn() -> Option<String>;

fn tenant_root_hook_slot() -> &'static Mutex<Option<TenantRootHook>> {
    static H: OnceLock<Mutex<Option<TenantRootHook>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// 注册当前租户根目录提供者（由 `security::tenant` 在首次使用时安装）。
pub(crate) fn set_tenant_root_hook(hook: TenantRootHook) {
    if let Ok(mut slot) = tenant_root_hook_slot().lock() {
        *slot = Some(hook);
    }
}

fn current_tenant_root() -> Option<String> {
    let hook = tenant_root_hook_slot().lock().ok().and_then(|slot| *slot)?;
    hook()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_paths_cover_both_source_layouts() {
        assert!(is_library_path("pkg/测试库/main.n"));
        assert!(is_library_path("E:/app/pkg/测试库/子包/main.n"));
        assert!(is_library_path("/e:/repo/cloud-pkg/Ngrok/main.n"));
        assert!(is_library_path("cloud-pkg/云湖机器人/注册管理面板.n"));
        assert!(!is_library_path("E:/repo/cloud-pkg/main.n"));
        assert!(!is_library_path("E:/repo/notes/main.n"));
        assert!(LIBRARY_DIR_NAMES.contains(&CLOUD_PACKAGE_DIR_NAME));
    }

    #[test]
    fn program_dir_for_recognizes_both_library_roots() {
        let builtin = program_dir_for_path(Path::new("/app/pkg/测试库/main.n")).unwrap();
        assert_eq!(builtin.file_name().and_then(|n| n.to_str()), Some("app"));
        let cloud = program_dir_for_path(Path::new("/repo/cloud-pkg/Ngrok/main.n")).unwrap();
        assert_eq!(cloud.file_name().and_then(|n| n.to_str()), Some("repo"));
        assert!(program_dir_for_path(Path::new("/repo/notes/main.n")).is_none());
    }
}
