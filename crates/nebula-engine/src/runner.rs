//! 词库加载与执行流水线。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI8, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use crate::error::{EngineError, Result};
use crate::interp::{dic_run_entry, dic_run_instrs, dic_run_instrs_meta, run_for, run_for_indexed};
use crate::model::{
    BuildValue, ExecCtx, SysState, HEADER_TRIGGER, INIT_TRIGGER, MAIN_TRIGGER,
};
use crate::parser::build_dic;
use crate::util::split_lines;
use crate::value::{deep_copy, DicVal, Val, Value};

/// `_词库路径_` 的静态槽 ID（进程内只登记一次）。
fn path_id() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| crate::value::intern("_词库路径_"))
}

/// 新建变量表并预置 `_词库路径_`，避免每次函数调用都重复写路径。
fn dic_val_with_path(path: &str) -> DicVal {
    let val = DicVal::new();
    val.scope
        .set_raw_id(path_id(), Value::Str(path.to_string()));
    val
}

/// 函数调用保留变量（`触发` / `触发词` / `括号0` / `参数0`）的静态槽 ID。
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

/// `参数N` 的静态槽 ID（1 起）；超出预登记范围返回 0，调用方回退字符串接口。
pub(crate) fn param_id(n: usize) -> u32 {
    static IDS: OnceLock<Vec<u32>> = OnceLock::new();
    let ids = IDS.get_or_init(|| {
        (1..=128)
            .map(|i| crate::value::intern(&format!("参数{i}")))
            .collect()
    });
    ids.get(n.saturating_sub(1)).copied().unwrap_or(0)
}

/// 函数词条的预编译指令与执行元信息（循环中反复调用时复用，免去每轮扫描）。
pub(crate) struct CallInstrs {
    pub instrs: Arc<Vec<crate::compile::Instr>>,
    /// 指令序列不引用 `行数`：执行时可跳过每条指令的 `set_line`。
    pub skip_line: bool,
}

thread_local! {
    /// 最近一次函数调用的字节码缓存：同一词条在循环中反复调用时跳过 `Mutex` 取缓存。
    /// 同时持有词条 `Arc`，避免地址复用（ABA）导致命中错误条目。
    static LAST_INSTRS: RefCell<Option<(Arc<crate::model::BuildDic>, Arc<CallInstrs>)>> =
        const { RefCell::new(None) };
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

// ===================== 词库编译缓存开关（.dic_cache） =====================
//
// 开关开启时
// 编译结果落盘到 `private/.dic_cache`（按内容指纹校验），关闭时跳过读写并在启动时清空旧缓存。
// Rust 侧由环境变量 `NEBULA_DIC_CACHE` 或 [`set_dic_cache`] 注入（宿主读取配置后写入）。

/// 缓存开关覆盖：0=未设置（读环境变量），1=强制启用，-1=强制关闭。
static DIC_CACHE_OVERRIDE: AtomicI8 = AtomicI8::new(0);

/// 注入词库编译缓存开关。
/// `None` 表示回退到环境变量 `NEBULA_DIC_CACHE`。
pub fn set_dic_cache(enabled: Option<bool>) {
    DIC_CACHE_OVERRIDE.store(
        match enabled {
            Some(true) => 1,
            Some(false) => -1,
            None => 0,
        },
        Ordering::Relaxed,
    );
}

/// 当前是否启用词库编译缓存。
pub fn dic_cache_enabled() -> bool {
    match DIC_CACHE_OVERRIDE.load(Ordering::Relaxed) {
        1 => true,
        -1 => false,
        _ => match std::env::var("NEBULA_DIC_CACHE") {
            Ok(v) => matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            Err(_) => false,
        },
    }
}

/// 初始化词库编译缓存。
/// 关闭时清空 `private/.dic_cache`，避免旧缓存累积；幂等，宿主可在数据目录确定后调用。
pub fn init_dic_cache() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if !dic_cache_enabled() {
            crate::imports::clear_dic_cache(&crate::imports::dic_cache_dir());
        }
    });
}

/// 编译词库并接入磁盘缓存：开启时先读缓存（命中即返回），未命中则编译并落盘。
/// 关闭时退化为普通编译（仍把主文件登记进 `deps`）。
fn build_dic_cached(
    path: &str,
    lines: &[String],
    main_hash: &str,
    allow_cache: bool,
) -> BuildValue {
    init_dic_cache();

    let norm_path = crate::imports::import_file_path(path, &crate::layout::private_root_rel(path));
    let build = || {
        let mut v = build_dic(path, lines);
        // Rust 的 build_dic 只登记被引入文件。
        v.deps.insert(norm_path.clone(), main_hash.to_string());
        v
    };

    if !allow_cache || !dic_cache_enabled() {
        return build();
    }

    // 缓存目录按词库**原始路径**推导（账号隔离），缓存键仍用规范化路径。
    let cache_dir = crate::imports::dic_cache_dir_for(path);
    if let Some(v) = crate::imports::load_dic_cache(&cache_dir, &norm_path, main_hash) {
        return v;
    }
    let v = build();
    crate::imports::save_dic_cache(&cache_dir, &norm_path, &v, &v.deps);
    v
}

