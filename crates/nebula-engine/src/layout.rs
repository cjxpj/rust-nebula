//! 宿主「账号目录布局」与应用数据目录。
//!
//! 宿主（如托管平台）在 `NebulaInit` 中下发账号根目录下的固定子目录名与数据根目录，
//! 引擎据此：
//!   - 把词库编译缓存收敛到账号私有目录（`<账号>/<私有>/.dic_cache`）；
//!   - 把账号数据库落到账号数据库目录（`<账号>/<数据库目录>`）；
//!   - 把 `$引入` / 资源读取限定在该账号的私有目录内。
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

/// 全局库目录名：`lib`（`<应用数据目录>/lib`，与私有目录 `private/` **同级**）。
///
/// 引擎自带库（`assets/lib/*.n`）释放于此，整个目录登记为**自动引入库**（编译任何词库时自动并入，
/// 用户可查看 / 修改）；私有目录下不再有 `lib/`。
pub const LIB_DIR_NAME: &str = "lib";

/// 库目录名：`pkg`（`<程序所在目录>/pkg`，所有账号共享的全局依赖根）。
///
/// 库 = 一组词库（`main.n` + 其它 `.n`），**不自动运行**，由 `$引入 <库名>$` 按需引入：
/// **目录优先**：先当前执行词库目录、再全局 `pkg/`，每处先目录入口 `main.n` 再单文件 `<库名>.n`；
/// `lib/`（自动并入的原生函数 / 类）不参与名字导入。见 `imports` 的库名解析。
pub const PACKAGE_DIR_NAME: &str = "pkg";

/// 库私有原生扩展目录名（`<全局 pkg>/<库名>/扩展/`）。
pub const EXT_DIR_NAME: &str = "扩展";

/// 目录库清单文件名（库根部）。
pub const PKG_MANIFEST_FILE: &str = "nebula.ini";

/// 全局依赖锁定文件名（`<程序所在目录>/pkg/nebula.lock`）。
pub const PKG_LOCK_FILE: &str = "nebula.lock";

fn program_dir_slot() -> &'static Mutex<String> {
    static P: OnceLock<Mutex<String>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(String::new()))
}

/// 显式指定程序所在目录（宿主 / 测试用），覆盖进程内缓存。
///
/// 应在启动早期调用；运行中改它会让后续 `pkg/` 路径指向新位置，已加载的库不会自动迁移。
pub fn set_program_dir(dir: &str) {
    let dir = dir.trim();
    if dir.is_empty() {
        return;
    }
    *program_dir_slot().lock().unwrap() = dir.to_string();
}

/// 程序所在目录（`current_exe` 的父目录，**规范化绝对路径**）。
///
/// 进程内只解析一次；拿不到 `current_exe`（wasm / 特殊宿主）时回退应用数据目录。
/// 与 [`app_dir`] 的冻结规则一致：后续 `$设置工作目录$` 不影响它。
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

/// 全局依赖根 `<程序所在目录>/pkg`。
pub fn pkg_root() -> PathBuf {
    program_dir_path().join(PACKAGE_DIR_NAME)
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

/// 环境变量形式的应用数据目录（宿主 / Android 下发；建议绝对路径）。
fn app_dir_env() -> Option<String> {
    std::env::var("NEBULA_APP_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// 确定应用数据目录：**只允许生效一次**（进程内首个非空调用生效，之后的调用忽略）。
///
/// 宿主（宿主程序 / DLL 初始化）在启动时下发一次；冻结后一切以数据目录为基准的路径
/// ——私有目录（`private/`）、自动引入库（`lib/`）、编译缓存目录——
/// 都不再随进程工作目录变化（同 Node 的 `require`
/// 不随 `process.chdir()` 变、Python 的 `sys.prefix` 启动即固定）。
/// 全局 `pkg/` 由 [`program_dir`] 固定，不受本函数影响。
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

/// 若数据目录尚未确定（既无 [`set_app_dir`] 下发、也无环境变量 `NEBULA_APP_DIR`），
/// 用 `dir`（绝对路径）把它冻结下来。
///
/// 供内置函数 `$设置工作目录$` 在切换进程工作目录后调用：宿主没下发时，切换到的目录即数据目录，
/// 此后即使再切换工作目录，`$引入` / 库 / 编译缓存等路径也保持不变。
pub fn freeze_app_dir(dir: &str) {
    if app_dir_env().is_some() {
        return;
    }
    set_app_dir(dir);
}

/// 应用数据目录（**规范化绝对路径**）：冻结值 → 环境变量 `NEBULA_APP_DIR` → 进程当前工作目录。
///
/// 本函数只是「读取」，不会写入冻结值：尚未下发且还未 `$设置工作目录$` 时始终回落到当前工作目录
/// （默认行为：数据落在程序目录）。下发的值可能是相对路径，这里统一规范化成绝对路径，
/// 避免工作目录变化后同一个相对字符串指向别处。
pub fn app_dir() -> String {
    let frozen = app_dir_slot().lock().unwrap().clone();
    let raw = if !frozen.trim().is_empty() {
        frozen
    } else if let Some(p) = app_dir_env() {
        p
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

/// 应用数据目录（PathBuf）。
pub fn app_dir_path() -> PathBuf {
    PathBuf::from(app_dir())
}

/// 目录名 `base` 是否为账号根目录下的固定子目录（含网站目录前缀）。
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

/// 某词库的私有目录「相对应用数据目录」的路径（正斜杠分隔），供 `$引入` / 资源读取与越界校验共用：
///   - 词库位于账号目录内时取 `<账号相对路径>/<私有目录名>`（每个账号各自独立、互不可见的私有目录）；
///   - 其余（词库本就在私有目录、库目录或全局库目录内，或不在任何账号目录内）取应用数据目录下的私有目录名。
pub fn private_root_rel(dic_path: &str) -> String {
    let name = private_dir_name();
    // 词库已在私有目录（`private/xxx/main.n`）、库目录（`package/<库名>/main.n`）或全局库目录
    // （`lib/xxx.n`，后两者与私有目录同级）内时，私有目录就是应用数据目录下的那一层，
    // 不能再按账号目录追加一层（否则得到 `private/private`，其内部嵌套的 `$引入` 会被判为越界）。
    let base = crate::imports::normalize_abs(&app_dir_path());
    let abs_p = crate::imports::abs_path_of(dic_path);
    let roots = [
        crate::imports::normalize_abs(&base.join(Path::new(name.as_str()))),
        crate::imports::normalize_abs(&base.join(Path::new(LIB_DIR_NAME))),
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
