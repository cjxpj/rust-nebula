//! 词库加载与执行流水线。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI8, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use crate::error::{EngineError, Result};
use crate::interp::{
    dic_run_entry, dic_run_instrs, run_for, run_for_indexed, run_func_indexed, FuncLookup,
};
use crate::model::{BuildValue, ExecCtx, SysState, INIT_TRIGGER, MIDDLEWARE_TRIGGER};
use crate::parser::build_dic;
use crate::util::split_lines;
use crate::value::{deep_copy, DicVal, Val, Value};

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
    /// 全局变量表所属的 DicVal（G 用于跨次执行共享）。
    pub val: DicVal,
}

impl NebulaDic {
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
            val: DicVal::new(),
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
            val: DicVal::new(),
        }
    }

    /// 由已编译的 `BuildValue` 构造（用于 `$编译词库$` 产物 / `创建服务器` 编译数据）。
    /// 词库路径固定为 `服务器`。
    pub fn from_build_value(path: &str, data: BuildValue) -> NebulaDic {
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: DicVal::new(),
        }
    }

    /// 从文件加载（按文件内容指纹接入编译缓存；单行文件可能是加密词库，跳过缓存）。
    pub fn from_file(path: &str) -> Result<NebulaDic> {
        let bytes = std::fs::read(path)?;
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
    /// 默认声明（`名称:…` / `var`）落实例级表 `G`，故返回 **P 与 G 合并**（P 优先）。
    fn run_info_vars(&self) -> Result<std::collections::HashMap<String, crate::value::Value>> {
        let data = self.data.clone();
        let entry = data
            .dic_funcs
            .get("函数")
            .and_then(|v| v.iter().find(|d| d.trigger == "词库信息").cloned());
        let Some(entry) = entry else {
            return Err(EngineError::new("词库未定义 [函数]词库信息"));
        };
        let dv = DicVal {
            g: self.val.g.clone(),
            p: Val::arc(),
        };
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
        data.apply_resources(&ctx.val.p);
        let _ = dic_run_entry(&ctx, &entry);
        let mut vars = ctx.val.g.get_all();
        for (k, v) in ctx.val.p.get_all() {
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

/// `_初始化` 快照缓存：fingerprint -> (输出, 变量快照, 是否终止)。
struct InitSnapshot {
    out: String,
    vars: HashMap<String, Value>,
    halt: bool,
}

fn init_cache() -> &'static Mutex<HashMap<String, InitSnapshot>> {
    static C: OnceLock<Mutex<HashMap<String, InitSnapshot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 已执行过初始化的库名（**进程级**）：库入口 `[f]_初始化` 只执行一次，之后全局共享。
fn init_libs_done() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 库的**模块作用域**（进程级单例，类比 Node 的 `require.cache` / Python 的 `sys.modules`）。
///
/// 库入口 `[f]_初始化` 在模块作用域里执行，其中定义的变量即**模块级状态**；
/// 库内函数 / 类方法执行时以该作用域为外层帧，因此所有引入方共享同一份状态。
fn lib_modules() -> &'static Mutex<HashMap<String, Arc<Val>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Val>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从词库路径解析所属库名：`<数据目录>/package/<库名>/...` 或相对 `package/<库名>/...`。
///
/// 用于让直接执行库目录内词库（如面板触发的 `%库目录%/main.n 重载`）也共享该库的模块作用域。
pub fn lib_name_of_path(path: &str) -> Option<String> {
    let p = path.replace('\\', "/");
    let marker = format!("/{}/", crate::layout::PACKAGE_DIR_NAME);
    let prefix = format!("{}/", crate::layout::PACKAGE_DIR_NAME);
    let rest = if let Some(i) = p.find(&marker) {
        &p[i + marker.len()..]
    } else if let Some(r) = p.strip_prefix(&prefix) {
        r
    } else {
        return None;
    };
    let name = rest.split('/').next().unwrap_or("");
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// 取（或创建）某库的模块作用域。
pub fn lib_module(name: &str) -> Arc<Val> {
    let mut g = lib_modules().lock().unwrap();
    if let Some(v) = g.get(name) {
        return v.clone();
    }
    let v = Val::arc();
    g.insert(name.to_string(), v.clone());
    v
}

/// 模块作用域不参与同步的引擎保留名（触发参数 / 错误等）。
fn is_reserved_module_key(k: &str) -> bool {
    matches!(k, "触发" | "触发词" | "报错" | "Class" | "自己")
        || k.starts_with("参数")
        || k.starts_with("括号")
}

/// 进入库函数/方法前，把模块级变量复制进本次执行帧（返回模块与变量名快照）。
///
/// 复制而非仅挂父帧：引擎的函数内赋值是本帧语义，复制后赋值才能像 Node 的闭包一样
/// 写回同名模块变量；执行结束用 [`module_flush`] 合并回模块作用域。
pub fn module_seed(owner: &str, frame: &Val) -> (Arc<Val>, Vec<String>) {
    module_seed_from(owner, frame, frame)
}

/// 同 [`module_seed`]，但优先取**调用方帧**里的当前值（调用方可能持有尚未写回模块的改动，
/// 例如库函数 A 改了模块变量后调用库函数 B；此时 B 不能读到旧的模块快照）。
pub fn module_seed_from(owner: &str, caller: &Val, frame: &Val) -> (Arc<Val>, Vec<String>) {
    let m = lib_module(owner);
    let all = m.get_all();
    let keys: Vec<String> = all.keys().cloned().collect();
    for k in &keys {
        if is_reserved_module_key(k) {
            continue;
        }
        if let Some(v) = caller.get_raw(k).or_else(|| all.get(k).cloned()) {
            frame.set_raw(k, v);
        }
    }
    (m, keys)
}

/// 执行结束后，把「原本就存在的模块级变量」写回模块作用域（新出现的局部变量不外泄）。
pub fn module_flush(m: &Val, keys: &[String], frame: &Val) {
    for k in keys {
        if is_reserved_module_key(k) {
            continue;
        }
        if let Some(v) = frame.get_raw(k) {
            m.set_raw(k, v);
        }
    }
}

/// 把执行帧对模块变量的改动写回所属库的模块作用域。
pub fn module_store(owner: &str, frame: &Val) {
    let m = lib_module(owner);
    let keys: Vec<String> = m.get_all().keys().cloned().collect();
    module_flush(&m, &keys, frame);
}

/// 嵌套执行（`回调` / 函数框 / `执行函数>`）的模块写回：
/// 1. 先写回模块作用域；
/// 2. 调用方帧若持有同名副本，也同步一份，避免调用方退出时的 [`module_flush`] 用旧值覆盖。
pub fn module_commit(owner: &str, caller: &Val, frame: &Val) {
    let m = lib_module(owner);
    let keys: Vec<String> = m.get_all().keys().cloned().collect();
    module_flush(&m, &keys, frame);
    for k in &keys {
        if is_reserved_module_key(k) || !caller.has(k) {
            continue;
        }
        if let Some(v) = frame.get_raw(k) {
            caller.set_raw(k, v);
        }
    }
}

/// 清空「库已初始化 / 模块作用域」记录（热重载 / 测试用），使库入口 `[f]_初始化` 可再次执行。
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
    d.val.g.set_raw("_词库路径_", Value::Str(d.path.clone()));

    let dv = DicVal {
        g: d.val.g.clone(),
        p,
    };

    let idx = data.get_trigger_index();
    let matched = run_for_indexed(&idx, &data.dic, trigger, 0);
    let matched_trigger = match matched {
        Some((_, mt, _)) => mt,
        None => String::new(),
    };
    dv.p.set("触发词", Value::Str(trigger.to_string()));
    dv.p.set("触发", Value::Str(matched_trigger));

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
    data.apply_resources(&ctx.val.p);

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

/// 库初始化「局部变量 → 线程变量」提升时**跳过**的引擎内部键。
///
/// 这些键由执行器记账（`行数`）或引擎注入（`触发` / `触发词` / `报错` / `参数N` / `括号N` /
/// `库名` / `库目录`）产生，每个库初始化都会出现；若一并提升，多个库之间必然互相冲突。
/// `_` 开头的魔术变量同样跳过。
fn lib_init_promotable(key: &str) -> bool {
    !key.starts_with('_') && !is_reserved_module_key(key) && !matches!(key, "行数" | "库名" | "库目录")
}

/// 库初始化提升到线程变量的键 → 所属库名（进程级）。
///
/// 用于区分「跨库同名冲突」（报错）与「同库重复初始化」（热重载 / 测试重跑，允许覆盖）：
/// 线程变量表里已有同名键、且不是本库先前提升的，才算冲突。
fn lib_init_var_owners() -> &'static Mutex<HashMap<String, String>> {
    static S: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 把某库初始化作用域里**本次新建**的局部变量全部写入线程变量表。
///
/// 同名已在线程变量中、且不是本库先前提升的（来自其它库 / 插件 / 引擎魔术变量）视为**冲突**：
/// 返回错误文本，由调用方报错并中止该库初始化（此时不做任何提升，避免半途写入）。
fn promote_lib_init_vars(lib: &str, module: &Val, before: &HashSet<String>) -> Result<()> {
    let vars = module.get_all();
    let mut keys: Vec<&str> = vars
        .keys()
        .map(String::as_str)
        .filter(|k| !before.contains(*k) && lib_init_promotable(k))
        .collect();
    keys.sort_unstable();
    {
        let owners = lib_init_var_owners().lock().unwrap();
        for k in &keys {
            if crate::value::get_thread_var_raw(k).is_none() {
                continue;
            }
            if owners.get(*k).map(String::as_str) == Some(lib) {
                continue;
            }
            return Err(EngineError::new(format!(
                "库初始化变量冲突：线程变量 `{}` 已被占用，库 `{}` 初始化中止",
                k, lib
            )));
        }
    }
    let mut owners = lib_init_var_owners().lock().unwrap();
    for k in &keys {
        if let Some(v) = vars.get(*k) {
            crate::value::set_thread_var_raw(k, v.clone());
            owners.insert((*k).to_string(), lib.to_string());
        }
    }
    Ok(())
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
            if ctx.val.g.has(k) {
                continue;
            }
            // 初始化里的默认声明（`a:值` / `var`）落在实例级表，重放时同样写回实例级表。
            ctx.val.g.set(k, deep_copy(v));
        }
        if snap.halt {
            ctx.set_stop(true);
        }
        return snap.out.clone();
    }

    let mut out = String::new();
    if let Some(entry) = init {
        // 引入方自身的 `_初始化`（owner=None；其私有全局函数仅对自身可见）。
        ctx.owner = entry.owner.clone();
        out.push_str(&dic_run_entry(ctx, &entry));
    }
    // 库初始化：`$引入 <库名>$` 从库入口带进来的各自 `_初始化` / 头部代码。
    // **每个库在进程内只执行一次**（之后全局共享）；首个引入方执行时注入
    // `库名` / `库目录`（`<应用数据目录>/package/<库名>`，绝对路径）。
    // 初始化在库自己的**模块作用域**里执行（类比模块顶层代码），其中定义的变量即模块级状态，
    // 库内函数 / 类方法以该作用域为外层帧，所有引入方共享。
    let outer_p = ctx.val.p.clone();
    for (lib, entry, is_header) in libs {
        // 已有引入方执行过该库的初始化 → 全局共享，跳过。
        // `[f]_初始化` 与头部 / `[f]_中间件` 是两个独立词条，各自只跑一次。
        let done_key = if is_header {
            format!("{}::header", lib)
        } else {
            lib.clone()
        };
        if !init_libs_done().lock().unwrap().insert(done_key) {
            continue;
        }
        let dir = crate::layout::app_dir_path()
            .join(crate::layout::PACKAGE_DIR_NAME)
            .join(&lib);
        let dir_text = dir.to_string_lossy().into_owned();
        ctx.val.g.set("库名", Value::Str(lib.clone()));
        ctx.val.g.set("库目录", Value::Str(dir_text.clone()));
        // 按该库初始化词条的归属设置 owner，使库初始化里可调本库私有全局函数。
        ctx.owner = entry.owner.clone();
        // 模块作用域作为本次初始化的 P（顶层赋值即模块级变量）。
        let module = lib_module(&lib);
        // 本次初始化执行前模块已有的键：稍后只提升**本次新建**的局部变量。
        let before: HashSet<String> = module.get_all().keys().cloned().collect();
        // 模块级也保存 `库名` / `库目录`：后续引入方不再执行初始化，
        // 但其库函数仍应能读到这两个变量。
        module.set("库名", Value::Str(lib.clone()));
        module.set("库目录", Value::Str(dir_text));
        // 初始化期间**模块作用域同时充当 P 与 G**：默认声明（`a:值` / `var`）直接落模块级变量，
        // 其后再由 `promote_lib_init_vars` 提升到线程变量；执行结束恢复实例级表。
        let outer_g = ctx.val.g.clone();
        ctx.val.p = module.clone();
        ctx.val.g = module.clone();
        let o = dic_run_entry(ctx, &entry);
        ctx.val.p = outer_p.clone();
        ctx.val.g = outer_g;
        // 初始化执行的局部变量**全部写入线程变量**（不限 `_` 开头，任何库文件 / 引入方都可用
        // `%名%` 读取）；同名已在线程变量中（来自其它库 / 插件）→ 报错并中止该库初始化。
        if let Err(e) = promote_lib_init_vars(&lib, &module, &before) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&e.message);
            break;
        }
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
    // 初始化里的默认声明（`a:值` / `var`）落在实例级表 `G`，故快照取 `G`
    // （剔除引擎自己写入的 `库名` / `库目录`，避免重放时污染引入方的实例表）。
    let mut snap_vars = ctx.val.g.clone_deep().get_all();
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
    let Some(entry) = ctx.dic.lifecycle_func(MIDDLEWARE_TRIGGER) else {
        return String::new();
    };
    ctx.dic
        .in_header
        .store(true, std::sync::atomic::Ordering::Relaxed);
    // 中间件词条自身的库归属（引入方为 None）。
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

/// 一次调试快照运行的结果（含变量表与诊断）。
pub struct SnapshotRun {
    /// 词库输出。
    pub output: String,
    /// 结束时的局部变量表 P。
    pub p: HashMap<String, Value>,
    /// 结束时的全局变量表 G。
    pub g: HashMap<String, Value>,
    /// 编译期诊断。
    pub warnings: Vec<crate::model::BuildWarning>,
    /// 触发词未命中（走了线性脚本兜底）。
    pub fell_back: bool,
    /// 是否超时（超时时 output 与变量表为空）。
    pub timed_out: bool,
}

/// 调试快照运行：执行词库**文本**并返回输出、变量表 P/G 与编译诊断。
///
/// `timeout_ms == 0` 表示不限制；否则以独立线程执行 + `recv_timeout` 等待，
/// 超时后放弃等待并**取消**仍在运行的执行，
/// 使其在下一个检查点退出，避免线程与其持有的词库长期驻留。
pub fn dic_run_snapshot_timeout(text: &str, trigger: &str, timeout_ms: u64) -> SnapshotRun {
    let d = Arc::new(NebulaDic::from_text("debug.n", text));
    // 触发词未命中判定：与 `dic_run_timeout` 一致。
    let fell_back = run_for(&d.data.dic, trigger, 0).is_none();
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

/// 调试运行：按文本执行并返回（输出, 局部变量表 P, 全局变量表 G）。无超时限制。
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
        {
            return true;
        }
    }
    false
}

/// 运行一个词库**文件**（触发词为空时用 `Main`），返回输出。
pub fn dic_run_file(path: &str, trigger: &str) -> Result<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| crate::error::EngineError::new(format!("读取词库失败 {}：{}", path, e)))?;
    let trig = if trigger.trim().is_empty() {
        "Main"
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

/// 执行已准备的上下文：`_初始化` + `_中间件` + 正文。
///
/// 若执行的是**库目录内的词库文件**（如面板触发的 `%库目录%/main.n 重载`），把该次执行的
/// 局部变量表挂到所属库的模块作用域，使库文件自身的触发词 / 中间件也能读写模块级状态；
/// 执行结束后恢复原来的外层帧（不污染调用方传入的 P）。
fn run_ctx(ctx: ExecCtx, d: &NebulaDic) -> String {
    let module_name = lib_name_of_path(&d.path);
    let p = ctx.val.p.clone();
    let saved_parent = if module_name.is_some() {
        p.parent()
    } else {
        None
    };
    if let Some(name) = module_name.as_deref() {
        let m = lib_module(name);
        p.set_parent(Some(m.clone()));
        // 预置模块变量到本次 P：正文 / 中间件可直接读写；也避免 `_初始化` 快照命中时
        // 用旧快照覆盖模块的当前值（缓存恢复会跳过 P 已定义的键）。
        module_seed_from(name, &m, &p);
    }
    let out = run_ctx_inner(ctx, d);
    // 正文 / 中间件对模块变量的赋值落在本次 P（外层帧只读），执行后写回模块作用域。
    if let Some(name) = module_name.as_deref() {
        module_store(name, &p);
    }
    if module_name.is_some() {
        p.set_parent(saved_parent);
    }
    out
}

fn run_ctx_inner(mut ctx: ExecCtx, d: &NebulaDic) -> String {
    let run_init = run_init_once(&mut ctx, d);
    let run_middleware = run_middleware(&mut ctx);

    let mut run_dic = String::new();
    if !ctx.stop() {
        let data = d.data.clone();
        let dv = ctx.val.clone();
        let trigger_now = dv.p.get_str("触发词");
        let idx = data.get_trigger_index();
        let matched = run_for_indexed(&idx, &data.dic, &trigger_now, 0);
        if let Some((_text, mt, i)) = matched {
            dv.p.set("触发", Value::Str(mt));
            // 记录当前命中的正文词条下标，供 `$继续执行$` 从下一条继续级联匹配
            dv.p.set_raw("_触发词下标_", Value::Int(i as i64));
            // 正文词条的库归属（引入方自身条目为 None）。
            ctx.owner = data.dic.get(i).and_then(|e| e.owner.clone());
            run_dic = match data.dic.get(i) {
                Some(entry) => dic_run_entry(&ctx, entry),
                None => String::new(),
            };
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
    let fell_back = run_for(&d.data.dic, trigger, 0).is_none();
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
    d.val.g.set_raw("_词库路径_", Value::Str(d.path.clone()));
    let dv = DicVal {
        g: d.val.g.clone(),
        p,
    };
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
    // 直接执行库目录内的词库时（owner 为空），按路径归属到所属库的模块作用域。
    let module_name = owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| lib_name_of_path(&d.path));
    let mt = match &entry {
        Some((_, tt, _)) => tt.clone(),
        None => String::new(),
    };
    // 库 `[内部]` 事件词条：模块作用域同样生效。
    let mut module = None;
    if let Some(o) = module_name.as_deref() {
        module = Some(module_seed(o, &dv.p));
    }
    dv.p.set("触发词", Value::Str(trigger.to_string()));
    dv.p.set("触发", Value::Str(mt));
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
    data.apply_resources(&ctx.val.p);
    // 复用词条的字节码缓存（不传行号，保持事件路径原语义），事件反复触发时不再每轮编译。
    let out = match &hit {
        Some(e) => dic_run_instrs(&ctx, &e.compiled_instrs(data.fold_env())),
        None => String::new(),
    };
    if let Some((m, keys)) = &module {
        module_flush(m, keys, &ctx.val.p);
    }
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
    Ok(())
}

/// 以私有局部变量表运行 `[内部]触发词`。
///
/// 新建局部变量表 P（**不继承**调用方的 P），但**共享**全局变量表 G（与词库同一份），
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

/// 同 [`call_func`]，但复用调用方传入的局部变量表 `p`（如 WS 链路预置的 `类型`）。
pub fn call_func_with_p(d: &NebulaDic, func: &str, args: &[String], p: Arc<Val>) -> String {
    let data = d.data.clone();
    let Some(entry) = lookup_func(&data, func, args.len()) else {
        return String::new();
    };
    d.val.g.set_raw("_词库路径_", Value::Str(d.path.clone()));
    // 库函数的模块作用域：在填参数前复制模块级变量，执行结束后写回。
    let module_name = entry
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| lib_name_of_path(&d.path));
    let mut module = None;
    if let Some(o) = module_name.as_deref() {
        module = Some(module_seed(o, &p));
    }
    p.set("触发", Value::Str(func.to_string()));
    p.set("触发词", Value::Str(func.to_string()));
    // 实参填充：`参数1..N` 为实参顺序，`括号0` 为实参以空格连接（对齐 `run_trigger_interp`）。
    p.set("括号0", Value::Str(args.join(" ")));
    for (i, a) in args.iter().enumerate() {
        p.set(&format!("参数{}", i + 1), Value::Str(a.clone()));
    }
    // 实参不足规则上限时补齐 `参数1`..`参数N` 空串占位（对齐全局函数调用路径）。
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        for i in (args.len() + 1)..=cap {
            p.set(&format!("参数{}", i), Value::Str(String::new()));
        }
    }
    let ctx = ExecCtx {
        dic: data.clone(),
        val: DicVal {
            g: d.val.g.clone(),
            p,
        },
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: entry.owner.clone(),
        caller_p: None,
    };
    data.apply_resources(&ctx.val.p);
    let out = dic_run_instrs(&ctx, &entry.compiled_instrs(data.fold_env()));
    if let Some((m, keys)) = &module {
        module_flush(m, keys, &ctx.val.p);
    }
    out
}

/// 按函数名与实参个数查找词条（[`call_func`] 专用）。
///
/// 先按「非库调用方」走 [`run_func_indexed`]（尊重公开函数优先与私有隔离）；未命中
/// （如函数未声明 `=N` 参数上限而被判参数超限，或库内私有函数）时，回退为**按名取首候选**
/// ——本入口以「词条自身 owner 为调用方 owner」，故所有候选均可见。
fn lookup_func(data: &BuildValue, func: &str, argc: usize) -> Option<Arc<crate::model::BuildDic>> {
    let idx = data.get_func_index();
    if let FuncLookup::Found { entry, .. } = run_func_indexed(&idx, func, argc, None) {
        return Some(entry);
    }
    idx.get(func)?.first().cloned()
}

/// 编译检测：返回诊断列表。
pub fn check_dic(path: &str, text: &str) -> Result<Vec<crate::model::BuildWarning>> {
    if text.trim().is_empty() {
        return Err(EngineError::new("词库内容为空"));
    }
    let d = NebulaDic::from_text(path, text);
    Ok(d.data.warnings.clone())
}
