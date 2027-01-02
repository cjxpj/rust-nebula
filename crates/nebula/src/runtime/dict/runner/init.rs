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

/// 路径是否为平铺库包目录（`pkg/<库名>`）：是则返回库名。
/// 子包目录（如 `pkg/管理面板/配置`）或库内文件返回 None：它们是库内模块，随会话词库按需重新初始化。
pub(super) fn flat_lib_entry(path: &str) -> Option<String> {
    let lib = crate::runtime::dict::imports::lib_owner_from_path(path)?;
    let lib_abs = crate::runtime::dict::imports::import_target_abs(
        &crate::base::paths::lib_dir(&lib).to_string_lossy(),
    );
    let path_abs = crate::runtime::dict::imports::import_target_abs(path);
    (path_abs == lib_abs).then_some(lib)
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
    crate::host::settings::allow_extensions()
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
    super::gate::is_ready(name)
}

/// 清空「库已初始化 / 模块作用域」记录（热重载 / 测试用），使库入口 `[f]初始化` 可再次执行。
pub fn clear_lib_init_done() {
    if let Ok(mut g) = lib_modules().lock() {
        g.clear();
    }
    if let Ok(mut g) = init_cache().lock() {
        g.clear();
    }
    super::gate::reset();
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::extension::extloader::close_all();
        if let Ok(mut g) = ext_loaded_libs().lock() {
            g.clear();
        }
    }
}

/// 应用当前编译产物登记的 `//@注入`：写入库作用域函数列表变量或目标库公开命名空间。
/// 初始化完成后调用；返回的每条文本都是需要上报的错误。
pub fn apply_injections(data: &BuildValue) -> Vec<String> {
    let mut errors = Vec::new();
    for inj in &data.injections {
        let entry = &inj.entry;
        match &inj.target {
            crate::runtime::core::model::InjectionTarget::Local { var, index } => {
                let lib = entry
                    .owner
                    .as_deref()
                    .or(entry.source_lib.as_deref())
                    .map(str::to_string)
                    .or_else(|| lib_name_of_path(entry.source_path.as_ref()));
                let Some(lib) = lib else {
                    errors.push(format!(
                        "注入失败：函数「{}」不属于任何库，库作用域函数列表（{}）只能在库内使用",
                        entry.trigger,
                        crate::lang::types::FUNC_LIST_TYPE
                    ));
                    continue;
                };
                let module = lib_module(&lib);
                if let Err(e) = insert_func_list_entry(&module, &lib, var, index, entry, false) {
                    errors.push(e);
                }
            }
            crate::runtime::core::model::InjectionTarget::Library { lib, name } => {
                let module = lib_module(lib);
                if let Err(e) = insert_lib_export(&module, lib, name, entry) {
                    errors.push(e);
                }
            }
            crate::runtime::core::model::InjectionTarget::LibraryList { lib, var, index } => {
                let module = lib_module(lib);
                if let Err(e) = insert_func_list_entry(&module, lib, var, index, entry, true) {
                    errors.push(e);
                }
            }
        }
    }
    errors
}

fn insert_func_list_entry(
    module: &Arc<Val>,
    lib: &str,
    var: &str,
    index: &str,
    entry: &Arc<crate::runtime::core::model::BuildDic>,
    require_public: bool,
) -> std::result::Result<(), String> {
    use crate::runtime::core::value::{func_list_get, func_list_insert, is_func_list};
    let Some(cur) = module.get_raw(var) else {
        return Err(format!(
            "注入失败：库「{}」没有函数列表变量「{}」（请在库内写 `.{}={}` 或 `pub .{}={}` 声明）",
            lib, var, var, crate::lang::types::FUNC_LIST_TYPE, var, crate::lang::types::FUNC_LIST_TYPE
        ));
    };
    if require_public && !module.is_public_var(var) {
        return Err(format!(
            "注入失败：库「{}」的函数列表变量「{}」是私有的，不能跨库注入（请在目标库写 `pub .{}={}` 声明公开）",
            lib, var, var, crate::lang::types::FUNC_LIST_TYPE
        ));
    }
    if !is_func_list(&cur) {
        return Err(format!(
            "注入失败：库「{}」的变量「{}」不是 {} 类型（只能注入库作用域函数列表变量）",
            lib, var, crate::lang::types::FUNC_LIST_TYPE
        ));
    }
    if let Some(existing) = func_list_get(&cur, index) {
        let same = match existing {
            Value::Func(f) => match &f.body {
                crate::runtime::core::model::FuncBody::Entry(e) => {
                    e.source_path == entry.source_path && e.trigger == entry.trigger
                }
                _ => false,
            },
            _ => false,
        };
        if !same {
            return Err(format!(
                "注入冲突：库「{}」的函数列表 {}.{} 已存在索引「{}」",
                lib, lib, var, index
            ));
        }
        // 同一源函数重新加载：更新为最新编译产物，支持热重载。
        let item = Value::Func(crate::runtime::core::model::FuncBox::from_entry(entry));
        let Some(next) = func_list_insert(&cur, index, item) else {
            return Err(format!(
                "注入失败：库「{}」的变量「{}」不是 {} 类型",
                lib, var, crate::lang::types::FUNC_LIST_TYPE
            ));
        };
        module.set_raw(var, next);
        return Ok(());
    }
    let item = Value::Func(crate::runtime::core::model::FuncBox::from_entry(entry));
    let Some(next) = func_list_insert(&cur, index, item) else {
        return Err(format!(
            "注入失败：库「{}」的变量「{}」不是 {} 类型",
            lib, var, crate::lang::types::FUNC_LIST_TYPE
        ));
    };
    module.set_raw(var, next);
    Ok(())
}

