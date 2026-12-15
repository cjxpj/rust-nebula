use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI8, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use crate::error::{EngineError, Result};
use crate::interp::{
    dic_run_entry, dic_run_instrs_boundary, dic_run_instrs_meta_boundary, run_for, run_for_indexed,
};
use crate::model::{BuildValue, ExecCtx, SysState, HEADER_TRIGGER, INIT_TRIGGER, MAIN_TRIGGER};
use crate::parser::build_dic;
use crate::util::split_lines;
use crate::value::{deep_copy, DicVal, Val, Value};

/// _词库路径_ 的静态槽 ID（进程内只登记一次）。
fn path_id() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| crate::value::intern("_词库路径_"))
}

/// 新建变量表并预置 _词库路径_，避免每次函数调用都重复写路径。
fn dic_val_with_path(path: &str) -> DicVal {
    let val = DicVal::new();
    val.scope
        .set_raw_id(path_id(), Value::Str(path.to_string()));
    val
}

/// 函数调用保留变量（触发 / 触发词 / 括号0 / 参数0）的静态槽 ID。
pub(crate) fn reserved_call_ids() -> (u32, u32, u32, u32) {
    static IDS: OnceLock<(u32, u32, u32, u32)> = OnceLock::new();
    *IDS.get_or_init(|| {
        (
            crate::value::intern("触发"),
            crate::value::intern("触发词"),
            crate::value::intern("括号0"),
            crate::value::intern("参数0"),
        )
    })
}

/// 参数N 的静态槽 ID（1 起）；超出预登记范围返回 0，调用方回退字符串接口。
pub(crate) fn param_id(n: usize) -> u32 {
    static IDS: OnceLock<Vec<u32>> = OnceLock::new();
    let ids = IDS.get_or_init(|| {
        (1..=128)
            .map(|i| crate::value::intern(&format!("参数{i}")))
            .collect()
    });
    ids.get(n.saturating_sub(1)).copied().unwrap_or(0)
}

pub(crate) struct CallInstrs {
    pub instrs: Arc<Vec<crate::compile::Instr>>,
    pub skip_line: bool,
}

thread_local! {
    static LAST_INSTRS: RefCell<Option<(Arc<crate::model::BuildDic>, Arc<CallInstrs>)>> =
        const { RefCell::new(None) };
}

thread_local! {
    static EXEC_SOURCES: RefCell<Vec<Arc<str>>> = const { RefCell::new(Vec::new()) };
}

/// 词条来源文件的栈守卫：离开词条时弹出。
pub struct SourcePathGuard {
    pushed: bool,
}

impl Drop for SourcePathGuard {
    fn drop(&mut self) {
        if !self.pushed {
            return;
        }
        EXEC_SOURCES.with(|s| {
            let mut v = s.borrow_mut();
            v.pop();
            if v.capacity() > 256 {
                v.shrink_to(64);
            }
        });
    }
}

/// 进入词条 / 词库正文时记录它的来源文件，供 `@/` 这类「相对当前执行词库」的路径解析。
pub fn enter_source_path(path: &Arc<str>) -> SourcePathGuard {
    if path.is_empty() {
        return SourcePathGuard { pushed: false };
    }
    EXEC_SOURCES.with(|s| s.borrow_mut().push(path.clone()));
    SourcePathGuard { pushed: true }
}

/// 当前执行词条的来源文件；栈空（例如宿主直接调用内置函数）时返回 None。
pub fn current_source_path() -> Option<Arc<str>> {
    EXEC_SOURCES.with(|s| s.borrow().last().cloned())
}

/// 当前来源栈快照（由内到外），供 `@/` 解析跳过自动并入的 `lib/` 函数。
pub fn source_paths() -> Vec<Arc<str>> {
    EXEC_SOURCES.with(|s| s.borrow().clone())
}

/// 取词条字节码（带最近一次调用缓存）。
pub(crate) fn compiled_instrs_cached(
    entry: &Arc<crate::model::BuildDic>,
    env: Arc<crate::lower::FoldEnv>,
) -> Arc<CallInstrs> {
    let cached = LAST_INSTRS.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(k, _)| Arc::ptr_eq(k, entry))
            .map(|(_, v)| v.clone())
    });
    match cached {
        Some(v) => v,
        None => {
            let instrs = entry.compiled_instrs(env);
            let v = Arc::new(CallInstrs {
                skip_line: !crate::vm::uses_line_var(&instrs),
                instrs,
            });
            LAST_INSTRS.with(|c| *c.borrow_mut() = Some((entry.clone(), v.clone())));
            v
        }
    }
}

/// 当前变量表里的词库路径是否可能属于库目录（不做字符串克隆）。
pub(crate) fn path_maybe_lib(v: &Val) -> bool {
    v.str_contains_any_id(path_id(), &["/pkg/", "pkg/", "\\pkg\\"])
}

static DISK_CACHE_OVERRIDE: AtomicI8 = AtomicI8::new(0);

/// 注入磁盘编译缓存开关。内存编译缓存默认关闭，由全局变量 `DIC_CACHE_MEM` 开启；
/// 这里只控制编译产物是否读写 `private/.dic_cache`。
pub fn set_disk_cache(enabled: Option<bool>) {
    DISK_CACHE_OVERRIDE.store(
        match enabled {
            Some(true) => 1,
            Some(false) => -1,
            None => 0,
        },
        Ordering::Relaxed,
    );
}

/// 当前是否启用磁盘编译缓存（默认关闭，由宿主显式开启）。
pub fn disk_cache_enabled() -> bool {
    DISK_CACHE_OVERRIDE.load(Ordering::Relaxed) == 1
}

/// 初始化编译缓存：关闭磁盘缓存时清掉上次留下的缓存文件，内存层按 `DIC_CACHE_MEM` 重新积累。
pub fn init_dic_cache() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if !disk_cache_enabled() {
            crate::imports::clear_dic_cache(&crate::imports::dic_cache_dir());
        }
    });
}

/// 编译词库并接入分层缓存：内存临时层 → 常驻层 → 磁盘；命中即复用，未命中则编译。
/// 内存层由全局变量 `DIC_CACHE_MEM` 控制（默认关闭），磁盘层由 [disk_cache_enabled] 控制。
fn build_dic_cached(
    path: &str,
    lines: &[String],
    main_hash: &str,
    allow_cache: bool,
    keep_tests: bool,
) -> Arc<BuildValue> {
    init_dic_cache();

    let norm_path = crate::imports::import_file_path(path, &crate::layout::private_root_rel(path));
    let package_main = crate::imports::package_main_dir(path).is_some();
    let build = || {
        let mut v = if keep_tests {
            crate::parser::build_dic_with_tests(path, lines)
        } else if package_main {
            // main.n 所在目录是词库包：按包语义并入同目录全部顶层 .n。
            crate::imports::build_package_from_main(path).unwrap_or_else(|_| build_dic(path, lines))
        } else {
            build_dic(path, lines)
        };
        v.deps.insert(norm_path.clone(), main_hash.to_string());
        v
    };

    // 测试构建不进发布缓存：缓存产物必须是不含 `[测试]` 的发布版本。
    // 宿主会话构建同样不进缓存：产物里嵌着该会话的回调闭包，跨会话复用会让
    // 同名类的实现串到另一个会话去。
    if keep_tests || !allow_cache || crate::imports::scoped_classes_active() {
        return Arc::new(build());
    }

    if let Some(v) = crate::compile_cache::lookup(&norm_path, main_hash) {
        return v;
    }

    let cache_dir = crate::imports::dic_cache_dir_for(path);
    if disk_cache_enabled() {
        if let Some(v) = crate::imports::load_dic_cache(&cache_dir, &norm_path, main_hash) {
            crate::compile_cache::record_disk_hit();
            let data = Arc::new(v);
            crate::compile_cache::insert(&norm_path, main_hash, &cache_dir, data.clone(), true);
            return data;
        }
    }

    let data = Arc::new(build());
    if has_import_error(&data) {
        // 引入目标缺失/损坏的结果既不复用也不落盘：补装库后同样的源码必须重新诊断。
        crate::compile_cache::remove(&norm_path, main_hash);
        crate::imports::remove_dic_cache(&cache_dir, &norm_path);
        return data;
    }
    crate::compile_cache::insert(&norm_path, main_hash, &cache_dir, data.clone(), false);
    data
}