/// 一个已加载的词库。
pub struct NebulaDic {
    pub data: Arc<BuildValue>,
    pub path: String,
    /// 本词库的作用域入口（实例根 / 执行帧；库文件再挂库模块）。
    pub val: DicVal,
    /// 词库路径所属的库名（惰性解析；非库路径为 `None`）。
    lib_name: OnceLock<Option<String>>,
}

impl NebulaDic {
    /// 所属库名（`<数据目录>/pkg/<库名>/...`）；非库路径返回 `None`。
    pub fn lib_name(&self) -> Option<&str> {
        self.lib_name
            .get_or_init(|| lib_name_of_path(&self.path))
            .as_deref()
    }

    /// 本词库已编译的 Cranelift 原生代码块数量（未启用 `jit` / 未编译时为 0）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub fn jit_compiled(&self) -> u32 {
        self.data.jit_compiled()
    }

    /// 从源码文本编译（按内容指纹接入编译缓存）。
    pub fn from_text(path: &str, text: &str) -> NebulaDic {
        let lines = crate::util::split_lines(text.as_bytes());
        NebulaDic::from_lines_hashed(path, &lines, &crate::imports::dic_hash(text), true)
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
    ) -> NebulaDic {
        let data = build_dic_cached(path, lines, main_hash, allow_cache);
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 由已编译的 `BuildValue` 构造（用于 `$编译词库$` 产物 / `创建服务器` 编译数据）。
    /// 词库路径固定为 `服务器`。
    pub fn from_build_value(path: &str, data: BuildValue) -> NebulaDic {
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 由**共享**的已编译产物构造（指针等场景复用编译结果，避免重复编译）。
    pub fn from_shared(path: &str, data: Arc<BuildValue>) -> NebulaDic {
        NebulaDic {
            data,
            path: path.to_string(),
            val: dic_val_with_path(path),
            lib_name: OnceLock::new(),
        }
    }

    /// 从文件加载（按文件内容指纹接入编译缓存；单行文件可能是加密词库，跳过缓存）。
    ///
    /// 磁盘优先；文件缺失时回退插件内嵌的库种子（`pkg/<库名>/<相对路径>`，不落盘）。
    pub fn from_file(path: &str) -> Result<NebulaDic> {
        let bytes = std::fs::read(path)
            .or_else(|e| crate::imports::read_app_bytes(path).ok_or(e))?;
        let lines = split_lines(&bytes);
        // 单行词库可能是加密词库：其编译产物含解密后的源码，不落缓存。
        let allow_cache = lines.len() != 1;
        Ok(NebulaDic::from_lines_hashed(
            path,
            &lines,
            &crate::imports::dic_hash_bytes(&bytes),
            allow_cache,
        ))
    }

    /// 以引擎同一套执行逻辑运行 `[函数]词库信息` 正文，返回其变量表。
    ///
    /// 函数体内的声明落在执行帧 / 实例根，故返回 **两者合并**（执行帧优先）。
    fn run_info_vars(&self) -> Result<std::collections::HashMap<String, crate::value::Value>> {
        let data = self.data.clone();
        // 只认**本词库自身**定义的 `[函数]词库信息`：显式 `$引入 <库名>$` 会把库的词条（含
        // 库入口的 `[函数]词库信息`）整体并入，这些条目的 `owner` 非空，不能当作引入方的信息。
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

    /// 静态读取 `[函数]词库信息` 的名称 / 描述 / 价格：
    /// 以引擎同一套执行逻辑运行 `[函数]词库信息` 正文，再读取局部变量（名称/描述/价格）。
    /// 未定义该函数时返回错误；价格非「不小于 0 的整数」时同样返回错误。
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

    /// 静态读取 `[函数]词库信息` 的**全部**变量（值统一转字符串），
    /// 供插件在「名称 / 描述 / 价格」之外携带自定义元信息（如 版本 / 菜单 / 路由 / 接口）。
    pub fn read_info_all(&self) -> Result<serde_json::Value> {
        let vars = self.run_info_vars()?;
        let mut m = serde_json::Map::new();
        for (k, v) in vars {
            m.insert(k, serde_json::Value::String(crate::util::any_to_string(&v)));
        }
        Ok(serde_json::Value::Object(m))
    }

    /// 静态读取词库头部 `[函数]词库信息`（读取失败时返回空信息）。
    pub fn info(&self) -> serde_json::Value {
        self.read_info()
            .unwrap_or_else(|_| serde_json::json!({ "name": "", "desc": "", "price": 0 }))
    }
}

/// `初始化` 快照缓存：fingerprint -> (输出, 变量快照, 是否终止)。
struct InitSnapshot {
    out: String,
    vars: HashMap<String, Value>,
    halt: bool,
}

fn init_cache() -> &'static Mutex<HashMap<String, InitSnapshot>> {
    static C: OnceLock<Mutex<HashMap<String, InitSnapshot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 已执行过初始化的库名（**进程级**）：库入口 `[f]初始化` 只执行一次，之后全局共享。
fn init_libs_done() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 库的**模块作用域**（进程级单例，类比 Node 的 `require.cache` / Python 的 `sys.modules`）。
///
/// 库入口 `[f]初始化` 在模块作用域里执行，其中定义的变量即**模块级状态**；
/// 库内函数 / 类方法执行时以该作用域为外层帧，因此所有引入方共享同一份状态。
fn lib_modules() -> &'static Mutex<HashMap<String, Arc<Val>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Val>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从词库路径解析所属全局库名：只认 `<程序目录>/pkg/<库名>/**`（含相对虚拟路径）。
///
/// 用于让直接执行全局库目录内词库（如面板触发的 `%库目录%/main.n 重载`）也共享该库的模块作用域；
/// 本地目录即使叫 `pkg` 也不会被误判。
pub fn lib_name_of_path(path: &str) -> Option<String> {
    crate::imports::lib_owner_from_path(path)
}

/// 已尝试加载过扩展的库（进程级幂等；失败也记下，避免每次执行重复扫描）。
#[cfg(not(target_arch = "wasm32"))]
fn ext_loaded_libs() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 库首次进入运行时加载其私有扩展（`<pkg>/<库名>/扩展/`）。
#[cfg(not(target_arch = "wasm32"))]
fn ensure_lib_extensions(lib: &str) {
    {
        let loaded = ext_loaded_libs().lock().unwrap();
        if loaded.contains(lib) {
            return;
        }
    }
    ext_loaded_libs()
        .lock()
        .unwrap()
        .insert(lib.to_string());
    let dir = crate::layout::pkg_root().join(lib);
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
    g.insert(name.to_string(), v.clone());
    v
}

/// 取**已存在**的库模块作用域（不创建，不存在返回 `None`）。
pub fn lib_module_get(name: &str) -> Option<Arc<Val>> {
    lib_modules().lock().unwrap().get(name).cloned()
}

/// 清空「库已初始化 / 模块作用域」记录（热重载 / 测试用），使库入口 `[f]初始化` 可再次执行。
pub fn clear_lib_init_done() {
    if let Ok(mut g) = init_libs_done().lock() {
        g.clear();
    }
    if let Ok(mut g) = lib_modules().lock() {
        g.clear();
    }
    // 引入方自身的初始化快照也要失效，否则它会直接返回缓存、跳过新一轮库初始化。
    if let Ok(mut g) = init_cache().lock() {
        g.clear();
    }
    // 库扩展跟随库一起重载：关闭并清空「已加载」记录，下次进入运行时重新扫描。
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::extloader::close_all();
        if let Ok(mut g) = ext_loaded_libs().lock() {
            g.clear();
        }
    }
}

/// 一次执行实例的准备结果。
struct Prepared {
    ctx: ExecCtx,
}

/// 外部取消令牌：超时入口放弃等待后调用 [`RunCancel::cancel`]，让仍在运行的解释器在
/// 下一个检查点（VM 每条语句 / 每轮循环）退出，避免被放弃的子线程长期驻留。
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

/// 以指定局部变量表 P 准备执行实例（`dic_run` 传入全新的 P；「继承/互通」由
/// `dic_run_with_p` 注入调用方变量）。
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

/// 准备直接执行脚本的实例：不查触发词表，`触发` 恒为空串。
fn prepare_script(d: &NebulaDic, p: Arc<Val>) -> Prepared {
    prepare_ctx(d, "", "", p, SysState::new())
}

/// 构造执行上下文：写入 `触发词` / `触发` 并应用资源。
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
        d.val.root()
            .set_raw_id(pid, Value::Str(d.path.clone()));
    }

    // 库文件：实例根帧挂在库模块作用域之下（作用域链：执行帧 → 实例根 → 库模块）。
    let root = d.val.root();
    if let Some(lib) = lib_name_of_path(&d.path) {
        ensure_lib_extensions(&lib);
        root.set_parent(Some(lib_module(&lib)));
    }
    // 本词库引入的库即使没有 `[f]初始化`，也要在首次执行前加载其私有扩展。
    for lib in d.data.lib_names() {
        ensure_lib_extensions(&lib);
    }
    if p.parent().is_none() {
        p.set_parent(Some(root));
    }

    let dv = DicVal { scope: p };

    dv.scope.set("触发词", Value::Str(trigger.to_string()));
    dv.scope.set("触发", Value::Str(matched_trigger.to_string()));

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
    let init = ctx.dic.lifecycle_func(INIT_TRIGGER);
    let libs = ctx.dic.lib_init_entries();
    if init.is_none() && libs.is_empty() {
        return String::new();
    }
    let key = fingerprint(d);
    if let Some(snap) = init_cache().lock().unwrap().get(&key) {
        for (k, v) in snap.vars.iter() {
            if ctx.val.root().has(k) {
                continue;
            }
            // 初始化里的默认声明（`a:值` / `var`）落在实例根，重放时同样写回实例根。
            ctx.val.root().set(k, deep_copy(v));
        }
        if snap.halt {
            ctx.set_stop(true);
        }
        return snap.out.clone();
    }

    let mut out = String::new();
    if let Some(entry) = init {
        // 引入方自身的 `初始化`（owner=None；其私有全局函数仅对自身可见）。
        ctx.owner = entry.owner.clone();
        out.push_str(&dic_run_entry(ctx, &entry));
    }
    // 库初始化：`$引入 <库名>$` 从库入口带进来的各自 `初始化` / 头部代码。
    // **每个库在进程内只执行一次**（之后所有引入方共享同一份模块状态）；首个引入方执行时
    // 向该库的模块作用域注入 `库名` / `库目录`（`<程序目录>/pkg/<库名>`，绝对路径）。
    // 初始化在库自己的**模块作用域**里执行（类比模块顶层代码），其中定义的变量即模块级状态，
    // 库内函数 / 类方法以该作用域为外层帧；变量对该库私有，不进入线程变量表。
    let outer_p = ctx.val.scope.clone();
    for (lib, entry, is_header) in libs {
        ensure_lib_extensions(&lib);
        // 同一条初始化词条（按正文指纹）在进程内只执行一次；同一库的不同初始化词条
        // （库入口 `[f]初始化` 与库内子包的兜底初始化）各自执行一次。
        // `[f]初始化` 与头部代码是两个独立词条，各自只跑一次。
        let body_hash = crate::imports::dic_hash_bytes(entry.text.join("\n").as_bytes());
        let done_key = if is_header {
            format!("{}::header::{}", lib, body_hash)
        } else {
            format!("{}::{}", lib, body_hash)
        };
        if !init_libs_done().lock().unwrap().insert(done_key) {
            continue;
        }
        let dir = crate::layout::pkg_root().join(&lib);
        let dir_text = dir.to_string_lossy().into_owned();
        // 按该库初始化词条的归属设置 owner，使库初始化里可调本库私有全局函数。
        ctx.owner = entry.owner.clone();
        // 模块作用域作为本次初始化的 P（顶层赋值即模块级变量）。
        let module = lib_module(&lib);
        // 模块级保存 `库名` / `库目录`：后续引入方不再执行初始化，
        // 但其库函数仍应能读到这两个变量。
        module.set("库名", Value::Str(lib.clone()));
        module.set("库目录", Value::Str(dir_text));
        // 初始化期间作用域直接切到模块：顶层声明（`a:值` / `var`）即模块级变量。
        // 执行结束恢复到本次执行帧。库初始化变量**只留在模块作用域**（类比 Node/Python 的模块
        // 顶层变量、Go 的包级变量）：该库自己的函数 / 类方法共享读写，不会拍平进线程变量表，
        // 因此不同库出现同名变量互不影响；跨库共享请用公开函数 / 类。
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
    // 被外部取消（超时放弃等待）时初始化只跑到一半，不能把不完整的快照写入缓存，
    // 否则会污染后续同指纹的执行。
    if ctx.cancelled() {
        return out;
    }
    // 初始化里的默认声明（`a:值` / `var`）落在实例根，故快照取实例根
    // （剔除引擎自己写入的 `库名` / `库目录`，避免重放时污染引入方的实例根）。
    let mut snap_vars = ctx.val.root().clone_deep().get_all();
    snap_vars.remove("库名");
    snap_vars.remove("库目录");
    let snap = InitSnapshot {
        out: out.clone(),
        vars: snap_vars,
        halt: ctx.stop(),
    };
    init_cache().lock().unwrap().insert(key, snap);
    out
}

