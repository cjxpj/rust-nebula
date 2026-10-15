//! 宿主「账号目录布局」与应用数据目录。
//!
//! 宿主（如托管平台）在 `NebulaInit` 中下发账号根目录下的固定子目录名与数据根目录，
//! 引擎据此：
//!   - 把词库编译缓存收敛到账号私有目录（`<账号>/<私有>/.dic_cache`）；
//!   - 把账号数据库落到账号数据库目录（`<账号>/<数据库目录>`）；
//!   - 把 `#引入=` / 资源读取限定在该账号的私有目录内。
//! 未下发时回退到内置默认值，且数据根目录取进程当前工作目录，
//! 保证引擎独立运行（非宿主 DLL 模式，如 nebula-host / CLI）行为不变。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// 账号目录布局（字段含义与宿主 JSON 契约一致）。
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

/// 私有目录名（默认 `private`）：词库引入与编译期资源的唯一来源。
pub fn private_dir_name() -> String {
    let n = layout_slot().lock().unwrap().private_dir.clone();
    if n.is_empty() {
        defaults().private_dir
    } else {
        n
    }
}

/// 机器人账号路径内的词库目录名（默认 `dic`）。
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

/// 设置应用数据目录（宿主下发）。
pub fn set_app_dir(dir: &str) {
    *app_dir_slot().lock().unwrap() = dir.to_string();
}

/// 应用数据目录：宿主下发优先，否则进程当前工作目录。
pub fn app_dir() -> String {
    let d = app_dir_slot().lock().unwrap().clone();
    if !d.trim().is_empty() {
        return d;
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".to_string())
}

/// 应用数据目录（PathBuf）。
pub fn app_dir_path() -> PathBuf {
    PathBuf::from(app_dir())
}

/// 目录名 `base` 是否为账号根目录下的固定子目录（含网站目录前缀）。
fn is_account_sub_dir(base: &str, a: &AccountLayout) -> bool {
    for name in [&a.my_dic_dir, &a.my_store_dir, &a.my_cloud_dir, &a.private_dir] {
        if !name.is_empty() && base == name {
            return true;
        }
    }
    !a.site_prefix.is_empty() && base.starts_with(&a.site_prefix)
}

/// 从路径 `p` 向上查找账号根目录：命中任一账号子目录名时返回其父目录（即账号目录）。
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

/// 词库路径 `p` 所属账号目录相对应用数据目录的路径（正斜杠分隔）；不在任何账号目录内时返回 `None`。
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

/// 某词库的私有目录「相对应用数据目录」的路径（正斜杠分隔），供 `#引入=` / 资源读取与越界校验共用：
///   - 词库位于账号目录内时取 `<账号相对路径>/<私有目录名>`（每个账号各自独立、互不可见的私有目录）；
///   - 否则取应用数据目录下的私有目录名。
pub fn private_root_rel(dic_path: &str) -> String {
    let name = private_dir_name();
    match account_rel_of(dic_path) {
        Some(rel) => format!("{}/{}", rel, name),
        None => name,
    }
}