/// 编译结果是否含引入失败（缺库 / 缺入口 / 目标损坏）。
fn has_import_error(v: &BuildValue) -> bool {
    v.warnings.iter().any(|w| {
        w.level == "error"
            && matches!(
                w.code.as_str(),
                crate::diagnostic::code::IMPORT_FAILED | crate::diagnostic::code::IMPORT_ERROR
            )
    })
}

/// 文件指纹未变且内存编译缓存命中时直接复用产物；未命中返回 None 走完整加载。
fn reuse_cached_file(path: &str) -> Option<NebulaDic> {
    let (file_hash, lines) = crate::imports::memoized_file_hash(path)?;
    // 单行文件可能是加密词库，与 from_file_opts 一致：不进缓存。
    if lines == 1 {
        return None;
    }
    init_dic_cache();
    let mut main_hash = file_hash;
    if let Some(extra) = crate::imports::package_hash(path) {
        main_hash = crate::imports::dic_hash(&format!("{main_hash}{extra}"));
    }
    let dic_path = if crate::imports::package_main_dir(path).is_some() {
        crate::imports::abs_path_of(path)
            .to_string_lossy()
            .into_owned()
    } else {
        path.to_string()
    };
    // 缓存键与 build_dic_cached 保持完全一致，否则永远命不中。
    let norm_path =
        crate::imports::import_file_path(&dic_path, &crate::layout::private_root_rel(&dic_path));
    let data = crate::compile_cache::lookup(&norm_path, &main_hash)?;
    Some(NebulaDic::from_shared(&dic_path, data))
}

pub struct NebulaDic {
    pub data: Arc<BuildValue>,
    pub path: String,
    pub val: DicVal,
    lib_name: OnceLock<Option<String>>,
}

impl NebulaDic {
    /// 当前词库是否处于沙箱执行态（自身标记或继承自调用方/全局沙箱）。
    pub fn sandboxed(&self) -> bool {
        self.data.sandboxed()
    }

    /// 所属库名（<数据目录>/pkg/<库名>/...）；非库路径返回 None。
    pub fn lib_name(&self) -> Option<&str> {
        self.lib_name
            .get_or_init(|| lib_name_of_path(&self.path))
            .as_deref()
    }