fn run_middleware(ctx: &mut ExecCtx) -> String {
    let Some(entry) = ctx.dic.lifecycle_func(HEADER_TRIGGER) else {
        return String::new();
    };
    ctx.dic
        .in_header
        .store(true, std::sync::atomic::Ordering::Relaxed);
    // 头部词条自身的库归属（引入方为 None）。
    ctx.owner = entry.owner.clone();
    let out = dic_run_entry(ctx, &entry);
    ctx.dic
        .in_header
        .store(false, std::sync::atomic::Ordering::Relaxed);
    out
}

/// 执行词库正文（不含超时）。
pub fn dic_run(d: &NebulaDic, trigger: &str) -> String {
    dic_run_with_p(d, trigger, Val::arc())
}

/// 直接执行词库脚本：不做任何触发词匹配，只执行 `初始化` 与头部（中间件）代码。
///
/// 适用于把 `.n` 当普通脚本执行（测试 / 一次性任务）。
pub fn dic_run_script(d: &NebulaDic) -> String {
    let ctx = prepare_script(d, Val::arc()).ctx;
    run_ctx_with(ctx, d, false)
}

/// 一次调试快照运行的结果（含变量表与诊断）。
pub struct SnapshotRun {
    /// 词库输出。
    pub output: String,
    /// 结束时的执行帧变量（快照 `p`）。
    pub p: HashMap<String, Value>,
    /// 结束时的实例根变量（快照 `g`，供调试面板展示）。
    pub g: HashMap<String, Value>,
    /// 编译期诊断。
    pub warnings: Vec<crate::model::BuildWarning>,
    /// 触发词未命中（走了线性脚本兜底）。
    pub fell_back: bool,
    /// 是否超时（超时时 output 与变量表为空）。
    pub timed_out: bool,
}

