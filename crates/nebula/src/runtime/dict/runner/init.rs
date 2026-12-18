use super::*;

pub(super) struct InitSnapshot {
    pub(super) out: String,
    pub(super) vars: HashMap<String, Value>,
    pub(super) halt: bool,
}

pub(super) fn init_cache() -> &'static Mutex<HashMap<String, InitSnapshot>> {
    static C: OnceLock<Mutex<HashMap<String, InitSnapshot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 已执行过初始化的库名（进程级）：库入口 [f]初始化 只执行一次，之后全局共享。
pub(super) fn init_libs_done() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 已执行过初始化的平铺库入口（进程级）：直接执行库入口文件（机器人重载 / 沙箱回调）时，
/// 入口里的 `[f]初始化` 与库首次引入时是同一份，不能再执行一遍。
pub(super) fn entry_init_done() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 路径是否为平铺库入口（`pkg/<库名>/main.n`）：是则返回库名。
/// 子包入口（如 `pkg/管理面板/配置/main.n`）返回 None：它们是库内模块，随会话词库按需重新初始化。
pub(super) fn flat_lib_entry(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if p.file_name()?.to_string_lossy() != "main.n" {
        return None;
    }
    let lib = crate::runtime::dict::imports::lib_owner_from_path(path)?;
    if p.parent()?.file_name()?.to_string_lossy() == lib {
        Some(lib)
    } else {
        None
    }
}

/// 库的模块作用域（进程级单例）。
pub(super) fn lib_modules() -> &'static Mutex<HashMap<String, Arc<Val>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Val>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从词库路径解析所属全局库名：只认 <程序目录>/pkg/<库名>/（含相对虚拟路径）。
pub fn lib_name_of_path(path: &str) -> Option<String> {
    crate::runtime::dict::imports::lib_owner_from_path(path)
}

/// 已尝试加载过扩展的库（进程级幂等；失败也记下，避免每次执行重复扫描）。
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn ext_loaded_libs() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 原生扩展默认不自动加载：DLL 在进程内执行、可完全绕过词库沙箱，
/// 属于供应链信任边界。只有运行期 `ALLOW_EXTENSIONS` 为 true 时才启用。
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn extensions_allowed() -> bool {
    crate::host::settings::bool_of("ALLOW_EXTENSIONS", crate::host::settings::ALLOW_EXTENSIONS)
}

/// 库首次进入运行时加载其私有扩展（<pkg>/<库名>/扩展/）。
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn ensure_lib_extensions(lib: &str) {
    if !extensions_allowed() {
        return;
    }
    {
        let loaded = ext_loaded_libs().lock().unwrap();
        if loaded.contains(lib) {
            return;
        }
    }
    ext_loaded_libs().lock().unwrap().insert(lib.to_string());
    let dir = crate::base::paths::lib_dir(lib);
    if !dir.is_dir() {
        return;
    }
    if let Err(e) = crate::extension::extloader::load_for_lib(lib, &dir) {
        eprintln!("[扩展] 库 {} 加载失败：{}", lib, e);
    }
}

/// wasm 无原生扩展：保持同一调用点，空实现。
#[cfg(target_arch = "wasm32")]
pub(super) fn ensure_lib_extensions(_lib: &str) {}

/// 取（或创建）某库的模块作用域。
pub fn lib_module(name: &str) -> Arc<Val> {
    let mut g = lib_modules().lock().unwrap();
    if let Some(v) = g.get(name) {
        return v.clone();
    }
    let v = Val::arc();
    v.set_module(true);
    let dir = crate::base::paths::lib_dir(name);
    v.set("库目录", Value::Str(dir.to_string_lossy().into_owned()));
    g.insert(name.to_string(), v.clone());
    v
}

/// 库内词库直接写入 `库目录`：路由 / 面板事件 / 子包等执行帧都能读到，
/// 不再只依赖库模块父帧继承。
pub(super) fn set_lib_dir_var(root: &Val, path: &str) {
    let Some(lib) = lib_name_of_path(path) else {
        return;
    };
    let dir = crate::base::paths::lib_dir(&lib);
    root.set_raw("库目录", Value::Str(dir.to_string_lossy().into_owned()));
}

/// 取已存在的库模块作用域（不创建，不存在返回 None）。
pub fn lib_module_get(name: &str) -> Option<Arc<Val>> {
    lib_modules().lock().unwrap().get(name).cloned()
}

/// 库入口的 `[f]初始化` 是否已执行过（`$引入` 与直接启动入口都会登记）。
pub fn lib_entry_initialized(name: &str) -> bool {
    entry_init_done()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(name)
}

/// 清空「库已初始化 / 模块作用域」记录（热重载 / 测试用），使库入口 [f]初始化 可再次执行。
pub fn clear_lib_init_done() {
    #[cfg(not(target_arch = "wasm32"))]
    crate::runtime::dict::startup::clear_started_libraries();
    if let Ok(mut g) = init_libs_done().lock() {
        g.clear();
    }
    if let Ok(mut g) = entry_init_done().lock() {
        g.clear();
    }
    if let Ok(mut g) = lib_modules().lock() {
        g.clear();
    }
    if let Ok(mut g) = init_cache().lock() {
        g.clear();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::extension::extloader::close_all();
        if let Ok(mut g) = ext_loaded_libs().lock() {
            g.clear();
        }
    }
}