    /// 本词库已编译的 Cranelift 原生代码块数量（未启用 jit / 未编译时为 0）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub fn jit_compiled(&self) -> u32 {
        self.data.jit_compiled()
    }

    /// 从源码文本编译（按内容指纹接入编译缓存；剥离 `[测试]` 词条）。
    pub fn from_text(path: &str, text: &str) -> NebulaDic {
        let lines = crate::util::split_lines(text.as_bytes());
        NebulaDic::from_lines_hashed(path, &lines, &crate::imports::dic_hash(text), true, false)
    }

    /// 从源码文本编译并保留 `[测试]` 词条（测试运行器专用，不进发布缓存）。
    pub fn from_text_with_tests(path: &str, text: &str) -> NebulaDic {
        let lines = crate::util::split_lines(text.as_bytes());
        NebulaDic::from_lines_hashed(path, &lines, &crate::imports::dic_hash(text), false, true)
    }

    /// 从词法行编译（不接入编译缓存；调用方无法提供原始字节指纹）。
    pub fn from_lines(path: &str, lines: &[String]) -> NebulaDic {
        let data = build_dic(path, lines);
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 从词法行编译，并携带原始字节的内容指纹（内部使用）。
    fn from_lines_hashed(
        path: &str,
        lines: &[String],
        main_hash: &str,
        allow_cache: bool,
        keep_tests: bool,
    ) -> NebulaDic {
        let data = build_dic_cached(path, lines, main_hash, allow_cache, keep_tests);
        NebulaDic {
            data,
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 由已编译的 BuildValue 构造（用于 $编译词库$ 产物 / 创建服务器 编译数据）。
    pub fn from_build_value(path: &str, data: BuildValue) -> NebulaDic {
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 由共享的已编译产物构造（指针等场景复用编译结果，避免重复编译）。
    pub fn from_shared(path: &str, data: Arc<BuildValue>) -> NebulaDic {
        NebulaDic {
            data,
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 取可独立修改的编译产物；命中共享内存缓存时先浅拷贝一份，缓存本身保持只读。
    pub fn build_mut(&mut self) -> &mut BuildValue {
        if Arc::get_mut(&mut self.data).is_none() {
            let copy = self.data.detached();
            self.data = Arc::new(copy);
        }
        Arc::get_mut(&mut self.data).expect("刚替换的编译产物应为独占引用")
    }

    /// 从文件加载（按文件内容指纹接入编译缓存；单行文件可能是加密词库，跳过缓存）。
    pub fn from_file(path: &str) -> Result<NebulaDic> {
        NebulaDic::from_file_opts(path, false)
    }

    /// 从文件加载并保留 `[测试]` 词条（测试运行器专用）。
    pub fn from_file_with_tests(path: &str) -> Result<NebulaDic> {
        NebulaDic::from_file_opts(path, true)
    }

    fn from_file_opts(path: &str, keep_tests: bool) -> Result<NebulaDic> {
        // `@/` 按调用方词库的资源根展开：加载后的路径就是真实绝对路径，
        // 词条来源、库归属与相对引入都按它解析。
        let resolved = crate::funcs::expand_at_path(path);
        let path = resolved.as_str();
        // 热路径（路由 / 网页词库按请求加载）：文件指纹未变且内存缓存命中时直接复用，
        // 跳过全文读取、sha256 与词法分析。
        if !keep_tests && !crate::imports::scoped_classes_active() {
            if let Some(dic) = reuse_cached_file(path) {
                return Ok(dic);
            }
        }
        let bytes =
            std::fs::read(path).or_else(|e| crate::imports::read_app_bytes(path).ok_or(e))?;
        let lines = split_lines(&bytes);
        // 词库包的缓存指纹要覆盖同目录其余 .n，否则改动兄弟文件时内存 / 磁盘缓存不刷新。
        let mut main_hash = crate::imports::dic_hash_bytes(&bytes);
        if let Some(extra) = crate::imports::package_hash(path) {
            main_hash = crate::imports::dic_hash(&format!("{main_hash}{extra}"));
        }
        let allow_cache = lines.len() != 1 && !keep_tests;
        // 词库包按目录编译时条目来源是绝对路径；dic.path 也用绝对路径，
        // 广播查找（prefer_path）才能命中入口文件自己的词条。
        let dic_path = if crate::imports::package_main_dir(path).is_some() {
            crate::imports::abs_path_of(path)
                .to_string_lossy()
                .into_owned()
        } else {
            path.to_string()
        };
        Ok(NebulaDic::from_lines_hashed(
            &dic_path,
            &lines,
            &main_hash,
            allow_cache,
            keep_tests,
        ))
    }

    /// 以引擎同一套执行逻辑运行 [函数]词库信息 正文，返回其变量表。
    fn run_info_vars(&self) -> Result<std::collections::HashMap<String, crate::value::Value>> {
        let data = self.data.clone();
        let entry = data.dic_funcs.get("函数").and_then(|v| {
            v.iter()
                .find(|d| d.trigger == "词库信息" && d.owner.is_none())
                .cloned()
        });
        let Some(entry) = entry else {
            return Err(EngineError::new("词库未定义 [函数]词库信息"));
        };
        let p = Val::arc();
        p.set_parent(Some(self.val.root()));
        let dv = DicVal { scope: p };
        let ctx = ExecCtx {
            dic: data.clone(),
            val: dv,
            sys: SysState::new(),
            output: crate::model::SingleValue::arc(),
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner: None,
            caller_p: None,
        };
        data.apply_resources(&ctx.val.scope);
        let _ = dic_run_entry(&ctx, &entry);
        let mut vars = ctx.val.root().get_all();
        for (k, v) in ctx.val.scope.get_all() {
            vars.insert(k, v);
        }
        Ok(vars)
    }

    /// 静态读取 [函数]词库信息 的名称 / 描述 / 价格： 以引擎同一套执行逻辑运行 [函数]词库信息 正文，再读取局部变量（名称/描述/价格）。
    pub fn read_info(&self) -> Result<serde_json::Value> {
        let vars = self.run_info_vars()?;
        let name = vars
            .get("名称")
            .map(crate::util::any_to_string)
            .unwrap_or_default();
        let desc = vars
            .get("描述")
            .map(crate::util::any_to_string)
            .unwrap_or_default();
        let price_str = vars
            .get("价格")
            .map(crate::util::any_to_string)
            .unwrap_or_default();
        let mut price: i64 = 0;
        if !price_str.trim().is_empty() {
            match price_str.trim().parse::<i64>() {
                Ok(p) if p >= 0 => price = p,
                _ => return Err(EngineError::new("价格必须是不小于 0 的整数")),
            }
        }
        Ok(serde_json::json!({ "name": name, "desc": desc, "price": price }))
    }

    /// 静态读取 [函数]词库信息 的全部变量（值统一转字符串）， 供插件在「名称 / 描述 / 价格」之外携带自定义元信息（如 版本 / 菜单 / 路由 / 接口）。
    pub fn read_info_all(&self) -> Result<serde_json::Value> {
        let vars = self.run_info_vars()?;
        let mut m = serde_json::Map::new();
        for (k, v) in vars {
            m.insert(k, serde_json::Value::String(crate::util::any_to_string(&v)));
        }
        Ok(serde_json::Value::Object(m))
    }

    /// 静态读取词库头部 [函数]词库信息（读取失败时返回空信息）。
    pub fn info(&self) -> serde_json::Value {
        self.read_info()
            .unwrap_or_else(|_| serde_json::json!({ "name": "", "desc": "", "price": 0 }))
    }
}

struct InitSnapshot {
    out: String,
    vars: HashMap<String, Value>,
    halt: bool,
}

fn init_cache() -> &'static Mutex<HashMap<String, InitSnapshot>> {
    static C: OnceLock<Mutex<HashMap<String, InitSnapshot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 已执行过初始化的库名（进程级）：库入口 [f]初始化 只执行一次，之后全局共享。
fn init_libs_done() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 已执行过初始化的平铺库入口（进程级）：直接执行库入口文件（机器人重载 / 沙箱回调）时，
/// 入口里的 `[f]初始化` 与库首次引入时是同一份，不能再执行一遍。
fn entry_init_done() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 路径是否为平铺库入口（`pkg/<库名>/main.n`）：是则返回库名。
/// 子包入口（如 `pkg/管理面板/配置/main.n`）返回 None：它们是库内模块，随会话词库按需重新初始化。
fn flat_lib_entry(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if p.file_name()?.to_string_lossy() != "main.n" {
        return None;
    }
    let lib = crate::imports::lib_owner_from_path(path)?;
    if p.parent()?.file_name()?.to_string_lossy() == lib {
        Some(lib)
    } else {
        None
    }
}

/// 库的模块作用域（进程级单例）。
fn lib_modules() -> &'static Mutex<HashMap<String, Arc<Val>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Val>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从词库路径解析所属全局库名：只认 <程序目录>/pkg/<库名>/（含相对虚拟路径）。
pub fn lib_name_of_path(path: &str) -> Option<String> {
    crate::imports::lib_owner_from_path(path)
}

/// 已尝试加载过扩展的库（进程级幂等；失败也记下，避免每次执行重复扫描）。
#[cfg(not(target_arch = "wasm32"))]
fn ext_loaded_libs() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 原生扩展默认不自动加载：DLL 在进程内执行、可完全绕过词库沙箱，
/// 属于供应链信任边界。只有运行期 `ALLOW_EXTENSIONS` 为 true 时才启用。
#[cfg(not(target_arch = "wasm32"))]
fn extensions_allowed() -> bool {
    crate::settings::bool_of("ALLOW_EXTENSIONS", crate::settings::ALLOW_EXTENSIONS)
}

/// 库首次进入运行时加载其私有扩展（<pkg>/<库名>/扩展/）。
#[cfg(not(target_arch = "wasm32"))]
fn ensure_lib_extensions(lib: &str) {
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
    let dir = crate::layout::lib_dir(lib);
    if !dir.is_dir() {
        return;
    }
    if let Err(e) = crate::extloader::load_for_lib(lib, &dir) {
        eprintln!("[扩展] 库 {} 加载失败：{}", lib, e);
    }
}

/// wasm 无原生扩展：保持同一调用点，空实现。
#[cfg(target_arch = "wasm32")]
fn ensure_lib_extensions(_lib: &str) {}

/// 取（或创建）某库的模块作用域。
pub fn lib_module(name: &str) -> Arc<Val> {
    let mut g = lib_modules().lock().unwrap();
    if let Some(v) = g.get(name) {
        return v.clone();
    }
    let v = Val::arc();
    v.set_module(true);
    let dir = crate::layout::lib_dir(name);
    v.set("库目录", Value::Str(dir.to_string_lossy().into_owned()));
    g.insert(name.to_string(), v.clone());
    v
}

/// 库内词库直接写入 `库目录`：路由 / 面板事件 / 子包等执行帧都能读到，
/// 不再只依赖库模块父帧继承。
fn set_lib_dir_var(root: &Val, path: &str) {
    let Some(lib) = lib_name_of_path(path) else {
        return;
    };
    let dir = crate::layout::lib_dir(&lib);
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
    crate::startup::clear_started_libraries();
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
        crate::extloader::close_all();
        if let Ok(mut g) = ext_loaded_libs().lock() {
            g.clear();
        }
    }
}

struct Prepared {
    ctx: ExecCtx,
}

#[derive(Clone)]
pub struct RunCancel {
    sys: Arc<SysState>,
}

impl Default for RunCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl RunCancel {
    pub fn new() -> RunCancel {
        RunCancel {
            sys: SysState::new(),
        }
    }
    /// 置位取消标志。
    pub fn cancel(&self) {
        self.sys.cancel.store(true, Ordering::Relaxed);
    }
    /// 是否已取消。
    pub fn cancelled(&self) -> bool {
        self.sys.cancel.load(Ordering::Relaxed)
    }
}

/// 以指定局部变量表 P 准备执行实例（dic_run 传入全新的 P；「继承/互通」由 dic_run_with_p 注入调用方变量）。
fn prepare_with_p(d: &NebulaDic, trigger: &str, p: Arc<Val>) -> Prepared {
    prepare_with_p_sys(d, trigger, p, SysState::new())
}

/// 以指定局部变量表 P 与外部系统状态（携带取消标志）准备执行实例。
fn prepare_with_p_sys(d: &NebulaDic, trigger: &str, p: Arc<Val>, sys: Arc<SysState>) -> Prepared {
    let data = d.data.clone();
    let idx = data.get_trigger_index();
    let matched_trigger = run_for_indexed(&idx, &data.dic, trigger, 0)
        .map(|(_, mt, _)| mt)
        .unwrap_or_default();
    prepare_ctx(d, trigger, &matched_trigger, p, sys)
}

/// 准备直接执行脚本的实例：不查触发词表，触发 恒为空串。
fn prepare_script(d: &NebulaDic, p: Arc<Val>) -> Prepared {
    prepare_ctx(d, "", "", p, SysState::new())
}

/// 构造执行上下文：写入 触发词 / 触发 并应用资源。
fn prepare_ctx(
    d: &NebulaDic,
    trigger: &str,
    matched_trigger: &str,
    p: Arc<Val>,
    sys: Arc<SysState>,
) -> Prepared {
    let data = d.data.clone();
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root().set_raw_id(pid, Value::Str(d.path.clone()));
    }

    let root = d.val.root();
    let own_lib = lib_name_of_path(&d.path);
    if let Some(lib) = &own_lib {
        ensure_lib_extensions(lib);
        let module = lib_module(lib);
        // 根帧就是库模块时跳过，避免父帧自引用导致变量查找无限递归。
        if !Arc::ptr_eq(&root, &module) {
            root.set_parent(Some(module));
        }
    }
    // 库内词库逐个直写 `库目录`，供 `%库目录%` 在路由 / 面板事件 / 子包里直接使用。
    set_lib_dir_var(&root, &d.path);
    let mut modules: Vec<(String, Arc<Val>)> = Vec::new();
    for lib in d.data.lib_names() {
        ensure_lib_extensions(&lib);
        let m = lib_module(&lib);
        if !std::sync::Arc::ptr_eq(&m, &root) {
            modules.push((lib.clone(), m));
        }
    }
    root.set_modules(modules);
    if p.parent().is_none() {
        p.set_parent(Some(root));
    }

    let dv = DicVal { scope: p };

    dv.scope.set("触发词", Value::Str(trigger.to_string()));
    dv.scope
        .set("触发", Value::Str(matched_trigger.to_string()));

    let ctx = ExecCtx {
        dic: data.clone(),
        val: dv,
        sys,
        output: crate::model::SingleValue::arc(),
        trigger: true,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: None,
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);

    Prepared { ctx }
}

fn fingerprint(d: &NebulaDic) -> String {
    if d.data.deps.is_empty() {
        return d.path.clone();
    }
    let mut keys: Vec<&String> = d.data.deps.keys().collect();
    keys.sort();
    let mut b = String::new();
    for k in keys {
        b.push_str(k);
        b.push('=');
        b.push_str(&d.data.deps[k]);
        b.push(';');
    }
    b
}

fn run_init_once(ctx: &mut ExecCtx, d: &NebulaDic) -> String {
    let inits = ctx.dic.lifecycle_entries(INIT_TRIGGER);
    let libs = ctx.dic.lib_init_entries();
    if inits.is_empty() && libs.is_empty() {
        return String::new();
    }
    let key = fingerprint(d);
    if let Some(snap) = init_cache().lock().unwrap().get(&key) {
        for (k, v) in snap.vars.iter() {
            if ctx.val.root().has(k) {
                continue;
            }
            ctx.val.root().set(k, deep_copy(v));
        }
        if snap.halt {
            ctx.set_stop(true);
        }
        return snap.out.clone();
    }

    let mut out = String::new();
    // 引入库把各入口的 `[f]初始化` 并进同一词库：按并入顺序在同一个变量
    // 作用域里逐个执行；同一个文件被多条引入链重复带入时只执行一次。
    let mut seen: HashSet<String> = HashSet::new();
    for entry in inits {
        let src = entry.source_path.to_string();
        if !src.is_empty() && !seen.insert(src.clone()) {
            continue;
        }
        // 直接执行库入口文件（重载 / 沙箱）时，[f]初始化 与库首次引入时是同一份，只跑一次。
        if let Some(lib) = flat_lib_entry(&src) {
            if !entry_init_done().lock().unwrap().insert(lib) {
                continue;
            }
        }
        ctx.owner = entry.owner.clone();
        let o = dic_run_entry(ctx, &entry);
        if !o.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&o);
        }
        if ctx.cancelled() || ctx.stop() {
            break;
        }
    }
    let outer_p = ctx.val.scope.clone();
    // 先跑各库头部（顶层变量 / [JSON] 结构体常量），再跑库 [f]初始化：
    // 初始化里的函数调用会用到头部的结构体常量，头部词条在解析时排在文件末尾，不能只按原顺序。
    let mut ordered: Vec<(String, Arc<crate::model::BuildDic>, bool)> = libs
        .iter()
        .filter(|(_, _, is_header)| *is_header)
        .cloned()
        .collect();
    ordered.extend(libs.iter().filter(|(_, _, is_header)| !*is_header).cloned());
    for (lib, entry, is_header) in ordered {
        ensure_lib_extensions(&lib);
        let body_hash = crate::imports::dic_hash_bytes(entry.text.join("\n").as_bytes());
        let done_key = if is_header {
            format!("{}::header::{}", lib, body_hash)
        } else {
            format!("{}::{}", lib, body_hash)
        };
        if !init_libs_done().lock().unwrap().insert(done_key) {
            continue;
        }
        // 库入口的初始化已经跑过：之后直接执行该入口文件（重载 / 沙箱）时不再重复。
        if !is_header {
            entry_init_done().lock().unwrap().insert(lib.clone());
        }
        let dir = crate::layout::lib_dir(&lib);
        let dir_text = dir.to_string_lossy().into_owned();
        ctx.owner = entry.owner.clone();
        let module = lib_module(&lib);
        module.set("库目录", Value::Str(dir_text));
        ctx.val.scope = module.clone();
        let o = dic_run_entry(ctx, &entry);
        ctx.val.scope = outer_p.clone();
        if !o.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&o);
        }
        if ctx.cancelled() || ctx.stop() {
            break;
        }
    }
    if ctx.cancelled() {
        return out;
    }
    let mut snap_vars = ctx.val.root().clone_deep().get_all();
    snap_vars.remove("库目录");
    let snap = InitSnapshot {
        out: out.clone(),
        vars: snap_vars,
        halt: ctx.stop(),
    };
    init_cache().lock().unwrap().insert(key, snap);
    out
}