/// 触发词是否有可执行入口：命中正文触发词、本词库自身的主动执行入口 `[f]main`，
/// 或同名全局函数（`[函数]X` / `[公开函数]X`）。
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

/// 按名查找**本词库自身**的全局函数词条（`[函数]X` / `[公开函数]X`，忽略 `->出参` 后缀）。
fn find_global_func(data: &BuildValue, name: &str) -> Option<Arc<crate::model::BuildDic>> {
    for category in ["函数", "公开函数"] {
        if let Some(list) = data.dic_funcs.get(category) {
            if let Some(e) = list.iter().find(|e| {
                e.owner.is_none()
                    && e.trigger
                        .split_once("->")
                        .map_or(e.trigger.as_str(), |(t, _)| t)
                        == name
            }) {
                return Some(e.clone());
            }
        }
    }
    None
}

/// 调试快照运行：执行词库**文本**并返回输出、变量表 P/G 与编译诊断。
///
/// `timeout_ms == 0` 表示不限制；否则以独立线程执行 + `recv_timeout` 等待，
/// 超时后放弃等待并**取消**仍在运行的执行，
/// 使其在下一个检查点退出，避免线程与其持有的词库长期驻留。
pub fn dic_run_snapshot_timeout(text: &str, trigger: &str, timeout_ms: u64) -> SnapshotRun {
    let d = Arc::new(NebulaDic::from_text("debug.n", text));
    // 触发词未命中判定：与 `dic_run_timeout` 一致。
    let fell_back = !trigger_hit(&d, trigger);
    let warnings = d.data.warnings.clone();

    if timeout_ms == 0 {
        let p = Val::arc();
        let out = dic_run_with_p(&d, trigger, p.clone());
        return SnapshotRun {
            output: out,
            p: p.get_all(),
            g: d.val.get_all(),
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
        let _ = tx.send((out, p.get_all(), d2.val.get_all()));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok((output, p, g)) => SnapshotRun {
            output,
            p,
            g,
            warnings,
            fell_back,
            timed_out: false,
        },
        Err(_) => {
            cancel.cancel();
            SnapshotRun {
                output: String::new(),
                p: HashMap::new(),
                g: HashMap::new(),
                warnings,
                fell_back,
                timed_out: true,
            }
        }
    }
}

/// 调试运行：按文本执行并返回（输出, 执行帧变量, 实例根变量）。无超时限制。
/// 供控制面板「词库调试」展示变量快照使用。
pub fn dic_run_snapshot(
    text: &str,
    trigger: &str,
) -> Result<(String, HashMap<String, Value>, HashMap<String, Value>)> {
    let r = dic_run_snapshot_timeout(text, trigger, 0);
    Ok((r.output, r.p, r.g))
}

/// 词库文本是否声明了指定触发词（用于「触发词未命中」诊断）。
pub fn dic_has_trigger(text: &str, trigger: &str) -> bool {
    for line in text.lines() {
        let t = line.trim_start();
        if t == trigger
            || t == format!("{} #{{", trigger)
            || t.starts_with(&format!("{} ", trigger))
            // 主动执行入口写作 `[f]main` / `[函数]main`。
            || t == format!("[f]{}", trigger)
            || t == format!("[函数]{}", trigger)
        {
            return true;
        }
    }
    false
}

/// 运行一个词库**文件**（触发词为空时用 `main`），返回输出。
pub fn dic_run_file(path: &str, trigger: &str) -> Result<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| crate::error::EngineError::new(format!("读取词库失败 {}：{}", path, e)))?;
    let trig = if trigger.trim().is_empty() {
        MAIN_TRIGGER
    } else {
        trigger
    };
    Ok(dic_run(&NebulaDic::from_text(path, &text), trig))
}