fn insert_lib_export(
    module: &Arc<Val>,
    lib: &str,
    name: &str,
    entry: &Arc<crate::runtime::core::model::BuildDic>,
) -> std::result::Result<(), String> {
    use crate::runtime::core::value::LIB_EXPORTS_KEY;
    let mut map = match module.get_raw(LIB_EXPORTS_KEY) {
        Some(Value::Map(m)) => m.snapshot(),
        _ => indexmap::IndexMap::new(),
    };
    if let Some(existing) = map.get(name) {
        let same = match existing {
            Value::Func(f) => match &f.body {
                crate::runtime::core::model::FuncBody::Entry(e) => {
                    e.source_path == entry.source_path && e.trigger == entry.trigger
                }
                _ => false,
            },
            _ => false,
        };
        if !same {
            return Err(format!(
                "注入冲突：库「{}」的公开命名空间已存在函数「{}」",
                lib, name
            ));
        }
        // 同一源函数重新加载：更新为最新编译产物，支持热重载。
        map.insert(
            name.to_string(),
            Value::Func(crate::runtime::core::model::FuncBox::from_entry(entry)),
        );
        module.set_raw(LIB_EXPORTS_KEY, Value::map(map));
        return Ok(());
    }
    map.insert(
        name.to_string(),
        Value::Func(crate::runtime::core::model::FuncBox::from_entry(entry)),
    );
    module.set_raw(LIB_EXPORTS_KEY, Value::map(map));
    Ok(())
}

/// 取目标库通过 `//@注入 库名 [别名]` 挂到公开命名空间里的函数。
pub fn injected_lib_func(lib: &str, name: &str) -> Option<Arc<crate::runtime::core::model::FuncBox>> {
    use crate::runtime::core::value::LIB_EXPORTS_KEY;
    let module = lib_module_get(lib)?;
    let map = match module.get_raw(LIB_EXPORTS_KEY)? {
        Value::Map(m) => m,
        _ => return None,
    };
    match map.get(name) {
        Some(Value::Func(f)) => Some(f.clone()),
        _ => None,
    }
}

/// 移除单个库的初始化 / 模块作用域记录（运行期卸载库用）。
///
/// 与 [clear_lib_init_done] 的区别：只针对一个库，其它库的运行状态保持不变。
/// 原生扩展由调用方单独 `close_lib`，这里只清运行期标记，使该库下次引入时重新扫描扩展。
pub fn clear_lib_runtime(name: &str) {
    if let Ok(mut g) = lib_modules().lock() {
        g.remove(name);
    }
    // init_cache 的 key 是词库入口路径（fingerprint = d.path），不是库名：
    // 按该库目录前缀过滤，确保库内所有 .n 的初始化快照都被清掉。
    let dir = format!(
        "{}/",
        crate::base::paths::lib_dir(name).to_string_lossy().replace('\\', "/")
    );
    if let Ok(mut g) = init_cache().lock() {
        g.retain(|k, _| !k.replace('\\', "/").starts_with(&dir));
    }
    super::gate::remove(name);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(mut g) = ext_loaded_libs().lock() {
            g.remove(name);
        }
    }
}