/// 构建期装饰器的共享作用域：先执行本文件的 `[f]初始化`，装饰器随后在同一作用域里执行。
///
/// 只跑本文件自己的初始化：引入库的初始化已改名成 `库初始化::<库名>`，不在这里执行。
pub(crate) fn decorator_scope(d: &NebulaDic) -> Arc<Val> {
    let root = d.val.root();
    // 只挂 `库目录`，不接库模块父帧：装饰器是构建期行为，读写都留在本次求值作用域里，
    // 不会把半成品状态写进进程级库模块。
    set_lib_dir_var(&root, &d.path);
    let inits = d.data.lifecycle_entries(INIT_TRIGGER);
    if inits.is_empty() {
        return root;
    }
    let ctx = decorator_ctx(d, None, root.clone());
    let _func_index =
        crate::template::enter_func_index(d.data.get_func_index(), d.data.clone(), root.clone());
    for entry in inits {
        if entry.owner.is_some() {
            continue;
        }
        let _ = dic_run_entry(&ctx, &entry);
    }
    root
}

/// 在装饰器共享作用域里执行 `[装饰器]名称`，返回正文输出。
///
/// `[装饰器:变量名]` 声明的变量是装饰器局部变量：执行正文前写入当前被装饰函数指针，
/// 与 `[f]初始化` 里的同名模块变量（如 `.f:[]`）互不覆盖；正文需要收集时自行写 `.f+:%变量名%`。
pub(crate) fn call_decorator(
    d: &NebulaDic,
    func: &str,
    args: &[String],
    target: &Arc<crate::model::BuildDic>,
) -> Option<String> {
    let entry = lookup_func_in(&d.data, func, args.len(), "装饰器", d.lib_name(), &d.path)?;
    let root = d.val.root();
    bind_decorator_params(&root, &entry, func, args);
    let frame = Val::arc();
    frame.set_call_frame(true);
    frame.set_parent(Some(root.clone()));
    if let Some(var) = entry.pointer_var.as_deref() {
        frame.set(var, Value::Func(crate::model::FuncBox::from_entry(target)));
    }
    let ctx = decorator_ctx(d, entry.owner.clone(), frame.clone());
    let _func_index =
        crate::template::enter_func_index(d.data.get_func_index(), d.data.clone(), root.clone());
    let _dbg_src = crate::debug::enter_source(&entry.source_path);
    let _source = enter_source_path(&entry.source_path);
    let out = dic_run_entry(&ctx, &entry);
    // 装饰器正文新建到局部的普通变量仍回写到共享作用域（指针变量本身除外）。
    for (k, v) in frame.get_all() {
        if k == "_成员值_" || entry.pointer_var.as_deref() == Some(k.as_str()) {
            continue;
        }
        root.set(&k, v);
    }
    Some(out)
}

/// 装饰器实参按 `参数N` 落位，并按声明把命名参数写进共享作用域。
fn bind_decorator_params(
    scope: &Arc<Val>,
    entry: &crate::model::BuildDic,
    func: &str,
    args: &[String],
) {
    scope.set("触发词", Value::Str(func.to_string()));
    scope.set("触发", Value::Str(func.to_string()));
    scope.set("括号0", Value::Str(args.join(" ")));
    for (i, a) in args.iter().enumerate() {
        let id = param_id(i + 1);
        if id != 0 {
            scope.set_id(id, Value::Str(a.clone()));
        } else {
            scope.set(&format!("参数{}", i + 1), Value::Str(a.clone()));
        }
    }
    // 共享作用域跨调用复用：声明了但没传的位置补空，避免读到上一个装饰器的实参。
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        for i in (args.len() + 1)..=cap {
            let id = param_id(i);
            if id != 0 {
                scope.set_id(id, Value::Str(String::new()));
            } else {
                scope.set(&format!("参数{}", i), Value::Str(String::new()));
            }
        }
    }
    let spec = crate::inputs::parse_param_spec(&entry.param_rule);
    if !spec.is_named() {
        return;
    }
    for (i, p) in spec.names.iter().enumerate() {
        let pos = format!("参数{}", i + 1);
        let provided = scope.get(&pos);
        let value = provided.unwrap_or_else(|| Value::Str(p.default.clone().unwrap_or_default()));
        scope.set(&p.name, value);
    }
    if let Some(rest) = &spec.rest {
        let items: Vec<Value> = args
            .iter()
            .skip(spec.names.len())
            .cloned()
            .map(Value::Str)
            .collect();
        scope.set(&rest.name, Value::list(items));
    }
}