/// 以指定的局部变量表 P 执行词库正文。
/// 供 `执行词库文件` 的「继承」（P=调用方快照）与「互通」（P=调用方 P，共享）模式使用。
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

/// 执行已准备的上下文：`初始化` + `中间件` + 正文。
///
/// 若执行的是**库目录内的词库文件**（如面板触发的 `%库目录%/main.n 重载`），把该次执行的
/// 局部变量表挂到所属库的模块作用域，使库文件自身的触发词 / 中间件也能读写模块级状态；
/// 执行结束后恢复原来的外层帧（不污染调用方传入的 P）。
fn run_ctx(ctx: ExecCtx, d: &NebulaDic) -> String {
    run_ctx_with(ctx, d, true)
}

fn run_ctx_with(ctx: ExecCtx, d: &NebulaDic, run_body: bool) -> String {
    let module_name = lib_name_of_path(&d.path);
    let p = ctx.val.scope.clone();
    if let Some(name) = module_name.as_deref() {
        // 实例根帧挂在模块作用域之下：读取沿「执行帧 → 实例根 → 模块」回溯，
        // 顶层赋值写最近的模块作用域。不覆盖执行帧自身的 parent。
        let m = lib_module(name);
        let root = p.scope_base();
        if root.parent().is_none() && !std::sync::Arc::ptr_eq(&root, &m) {
            root.set_parent(Some(m));
        }
    }
    run_ctx_inner(ctx, d, run_body)
}

