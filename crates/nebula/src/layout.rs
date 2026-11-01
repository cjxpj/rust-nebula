use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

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

/// 引擎数据根系统变量：`$设置系统变量 数据目录 <目录>$` 显式指定应用数据目录。
/// 相对路径以进程启动目录为基准；不改变进程 cwd。
pub const DATA_DIR_VAR: &str = "数据目录";

pub const LIB_DIR_NAME: &str = "lib";

pub const PACKAGE_DIR_NAME: &str = "pkg";

/// 应用级隔离库根（Python venv 式）：<工作目录>/vendor，优先于程序目录 pkg。
pub const VENDOR_DIR_NAME: &str = "vendor";

pub const EXT_DIR_NAME: &str = "扩展";

pub const PKG_MANIFEST_FILE: &str = "nebula.ini";

pub const PKG_LOCK_FILE: &str = "nebula.lock";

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
    let abs = crate::imports::normalize_abs(&raw);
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
    let abs = crate::imports::normalize_abs(&raw);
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

/// 应用级隔离库根 <工作目录>/vendor。
pub fn vendor_root() -> PathBuf {
    app_dir_path().join(VENDOR_DIR_NAME)
}

/// 库全名（`作者/库名` 或旧式 `库名`）→ 本地库目录。
/// 应用 vendor 优先（Python venv 式隔离），其次程序目录 pkg。
pub fn lib_dir(name: &str) -> PathBuf {
    let mut vendor = vendor_root();
    for seg in name.split(['/', '\\']).filter(|s| !s.is_empty()) {
        vendor.push(seg);
    }
    if vendor.exists() {
        return vendor;
    }
    let mut p = pkg_root();
    for seg in name.split(['/', '\\']).filter(|s| !s.is_empty()) {
        p.push(seg);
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

/// 机器人账号路径内的词库目录名（默认 dic）。
pub fn bot_dic_dir_name() -> String {
    let n = layout_slot().lock().unwrap().bot_dic_dir.clone();
    if n.is_empty() {
        defaults().bot_dic_dir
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

/// 若数据目录尚未确定，用 dir（绝对路径）把它冻结下来。
pub fn freeze_app_dir(dir: &str) {
    set_app_dir(dir);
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
    if let Some(id) = crate::tenant::current() {
        return crate::tenant::root_path(&id).to_string_lossy().into_owned();
    }
    base_app_dir()
}

/// 应用级根目录（不受租户作用域影响）：租户根自身也挂在这里。
pub(crate) fn base_app_dir() -> String {
    let frozen = app_dir_slot().lock().unwrap().clone();
    let raw = if !frozen.trim().is_empty() {
        frozen
    } else if let Some(dir) = data_dir_var() {
        dir
    } else {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".to_string())
    };
    let abs = crate::imports::normalize_abs(Path::new(&raw));
    if abs.as_os_str().is_empty() {
        raw
    } else {
        abs.to_string_lossy().into_owned()
    }
}

/// `$设置系统变量 数据目录 <路径>$` 指定的数据根；空值视为未设置。
/// 只读进程级全局键，不受当前租户分区影响。
fn data_dir_var() -> Option<String> {
    let raw = match crate::value::system_var().get_raw_inner(DATA_DIR_VAR)? {
        crate::value::Value::Str(s) => s,
        other => crate::util::any_to_string(&other),
    };
    let raw = raw.trim();
    if raw.is_empty() {
        None
    } else {
        Some(raw.to_string())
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
    let mut dir = crate::imports::normalize_abs(Path::new(p));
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
    let base = crate::imports::normalize_abs(&app_dir_path());
    let pp = Path::new(p);
    let abs_p = if pp.is_absolute() {
        crate::imports::normalize_abs(pp)
    } else {
        crate::imports::normalize_abs(&base.join(pp))
    };
    let mut dir = abs_p.parent()?.to_path_buf();
    loop {
        let parent = dir.parent()?.to_path_buf();
        if parent == base {
            let rel = crate::imports::rel_from(&base, &dir)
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
    let base = crate::imports::normalize_abs(&app_dir_path());
    let abs_p = crate::imports::abs_path_of(dic_path);
    let roots = [
        crate::imports::normalize_abs(&base.join(Path::new(name.as_str()))),
        crate::imports::normalize_abs(&base.join(Path::new(LIB_DIR_NAME))),
        crate::imports::normalize_abs(&vendor_root()),
        crate::imports::normalize_abs(&pkg_root()),
    ];
    for r in roots {
        if crate::imports::is_within(&r, &abs_p) {
            return name;
        }
    }
    match account_rel_of(dic_path) {
        Some(rel) => format!("{}/{}", rel, name),
        None => name,
    }
}