/// 装饰器求值用的执行上下文：局部帧用于局部指针变量，父帧是共享作用域。
fn decorator_ctx(d: &NebulaDic, owner: Option<Arc<str>>, scope: Arc<Val>) -> ExecCtx {
    ExecCtx {
        dic: d.data.clone(),
        val: DicVal { scope },
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner,
        caller_p: None,
    }
}

fn run_middleware(ctx: &mut ExecCtx) -> String {
    // 词库包（一个目录 = 一个包）里每个 `.n` 都可能带自己的头部；
    // 按包语义全部执行，否则只有排序最前的那个文件的顶层声明生效。
    let entries = ctx.dic.lifecycle_entries(HEADER_TRIGGER);
    if entries.is_empty() {
        return String::new();
    }
    ctx.dic
        .in_header
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut out = String::new();
    // 包内多个文件常带同一份引入头（例如都 `$引入 数据结构$`）：同 owner + 同文本的纯引入头只执行一次。
    // 含普通语句的头部不去重，保证每个文件里的顶层声明都按包语义各执行一次。
    let mut seen: HashSet<(Option<Arc<str>>, String)> = HashSet::new();
    for entry in entries {
        let import_only = entry.text.iter().all(|l| {
            let t = l.trim();
            t.is_empty() || t.starts_with("//") || t.contains("$引入")
        });
        if import_only && !seen.insert((entry.owner.clone(), entry.text.join("\n"))) {
            continue;
        }
        ctx.owner = entry.owner.clone();
        out.push_str(&dic_run_entry(ctx, &entry));
    }
    ctx.dic
        .in_header
        .store(false, std::sync::atomic::Ordering::Relaxed);
    out
}

/// 执行词库正文（不含超时）。
pub fn dic_run(d: &NebulaDic, trigger: &str) -> String {
    dic_run_with_p(d, trigger, Val::arc())
}

/// 直接执行词库脚本：不做任何触发词匹配，只执行 初始化 与头部（中间件）代码。
pub fn dic_run_script(d: &NebulaDic) -> String {
    let ctx = prepare_script(d, Val::arc()).ctx;
    run_ctx_with(ctx, d, false)
}

pub struct SnapshotRun {
    pub output: String,
    /// 执行帧（函数 / 顶层词条）的变量表。
    pub p: HashMap<String, Value>,
    /// 文件作用域（词库实例根）的变量表。
    pub globals: HashMap<String, Value>,
    /// 所属库模块（pkg/库名）的变量表；不在库里时为空。
    pub lib: HashMap<String, Value>,
    /// 执行的函数 / 触发词名，调试变量列表用它给函数作用域分组。
    pub func: String,
    pub warnings: Vec<crate::model::BuildWarning>,
    pub fell_back: bool,
    pub timed_out: bool,
}

/// 词库所属库模块的变量表（不在 pkg 库里时返回空表）。
fn lib_scope_vars(d: &NebulaDic) -> HashMap<String, Value> {
    lib_name_of_path(&d.path)
        .and_then(|lib| lib_module_get(&lib))
        .map(|module| module.get_all())
        .unwrap_or_default()
}

/// 本次执行实际跑到的函数 / 触发词名（执行帧里的「触发」由引擎写入）。
fn snapshot_func(p: &Arc<Val>, trigger: &str) -> String {
    let name = p.get_str("触发");
    if name.trim().is_empty() {
        trigger.to_string()
    } else {
        name
    }
}

/// 触发词是否有可执行入口：命中正文触发词、本词库自身的主动执行入口 [f]main， 或同名全局函数（[函数]X / [公开函数]X）。
fn trigger_hit(d: &NebulaDic, trigger: &str) -> bool {
    if run_for(&d.data.dic, trigger, 0).is_some() {
        return true;
    }
    if find_global_func(&d.data, trigger).is_some() {
        return true;
    }
    trigger == MAIN_TRIGGER
        && d.data
            .dic_funcs
            .get("函数")
            .map(|v| {
                v.iter()
                    .any(|e| e.trigger == MAIN_TRIGGER && e.owner.is_none())
            })
            .unwrap_or(false)
}

/// 按名查找本词库自身的全局函数词条（[函数]X / [公开函数]X）。
fn find_global_func(data: &BuildValue, name: &str) -> Option<Arc<crate::model::BuildDic>> {
    for category in ["函数", "公开函数"] {
        if let Some(list) = data.dic_funcs.get(category) {
            if let Some(e) = list.iter().find(|e| e.owner.is_none() && e.trigger == name) {
                return Some(e.clone());
            }
        }
    }
    None
}

/// 调试快照运行：执行词库文本并返回输出、局部变量表与实例根变量、编译诊断。
pub fn dic_run_snapshot_timeout(text: &str, trigger: &str, timeout_ms: u64) -> SnapshotRun {
    let d = Arc::new(NebulaDic::from_text("debug.n", text));
    let fell_back = !trigger_hit(&d, trigger);
    let warnings = d.data.warnings.clone();

    if timeout_ms == 0 {
        let p = Val::arc();
        let out = dic_run_with_p(&d, trigger, p.clone());
        let func = snapshot_func(&p, trigger);
        return SnapshotRun {
            output: out,
            p: p.get_all(),
            globals: d.val.get_all(),
            lib: lib_scope_vars(&d),
            func,
            warnings,
            fell_back,
            timed_out: false,
        };
    }

    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let p = Val::arc();
        let out = dic_run_with_p_cancel(&d2, &trigger2, p.clone(), &cancel2);
        let func = snapshot_func(&p, &trigger2);
        let _ = tx.send((out, p.get_all(), d2.val.get_all(), lib_scope_vars(&d2), func));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok((output, p, globals, lib, func)) => SnapshotRun {
            output,
            p,
            globals,
            lib,
            func,
            warnings,
            fell_back,
            timed_out: false,
        },
        Err(_) => {
            cancel.cancel();
            SnapshotRun {
                output: String::new(),
                p: HashMap::new(),
                globals: HashMap::new(),
                lib: HashMap::new(),
                func: trigger.to_string(),
                warnings,
                fell_back,
                timed_out: true,
            }
        }
    }
}

/// 与 `dic_run_timeout` 相同的执行流程，额外返回执行帧与实例根的变量快照。
/// 供已编译并注入过全局变量的词库使用（面板「调试运行」）。
pub fn dic_run_snapshot_timeout_dic(
    d: &Arc<NebulaDic>,
    trigger: &str,
    timeout_ms: u64,
) -> SnapshotRun {
    let fell_back = !trigger_hit(d, trigger);
    let warnings = d.data.warnings.clone();
    if timeout_ms == 0 {
        let p = Val::arc();
        let out = dic_run_with_p(d, trigger, p.clone());
        let func = snapshot_func(&p, trigger);
        return SnapshotRun {
            output: out,
            p: p.get_all(),
            globals: d.val.get_all(),
            lib: lib_scope_vars(d),
            func,
            warnings,
            fell_back,
            timed_out: false,
        };
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let p = Val::arc();
        let out = dic_run_with_p_cancel(&d2, &trigger2, p.clone(), &cancel2);
        let func = snapshot_func(&p, &trigger2);
        let _ = tx.send((out, p.get_all(), d2.val.get_all(), lib_scope_vars(&d2), func));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok((output, p, globals, lib, func)) => SnapshotRun {
            output,
            p,
            globals,
            lib,
            func,
            warnings,
            fell_back,
            timed_out: false,
        },
        Err(_) => {
            cancel.cancel();
            SnapshotRun {
                output: String::new(),
                p: HashMap::new(),
                globals: HashMap::new(),
                lib: HashMap::new(),
                func: trigger.to_string(),
                warnings,
                fell_back,
                timed_out: true,
            }
        }
    }
}

/// 调试运行：按文本执行并返回（输出, 执行帧变量, 实例根变量）。无超时限制。
pub fn dic_run_snapshot(
    text: &str,
    trigger: &str,
) -> Result<(String, HashMap<String, Value>, HashMap<String, Value>)> {
    let r = dic_run_snapshot_timeout(text, trigger, 0);
    Ok((r.output, r.p, r.globals))
}