fn run_ctx_inner(mut ctx: ExecCtx, d: &NebulaDic, run_body: bool) -> String {
    let run_init = run_init_once(&mut ctx, d);
    let run_middleware = run_middleware(&mut ctx);

    let mut run_dic = String::new();
    if run_body && !ctx.stop() {
        let data = d.data.clone();
        let dv = ctx.val.clone();
        let trigger_now = dv.scope.get_str("触发词");
        let idx = data.get_trigger_index();
        let matched = run_for_indexed(&idx, &data.dic, &trigger_now, 0);
        if let Some((_text, mt, i)) = matched {
            dv.scope.set("触发", Value::Str(mt));
            // 记录当前命中的正文词条下标，供 `$继续执行$` 从下一条继续级联匹配
            dv.scope.set_raw("_触发词下标_", Value::Int(i as i64));
            // 正文词条的库归属（引入方自身条目为 None）。
            ctx.owner = data.dic.get(i).and_then(|e| e.owner.clone());
            run_dic = match data.dic.get(i) {
                Some(entry) => dic_run_entry(&ctx, entry),
                None => String::new(),
            };
        } else if trigger_now == MAIN_TRIGGER {
            // 主动执行入口：`[f]main`（私有函数 main）。
            // HTTP 访问 .n / 网页词库 / 定时任务 / `$执行词库$` 默认触发词都走这里。
            if let Some(entry) = data
                .dic_funcs
                .get("函数")
                .and_then(|v| {
                    v.iter()
                        .find(|e| e.trigger == MAIN_TRIGGER && e.owner.is_none())
                })
            {
                dv.scope.set("触发", Value::Str(MAIN_TRIGGER.to_string()));
                ctx.owner = entry.owner.clone();
                run_dic = dic_run_entry(&ctx, entry);
            }
        } else if !crate::model::is_merge_reserved(&trigger_now) {
            if let Some(entry) = find_global_func(&data, &trigger_now) {
                // 机器人框架按名执行管理词库 / 路由词库的 `[函数]X`：
                // 普通触发词未命中时回退到同名全局函数（`[函数]` / `[公开函数]`）。
                dv.scope.set("触发", Value::Str(trigger_now.clone()));
                ctx.owner = entry.owner.clone();
                run_dic = dic_run_entry(&ctx, &entry);
            }
        }
    }

    format!("{}{}{}", run_init, run_middleware, run_dic)
}

/// 执行结果（结构化）。
pub struct RunOutcome {
    pub output: String,
    pub timed_out: bool,
    pub fell_back: bool,
}

/// 带超时执行。`timeout_ms == 0` 表示不限制。
/// 超时后放弃等待并**取消**仍在运行的执行，使其在下一个检查点退出，避免线程与词库长期驻留。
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

/// 执行特殊事件（`[事件]触发词`）。
pub fn dic_run_event(d: &NebulaDic, event: &str, trigger: &str) -> String {
    dic_run_event_with_p(d, event, trigger, Val::arc())
}

/// 同 [`dic_run_event`]，但复用调用方传入的局部变量表 `p`（供执行器读取事件执行后的变量）。
pub fn dic_run_event_with_p(d: &NebulaDic, event: &str, trigger: &str, p: Arc<Val>) -> String {
    let data = d.data.clone();
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root()
            .set_raw_id(pid, Value::Str(d.path.clone()));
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
    // 命中词条（用于取 owner 并复用其字节码缓存；行号语义与 `dic_run_line(.., &[])` 一致）。
    let hit = entry
        .as_ref()
        .and_then(|(_, _, i)| data.dic_funcs.get(event).and_then(|v| v.get(*i)).cloned());
    // 命中词条的库归属（库的 `[内部]` 事件词条可调本库私有全局函数）。
    let owner = hit.as_ref().and_then(|e| e.owner.clone());
    // 直接执行库目录内的词库时（owner 为空），按词条定义文件 → 执行文件路径归属到所属库的模块作用域。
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
    if let Some(o) = module_name.as_deref() {
        root.set_parent(Some(lib_module(o)));
    }
    if dv.scope.parent().is_none() {
        dv.scope.set_parent(Some(root));
    }
    let mt = match &entry {
        Some((_, tt, _)) => tt.clone(),
        None => String::new(),
    };
    // 库 `[内部]` 事件词条：实例根帧已挂在模块作用域之下。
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
    // 复用词条的字节码缓存（不传行号，保持事件路径原语义），事件反复触发时不再每轮编译。
    let out = match &hit {
        Some(e) => dic_run_instrs(&ctx, &e.compiled_instrs(data.fold_env())),
        None => String::new(),
    };
    out
}

/// 向词库注入一个带参数规则 L 的原生函数。
///
/// - `name`：函数名（词库内以 `$name 参数…$` 调用）。
/// - `l`：**最多参数个数**；`unlimited` 为无上限开关（为真时不校验参数个数）。
/// - `f`：Rust 原生函数（[`crate::model::NasFunc`]）。
///
/// 仅对**本词库实例**生效（注入到 `BuildValue.my_func`），同名覆盖先注入者。
///
/// 注入需独占改写 `dic.data`（`Arc<BuildValue>`）；若该 `Arc` 已被克隆（`Arc::get_mut`
/// 返回 `None`，例如已把词库包装进 `Arc` 后再注入），无法原地注入，返回 `Err`。
/// 调用方应在把词库交给执行入口（`Arc::new`）**之前**完成注入。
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
    // 可调用名字集合含注入的原生函数，失效缓存以便后续编译纳入折叠判定。
    *bv.callable_names.lock().unwrap() = None;
    *bv.fold_env.lock().unwrap() = None;
    // 注入函数会改变 `$名$` 的解析优先级：推进代次使已编译的原生代码失效。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    bv.func_gen.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// 以私有局部变量表运行 `[内部]触发词`。
///
/// 新建执行帧（**不继承**调用方执行帧），但挂到同一实例根 / 库模块，
/// 然后以给定触发词执行 `DicFuncs["内部"]`。本实现等价于 [`dic_run_event`] 传 `event = "内部"`。
/// 供机器人把「延迟回调 / 私有触发」等不以普通触发词派发的 `[内部]` 词条跑起来。
pub fn dic_run_private(dic: &NebulaDic, trigger: &str) -> String {
    dic_run_event(dic, "内部", trigger)
}

/// 在已编译词库内**按名调用全局函数**，返回其输出。
///
/// - `func`：函数名（`[函数]X` / `[公开函数]X` / `[G]X`，可带 `->出参`）。
/// - `args`：实参（字符串），填充函数内 `%参数1%..%参数N%`；`%括号0%` 为实参以空格连接。
/// - 找不到函数（或实参超上限）时返回空串（不报错，便于探测）。
///
/// **私有全局函数可见性**：以命中词条自身的 `owner` 作为调用方 `owner` 查找，故库内的
/// `[函数]X`（私有）可按名调用，同时不破坏「非库调用方不可见库私有函数」的隔离语义
/// （非库文件 `owner=None` 的同名私有函数仅在 owner 一致时命中）。
///
/// 供 WS 会话词库的消息分发（`crates/nebula-engine/src/builtins/server.rs`）与内置
/// `执行词库函数` 使用。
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

/// 调用一个指针：执行目标词库文件的函数 / 触发词，`arg` 注入 `%参数1%` / `%参数%`。
///
/// 指针由内置函数 `指针 <词库文件> [函数名/触发词]` 创建；文件缺失时返回空串。
pub fn ptr_run(p: &crate::value::PtrRef, arg: &str) -> String {
    ptr_run_with(p, arg, None, &[]).unwrap_or_default()
}

/// 以事件上下文调用指针：额外注入 `%事件名%` / `%事件数据%`（`arg` 仍作为实参）。
pub fn ptr_run_event(
    p: &crate::value::PtrRef,
    event: &str,
    data: &serde_json::Value,
) -> String {
    ptr_run_event_vars(p, event, data, &[]).unwrap_or_default()
}