/// 运行一个词库文件（触发词为空时用 main），返回输出。
pub fn dic_run_file(path: &str, trigger: &str) -> Result<String> {
    let text = std::fs::read_to_string(path).or_else(|e| {
        crate::imports::read_app_text(path)
            .ok_or_else(|| crate::error::EngineError::new(format!("读取词库失败 {}：{}", path, e)))
    })?;
    let trig = if trigger.trim().is_empty() {
        MAIN_TRIGGER
    } else {
        trigger
    };
    Ok(dic_run(&NebulaDic::from_text(path, &text), trig))
}

/// 以指定的局部变量表 P 执行词库正文。
pub fn dic_run_with_p(d: &NebulaDic, trigger: &str, p: Arc<Val>) -> String {
    let ctx = prepare_with_p(d, trigger, p).ctx;
    run_ctx(ctx, d)
}

/// 以外部取消令牌执行词库正文：超时入口用它，取消后解释器在下一个检查点退出。
pub fn dic_run_with_p_cancel(
    d: &NebulaDic,
    trigger: &str,
    p: Arc<Val>,
    cancel: &RunCancel,
) -> String {
    let ctx = prepare_with_p_sys(d, trigger, p, cancel.sys.clone()).ctx;
    run_ctx(ctx, d)
}

/// 执行已准备的上下文：初始化 + 中间件 + 正文。
fn run_ctx(ctx: ExecCtx, d: &NebulaDic) -> String {
    run_ctx_with(ctx, d, true)
}

fn run_ctx_with(ctx: ExecCtx, d: &NebulaDic, run_body: bool) -> String {
    let module_name = lib_name_of_path(&d.path);
    let p = ctx.val.scope.clone();
    if let Some(name) = module_name.as_deref() {
        let m = lib_module(name);
        let root = p.scope_base();
        if root.parent().is_none() && !std::sync::Arc::ptr_eq(&root, &m) {
            root.set_parent(Some(m));
        }
    }
    run_ctx_inner(ctx, d, run_body)
}

fn run_ctx_inner(mut ctx: ExecCtx, d: &NebulaDic, run_body: bool) -> String {
    // 顶层执行创建默认配额；嵌套词库/函数/执行器复用同一份预算。
    let _quota = crate::quota::enter_default();
    // `%函数@名%` 取当前词库的函数值；嵌套执行时随栈恢复上一层函数表。
    let _func_index =
        crate::template::enter_func_index(d.data.get_func_index(), d.data.clone(), ctx.val.root());
    // 取消令牌随执行栈叠加：宿主取消后，阻塞等待（延迟/子进程）在下一个检查点返回。
    let _cancel = crate::cancel::enter(ctx.sys.cancel.clone());
    // 沙箱随调用栈继承：父词库或全局沙箱启用时，派生执行的子词库（执行器/网页词库/指针/函数调用）
    // 在本线程内一律保持路径/网络沙箱态，不能通过新建词库或 设置沙箱 false 降级。
    // 注意：全局沙箱（路径/网络限制）由 guard_call 单独执行，不在这里并入函数禁用名单，
    // 否则 Engine 默认开启全局沙箱会让 创建服务器 等正常启动流程全部被拦。
    let _inherit = crate::sandbox::enter_inherit(d.data.sandbox);
    // 头部（顶层声明 / [JSON] 结构体常量）先于 [f]初始化：初始化里的函数调用会用到这些常量。
    // 头部必须在切到调用帧之前执行，写入才会落到最近的模块作用域。
    // 触发词未命中只表示「没有正文可跑」，头部与 [f]初始化 照常执行：只要词库被执行，它们就在执行范围内。
    let run_middleware = run_middleware(&mut ctx);
    let run_init = run_init_once(&mut ctx, d);
    // 装饰器按 `[装饰器:变量名]` 收集的函数指针列表：初始化里的 `f:[]` 之后填入真实指针。
    d.data.apply_deco_vars(&ctx.val.root());
    // 库正文使用独立调用帧：否则 put_var_slot 会把词条局部变量写进库的共享模块作用域，
    // 同一库的并发请求（如面板静态资源路由）会互相覆盖 `%请求路径%` 这类中间变量。
    if run_body && lib_name_of_path(&d.path).is_some() && !ctx.val.scope.is_call_frame() {
        ctx.val.scope.set_call_frame(true);
    }

    let mut run_dic = String::new();
    if run_body && !ctx.stop() {
        let data = d.data.clone();
        let dv = ctx.val.clone();
        let trigger_now = dv.scope.get_str("触发词");
        let idx = data.get_trigger_index();
        let matched = run_for_indexed(&idx, &data.dic, &trigger_now, 0);
        if let Some((_text, mt, i)) = matched {
            dv.scope.set("触发", Value::Str(mt));
            dv.scope.set_raw("_触发词下标_", Value::Int(i as i64));
            ctx.owner = data.dic.get(i).and_then(|e| e.owner.clone());
            run_dic = match data.dic.get(i) {
                Some(entry) => dic_run_entry(&ctx, entry),
                None => String::new(),
            };
        } else if trigger_now == MAIN_TRIGGER {
            if let Some(entry) = data.dic_funcs.get("函数").and_then(|v| {
                v.iter()
                    .find(|e| e.trigger == MAIN_TRIGGER && e.owner.is_none())
            }) {
                dv.scope.set("触发", Value::Str(MAIN_TRIGGER.to_string()));
                ctx.owner = entry.owner.clone();
                run_dic = dic_run_entry(&ctx, entry);
            }
        } else if !crate::model::is_merge_reserved(&trigger_now) {
            if let Some(entry) = find_global_func(&data, &trigger_now) {
                dv.scope.set("触发", Value::Str(trigger_now.clone()));
                ctx.owner = entry.owner.clone();
                run_dic = dic_run_entry(&ctx, &entry);
            }
        }
    }

    format!("{}{}{}", run_middleware, run_init, run_dic)
}

pub struct RunOutcome {
    pub output: String,
    pub timed_out: bool,
    pub fell_back: bool,
}

/// 带超时执行。timeout_ms == 0 表示不限制。
pub fn dic_run_timeout(d: &Arc<NebulaDic>, trigger: &str, timeout_ms: u64) -> RunOutcome {
    let fell_back = !trigger_hit(d, trigger);
    if timeout_ms == 0 {
        return RunOutcome {
            output: dic_run(d, trigger),
            timed_out: false,
            fell_back,
        };
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let out = dic_run_with_p_cancel(&d2, &trigger2, Val::arc(), &cancel2);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(out) => RunOutcome {
            output: out,
            timed_out: false,
            fell_back,
        },
        Err(_) => {
            cancel.cancel();
            RunOutcome {
                output: String::new(),
                timed_out: true,
                fell_back,
            }
        }
    }
}

/// 执行特殊事件（[事件]触发词）。
pub fn dic_run_event(d: &NebulaDic, event: &str, trigger: &str) -> String {
    dic_run_event_with_p(d, event, trigger, Val::arc())
}

/// 同 [dic_run_event]，但复用调用方传入的局部变量表 p（供执行器读取事件执行后的变量）。
pub fn dic_run_event_with_p(d: &NebulaDic, event: &str, trigger: &str, p: Arc<Val>) -> String {
    let data = d.data.clone();
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root().set_raw_id(pid, Value::Str(d.path.clone()));
    }
    let dv = DicVal { scope: p };
    let entry = run_for(
        data.dic_funcs
            .get(event)
            .map(|v| v.as_slice())
            .unwrap_or(&[]),
        trigger,
        0,
    );
    let hit = entry
        .as_ref()
        .and_then(|(_, _, i)| data.dic_funcs.get(event).and_then(|v| v.get(*i)).cloned());
    let owner = hit.as_ref().and_then(|e| e.owner.clone());
    let module_name = owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| {
            hit.as_ref()
                .and_then(|e| e.source_lib.as_deref())
                .map(str::to_string)
        })
        .or_else(|| lib_name_of_path(&d.path));
    let root = d.val.root();
    set_lib_dir_var(&root, &d.path);
    if let Some(o) = module_name.as_deref() {
        let module = lib_module(o);
        // 根帧就是库模块时跳过，避免父帧自引用。
        if !Arc::ptr_eq(&root, &module) {
            root.set_parent(Some(module));
        }
    }
    if dv.scope.parent().is_none() && !Arc::ptr_eq(&dv.scope, &root) {
        dv.scope.set_parent(Some(root));
    }
    let mt = match &entry {
        Some((_, tt, _)) => tt.clone(),
        None => String::new(),
    };
    dv.scope.set("触发词", Value::Str(trigger.to_string()));
    dv.scope.set("触发", Value::Str(mt));
    let ctx = ExecCtx {
        dic: data.clone(),
        val: dv,
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner,
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);
    let out = match &hit {
        Some(e) => {
            let _dbg_src = crate::debug::enter_source(&e.source_path);
            let _source = enter_source_path(&e.source_path);
            dic_run_instrs_boundary(&ctx, &e.compiled_instrs(data.fold_env()))
        }
        None => String::new(),
    };
    out
}