/// 以事件上下文调用指针，并额外注入 `extra` 中的全局变量；失败原因通过 `Err` 返回。
///
/// `ptr_run` / `ptr_run_event` 会把错误吞成空串；需要把「文件缺失 / 词库加载失败」
/// 回传给调用方（如库加载器把 `监听:` 接到指针上、面板接口要拿到错误）时用本函数。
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
    // 只有函数指针可调用；变量指针（`&a`）没有可执行目标。
    let (file, trigger, cache) = match p {
        crate::value::PtrRef::Func {
            file,
            trigger,
            cache,
        } => (file, trigger, cache),
        crate::value::PtrRef::Var { .. } => return Err("指针目标不是函数".to_string()),
    };
    // 文件指纹（mtime + 大小）：变化则重新编译，否则复用指针内缓存的编译产物。
    let md = std::fs::metadata(file).map_err(|_| format!("词库文件缺失：{file}"))?;
    let fp = ptr_file_fingerprint(&md);
    let cached = {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref()
            .filter(|(h, _)| h == &fp)
            .map(|(_, d)| d.clone())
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

/// 同 [`call_func`]，但把调用方传入的变量表 `p` 作为**种子**复制进新的函数帧
/// （如 WS 链路预置的 `类型`）；函数内赋值不会回写调用方变量表。
pub fn call_func_with_p(d: &NebulaDic, func: &str, args: &[String], p: Arc<Val>) -> String {
    let data = d.data.clone();
    let Some(entry) = lookup_func(&data, func, args.len()) else {
        return String::new();
    };
    // 同一词条在循环中反复调用：跳过编译缓存的 Mutex。
    let instrs = compiled_instrs_cached(&entry, data.fold_env());
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root()
            .set_raw_id(pid, Value::Str(d.path.clone()));
    }
    // 函数调用帧隔离：调用方传入的 `p` 只作为**种子**复制进新帧（如 WS 链路预置的
    // `类型`），函数内赋值不会回写调用方变量表。
    let frame = Val::arc();
    // 函数帧：隐式赋值只落本帧。
    frame.set_call_frame(true);
    for (k, v) in p.get_all() {
        frame.set_raw(&k, v);
    }
    // 库函数以「实例根 → 模块」为外层帧；已引入库的公开函数直接挂模块。
    let root = d.val.root();
    if entry.owner.is_some() {
        if let Some(o) = entry.owner.as_deref() {
            frame.set_parent(Some(lib_module(o)));
        }
    } else {
        if let Some(o) = entry
            .source_lib
            .as_deref()
            .or_else(|| d.lib_name())
        {
            if root.parent().is_none() {
                root.set_parent(Some(lib_module(o)));
            }
        }
        frame.set_parent(Some(root));
    }
    let (trigger_id, trigger_word_id, paren0_id, _param0_id) = reserved_call_ids();
    let name_val = Value::Str(func.to_string());
    frame.set_id(trigger_id, name_val.clone());
    frame.set_id(trigger_word_id, name_val);
    // 实参填充：`参数1..N` 为实参顺序，`括号0` 为实参以空格连接（对齐 `run_trigger_interp`）。
    frame.set_id(paren0_id, Value::Str(args.join(" ")));
    for (i, a) in args.iter().enumerate() {
        let id = param_id(i + 1);
        if id != 0 {
            frame.set_id(id, Value::Str(a.clone()));
        } else {
            frame.set(&format!("参数{}", i + 1), Value::Str(a.clone()));
        }
    }
    // 实参不足规则上限时补齐 `参数1`..`参数N` 空串占位（对齐全局函数调用路径）。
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
    dic_run_instrs_meta(&ctx, &instrs.instrs, instrs.skip_line)
}

/// 按函数名与实参个数查找词条（[`call_func`] 专用）。
///
/// 等价于旧的 `run_func_indexed` + 「按名取首候选」回退，但不构造任何临时字符串；
/// 本入口调用方 owner 为 `None`。
fn lookup_func(data: &BuildValue, func: &str, argc: usize) -> Option<Arc<crate::model::BuildDic>> {
    let idx = data.get_func_index();
    let items = idx.get(func)?;
    let first = items.first().cloned();
    for item in items.iter() {
        // 触发词名（去掉 `->出参`）必须与调用名一致。
        let t = item.trigger.as_str();
        let t_name = match t.rfind("->") {
            Some(i) => &t[..i],
            None => t,
        };
        if t_name != func {
            continue;
        }
        // 本入口调用方 owner 为 `None`：库内私有函数不可见。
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
                // 与 `run_func_indexed` 的 ParamErr 行为一致：回退为首个候选。
                return first;
            }
        }
        return Some(item.clone());
    }
    first
}

/// 编译检测：返回诊断列表。
pub fn check_dic(path: &str, text: &str) -> Result<Vec<crate::model::BuildWarning>> {
    if text.trim().is_empty() {
        return Err(EngineError::new("词库内容为空"));
    }
    let d = NebulaDic::from_text(path, text);
    Ok(d.data.warnings.clone())
}