/// 向词库注入一个带参数规则 L 的原生函数。
pub fn inject_func(
    dic: &mut NebulaDic,
    name: &str,
    l: u32,
    unlimited: bool,
    f: crate::model::NasFunc,
) -> Result<()> {
    let bv = Arc::get_mut(&mut dic.data).ok_or_else(|| {
        EngineError::new("注入原生函数失败：词库编译产物已被共享（Arc 引用数 > 1）")
    })?;
    bv.my_func.insert(
        name.to_string(),
        crate::model::InjectableFunc::new(l, unlimited, f).into_nas(),
    );
    bv.callable_names = std::sync::OnceLock::new();
    bv.fold_env = std::sync::OnceLock::new();
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    bv.func_gen.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// 以私有局部变量表运行 [内部]触发词。
pub fn dic_run_private(dic: &NebulaDic, trigger: &str) -> String {
    dic_run_event(dic, "内部", trigger)
}

/// 一条 `[测试]` 词条的执行结果。
#[derive(Debug, Clone)]
pub struct TestOutcome {
    pub name: String,
    pub passed: bool,
    pub output: String,
    pub error: String,
    pub duration_ms: u128,
}

/// 列出词库中的 `[测试]` 词条（发布编译已剥离时返回空）。
pub fn dic_list_tests(d: &NebulaDic) -> Vec<String> {
    d.data
        .dic_funcs
        .get("测试")
        .map(|list| {
            list.iter()
                .map(|e| test_entry_name(&e.trigger))
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 运行一条 `[测试]` 词条；不存在时返回 None。
pub fn dic_run_test(d: &NebulaDic, name: &str) -> Option<TestOutcome> {
    let entry = d
        .data
        .dic_funcs
        .get("测试")?
        .iter()
        .find(|e| test_entry_name(&e.trigger) == name)?
        .clone();

    // 测试失败标记独立于用户可能使用的 `%报错%`，避免误判。
    let p = Val::arc();
    p.set("测试失败原因", Value::Str(String::new()));
    // 用统一的单调秒：wasm 目标没有 Instant，直接调会 panic。
    let started = crate::util::monotonic_secs();
    let mut ctx = prepare_ctx(d, name, name, p.clone(), SysState::new()).ctx;
    // 测试正文与普通执行一致：`%函数@名%` 取当前词库的函数值。
    let _func_index =
        crate::template::enter_func_index(d.data.get_func_index(), d.data.clone(), ctx.val.root());
    ctx.cur_line
        .store(entry.trigger_line, std::sync::atomic::Ordering::Relaxed);
    let mut output = run_init_once(&mut ctx, d);
    d.data.apply_deco_vars(&ctx.val.root());
    output.push_str(&run_middleware(&mut ctx));
    output.push_str(&dic_run_entry(&ctx, &entry));
    let error = p
        .get("测试失败原因")
        .map(|v| crate::util::any_to_string(&v))
        .unwrap_or_default();
    let passed = error.is_empty() && !ctx.stop();
    Some(TestOutcome {
        name: name.to_string(),
        passed,
        output,
        error,
        duration_ms: ((crate::util::monotonic_secs() - started).max(0.0) * 1000.0) as u128,
    })
}

/// `[测试]名称` 的名称部分。
fn test_entry_name(trigger: &str) -> String {
    trigger.trim().to_string()
}

/// 在已编译词库内按名调用全局函数，返回其输出。
pub fn call_func(d: &NebulaDic, func: &str, args: &[String]) -> String {
    call_func_with_p(d, func, args, Val::arc())
}

/// 指针目标文件指纹：mtime（纳秒）+ 文件大小；任一变化即视为文件已更新。
fn ptr_file_fingerprint(md: &std::fs::Metadata) -> String {
    let t = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}:{}", t, md.len())
}

/// 调用一个指针：执行目标词库文件的函数 / 触发词，arg 注入 %参数1% / %参数%。
pub fn ptr_run(p: &crate::value::PtrRef, arg: &str) -> String {
    ptr_run_with(p, arg, None, &[]).unwrap_or_default()
}

/// 以事件上下文调用指针：额外注入 %事件名% / %事件数据%（arg 仍作为实参）。
pub fn ptr_run_event(p: &crate::value::PtrRef, event: &str, data: &serde_json::Value) -> String {
    ptr_run_event_vars(p, event, data, &[]).unwrap_or_default()
}

/// 以事件上下文调用指针，并额外注入 extra 中的全局变量；失败原因通过 Err 返回。
pub fn ptr_run_event_vars(
    p: &crate::value::PtrRef,
    event: &str,
    data: &serde_json::Value,
    extra: &[(&str, &str)],
) -> std::result::Result<String, String> {
    ptr_run_with(p, &data.to_string(), Some((event, data)), extra)
}

fn ptr_run_with(
    p: &crate::value::PtrRef,
    arg: &str,
    event: Option<(&str, &serde_json::Value)>,
    extra: &[(&str, &str)],
) -> std::result::Result<String, String> {
    let (file, trigger, cache) = match p {
        crate::value::PtrRef::Func {
            file,
            trigger,
            cache,
        } => (file, trigger, cache),
        crate::value::PtrRef::Var { .. } => return Err("指针目标不是函数".to_string()),
    };
    // 指针分派早于普通函数分发，必须在加载目标词库前单独做路径能力检查。
    if !crate::sandbox::check_path(std::path::Path::new(file)) {
        return Err(format!("沙箱模式禁止访问路径：{file}"));
    }
    let md = std::fs::metadata(file).map_err(|_| format!("词库文件缺失：{file}"))?;
    let fp = ptr_file_fingerprint(&md);
    let cached = {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().filter(|(h, _)| h == &fp).map(|(_, d)| d.clone())
    };
    let data = match cached {
        Some(d) => d,
        None => {
            let dic =
                NebulaDic::from_file(file).map_err(|e| format!("词库加载失败：{file}（{e}）"))?;
            let d = dic.data.clone();
            *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((fp, d.clone()));
            d
        }
    };
    let d = NebulaDic::from_shared(file, data);
    d.val.root().set("参数", Value::Str(arg.to_string()));
    d.val.root().set("参数1", Value::Str(arg.to_string()));
    if let Some((name, data)) = event {
        d.val.root().set("事件名", Value::Str(name.to_string()));
        d.val.root().set("事件数据", Value::Str(data.to_string()));
    }
    for (k, v) in extra {
        d.val.root().set(*k, Value::Str((*v).to_string()));
    }
    let has_func = d
        .data
        .dic_funcs
        .values()
        .flatten()
        .any(|e| e.trigger == *trigger && !e.auto_import);
    if has_func {
        let args: Vec<String> = if arg.is_empty() {
            Vec::new()
        } else {
            vec![arg.to_string()]
        };
        Ok(call_func_with_p(&d, trigger, &args, Val::arc()))
    } else {
        Ok(dic_run(&d, trigger))
    }
}

/// 在指定词条类别里按名调用函数（如 `[装饰器]` 只由构建期求值器调用）。
pub fn call_category_func(
    d: &NebulaDic,
    category: &str,
    func: &str,
    args: &[String],
) -> Option<String> {
    let entry = lookup_func_in(&d.data, func, args.len(), category, d.lib_name(), &d.path)?;
    let values: Vec<Value> = args.iter().cloned().map(Value::Str).collect();
    Some(call_entry_with_values_p(
        d,
        &entry,
        func,
        &values,
        Val::arc(),
    ))
}

/// 同 [call_func]，但把调用方传入的变量表 p 作为种子复制进新的函数帧 （如 WS 链路预置的 类型）；函数内赋值不会回写调用方变量表。
pub fn call_func_with_p(d: &NebulaDic, func: &str, args: &[String], p: Arc<Val>) -> String {
    let Some(entry) = lookup_func(&d.data, func, args.len()) else {
        return String::new();
    };
    let values: Vec<Value> = args.iter().cloned().map(Value::Str).collect();
    call_entry_with_values_p(d, &entry, func, &values, p)
}

/// 执行 `[广播函数]` 类别的函数（仅由 `广播 $名称 数据$` 广播使用，返回值丢弃）。
pub fn call_broadcast_func(d: &NebulaDic, func: &str, data: &str, p: Arc<Val>) -> String {
    call_broadcast_func_value(d, func, &Value::Str(data.to_string()), p)
}

/// 同 [call_broadcast_func]，但数据按值传递：`%参数1%` 保留原类型（如服务器对象）。
pub fn call_broadcast_func_value(d: &NebulaDic, func: &str, data: &Value, p: Arc<Val>) -> String {
    // 广播数据可选：无参广播函数按 0 个实参匹配，接收数据的按 1 个实参匹配。
    let Some(entry) = lookup_func_in(&d.data, func, 1, "广播函数", d.lib_name(), &d.path)
        .or_else(|| lookup_func_in(&d.data, func, 0, "广播函数", d.lib_name(), &d.path))
    else {
        return String::new();
    };
    call_entry_with_values_p(d, &entry, func, std::slice::from_ref(data), p)
}

fn call_entry_with_values_p(
    d: &NebulaDic,
    entry: &Arc<crate::model::BuildDic>,
    func: &str,
    args: &[Value],
    p: Arc<Val>,
) -> String {
    let data = d.data.clone();
    let instrs = compiled_instrs_cached(entry, data.fold_env());
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root().set_raw_id(pid, Value::Str(d.path.clone()));
    }
    let frame = Val::arc();
    frame.set_call_frame(true);
    for (k, v) in p.get_all() {
        frame.set_raw(&k, v);
    }
    let root = d.val.root();
    if entry.owner.is_some() {
        if let Some(o) = entry.owner.as_deref() {
            frame.set_parent(Some(lib_module(o)));
        }
    } else {
        if let Some(o) = entry.source_lib.as_deref().or_else(|| d.lib_name()) {
            let module = lib_module(o);
            // 根帧就是库模块时不能再把父帧指向自己，否则变量查找会沿自引用无限递归。
            if root.parent().is_none() && !Arc::ptr_eq(&root, &module) {
                root.set_parent(Some(module));
            }
        }
        frame.set_parent(Some(root));
    }
    let (trigger_id, trigger_word_id, paren0_id, _param0_id) = reserved_call_ids();
    let name_val = Value::Str(func.to_string());
    frame.set_id(trigger_id, name_val.clone());
    frame.set_id(trigger_word_id, name_val);
    frame.set_id(
        paren0_id,
        Value::Str(
            args.iter()
                .map(crate::util::any_to_string)
                .collect::<Vec<_>>()
                .join(" "),
        ),
    );
    for (i, a) in args.iter().enumerate() {
        let id = param_id(i + 1);
        if id != 0 {
            frame.set_id(id, a.clone());
        } else {
            frame.set(&format!("参数{}", i + 1), a.clone());
        }
    }
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        for i in (args.len() + 1)..=cap {
            let id = param_id(i);
            if id != 0 {
                frame.set_id(id, Value::Str(String::new()));
            } else {
                frame.set(&format!("参数{}", i), Value::Str(String::new()));
            }
        }
    }
    let spec = crate::inputs::parse_param_spec(cap_rule);
    if spec.is_named() {
        for (i, p) in spec.names.iter().enumerate() {
            let pos = format!("参数{}", i + 1);
            let provided = match frame.get_raw(&pos) {
                Some(Value::Str(s)) if s.is_empty() => None,
                Some(v) => Some(v),
                None => None,
            };
            let value =
                provided.unwrap_or_else(|| Value::Str(p.default.clone().unwrap_or_default()));
            frame.set(&p.name, value);
        }
        if let Some(rest) = &spec.rest {
            let items: Vec<Value> = args.iter().skip(spec.names.len()).cloned().collect();
            frame.set(&rest.name, Value::List(std::sync::Arc::new(items)));
        }
    }
    if frame.parent().is_none() {
        if let Some(o) = entry.owner.as_deref() {
            frame.set_parent(Some(lib_module(o)));
        } else {
            frame.set_parent(Some(d.val.root()));
        }
    }
    let ctx = ExecCtx {
        dic: data.clone(),
        val: DicVal { scope: frame },
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: entry.owner.clone(),
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);
    // 广播函数 / 函数值入口也要切换函数表：否则函数体里的 `%函数@名%` 取不到同库函数。
    let _func_index =
        crate::template::enter_func_index(data.get_func_index(), data.clone(), ctx.val.root());
    let _dbg_src = crate::debug::enter_source(&entry.source_path);
    let _source = enter_source_path(&entry.source_path);
    dic_run_instrs_meta_boundary(&ctx, &instrs.instrs, instrs.skip_line)
}

/// 按函数名与实参个数查找词条（[call_func] 专用）。
fn lookup_func(data: &BuildValue, func: &str, argc: usize) -> Option<Arc<crate::model::BuildDic>> {
    let idx = data.get_func_index();
    let items = idx.get(func)?;
    let first = items.first().cloned();
    for item in items.iter() {
        let t_name = item.trigger.as_str();
        if t_name != func {
            continue;
        }
        if item.private && item.owner.is_some() {
            continue;
        }
        let rule: &str = if item.param_rule.is_empty() {
            "0"
        } else {
            item.param_rule.as_str()
        };
        if let Some(cap) = crate::inputs::rule_max(rule) {
            if argc > cap {
                return first;
            }
        }
        return Some(item.clone());
    }
    first
}

/// 在指定函数类别（`广播函数` 等）里按名查找词条。
fn lookup_func_in(
    data: &BuildValue,
    func: &str,
    argc: usize,
    category: &str,
    prefer_owner: Option<&str>,
    prefer_path: &str,
) -> Option<Arc<crate::model::BuildDic>> {
    let items = data.dic_funcs.get(category)?;
    let mut fallback = None;
    let mut by_owner = None;
    for item in items {
        let t_name = item.trigger.as_str();
        if t_name != func {
            continue;
        }
        if item.private && item.owner.is_some() {
            continue;
        }
        let rule: &str = if item.param_rule.is_empty() {
            "0"
        } else {
            item.param_rule.as_str()
        };
        if let Some(cap) = crate::inputs::rule_max(rule) {
            if argc > cap {
                continue;
            }
        }
        // 载入某个库的入口文件时，优先执行该文件自己的广播词条：
        // 文件里可能先引入了子库，子库广播词条不能顶替父词条。
        if item.source_path.as_ref() == prefer_path {
            return Some(item.clone());
        }
        let owner = item.owner.as_deref();
        if owner.is_some() && owner == prefer_owner {
            if by_owner.is_none() {
                by_owner = Some(item.clone());
            }
            continue;
        }
        if fallback.is_none() && owner.is_none() {
            fallback = Some(item.clone());
        }
    }
    by_owner.or(fallback)
}

/// 编译检测：返回诊断列表。
pub fn check_dic(path: &str, text: &str) -> Result<Vec<crate::model::BuildWarning>> {
    if text.trim().is_empty() {
        return Err(EngineError::new("词库内容为空"));
    }
    let d = NebulaDic::from_text(path, text);
    Ok(d.data.warnings.clone())
}

/// 严格检测：把“默认静默通过”的告警提升为错误。
///
/// 提升的码：未定义变量 / 未知函数 / 正则字符类误写 / 字符串内嵌调用 /
/// finally 位置错误，以及编译期可证明的类型不匹配 / 缺字段 / 多余字段。
/// 拼写类（NEB0019）仍保持警告，避免把风格问题当成阻断。
pub fn check_dic_strict(path: &str, text: &str) -> Result<Vec<crate::model::BuildWarning>> {
    use crate::diagnostic::code;
    const STRICT: &[&str] = &[
        code::UNDEFINED_VAR,
        code::UNDEFINED_FUNC,
        code::REGEX_CHAR_CLASS,
        code::STRING_CALL,
        code::FINALLY_USAGE,
        code::TYPE_MISMATCH,
        code::MISSING_FIELD,
        code::EXTRA_FIELD,
    ];
    let mut warnings = check_dic(path, text)?;
    for w in &mut warnings {
        if w.level == "warning" && STRICT.iter().any(|c| *c == w.code) {
            w.level = "error".to_string();
        }
    }
    Ok(warnings)
}
