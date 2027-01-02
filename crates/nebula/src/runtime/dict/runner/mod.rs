//! 词库运行器：编译缓存、初始化、执行准备与快照运行。

use std::cell::RefCell;

use std::collections::{HashMap, HashSet};

use std::sync::atomic::{AtomicI8, Ordering};

use std::sync::{Arc, Condvar, Mutex, Once, OnceLock};

use crate::base::error::{EngineError, Result};

use crate::runtime::exec::interp::{
    dic_run_entry, dic_run_instrs_boundary, dic_run_instrs_meta_boundary, run_for, run_for_indexed,
};

use crate::runtime::core::model::{BuildValue, ExecCtx, SysState, HEADER_TRIGGER, INIT_TRIGGER, MAIN_TRIGGER};

use crate::lang::parser::build_dic;

use crate::base::util::split_lines;

use crate::runtime::core::value::{deep_copy, DicVal, Val, Value};

/// _词库路径_ 的静态槽 ID（进程内只登记一次）。
fn path_id() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| crate::runtime::core::value::intern("_词库路径_"))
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
            crate::runtime::core::value::intern("触发"),
            crate::runtime::core::value::intern("触发词"),
            crate::runtime::core::value::intern("括号0"),
            crate::runtime::core::value::intern("参数0"),
        )
    })
}

/// 参数N 的静态槽 ID（1 起）；超出预登记范围返回 0，调用方回退字符串接口。
pub(crate) fn param_id(n: usize) -> u32 {
    static IDS: OnceLock<Vec<u32>> = OnceLock::new();
    let ids = IDS.get_or_init(|| {
        (1..=128)
            .map(|i| crate::runtime::core::value::intern(&format!("参数{i}")))
            .collect()
    });
    ids.get(n.saturating_sub(1)).copied().unwrap_or(0)
}

pub(crate) struct CallInstrs {
    pub instrs: Arc<Vec<crate::lang::compile::Instr>>,
    pub skip_line: bool,
}

thread_local! {
    static LAST_INSTRS: RefCell<Option<(Arc<crate::runtime::core::model::BuildDic>, Arc<CallInstrs>)>> =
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
        let lines = crate::base::util::split_lines(text.as_bytes());
        NebulaDic::from_lines_hashed(path, &lines, &crate::runtime::dict::imports::dic_hash(text), true, false)
    }

    /// 从源码文本编译并保留 `[测试]` 词条（测试运行器专用，不进发布缓存）。
    pub fn from_text_with_tests(path: &str, text: &str) -> NebulaDic {
        let lines = crate::base::util::split_lines(text.as_bytes());
        NebulaDic::from_lines_hashed(path, &lines, &crate::runtime::dict::imports::dic_hash(text), false, true)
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
        let resolved = crate::runtime::dict::dic_paths::expand_at_path(path);
        let path = resolved.as_str();
        // 字节码编译模式：已内嵌的入口 / 库包直接取登记产物；其它外部源码词库不支持。
        if !keep_tests {
            if let Some(data) = crate::runtime::dict::compiled::lookup_compiled_dic(path) {
                return Ok(NebulaDic::from_shared(path, data));
            }
            crate::runtime::dict::compiled::ensure_external_dic_allowed("从源码加载外部词库")?;
        }
        // 目录即包：目录路径按整包加载（合并全部成员 .n），文件路径按单文件加载。
        if crate::runtime::dict::imports::package_dir_path(path).is_some() {
            let abs = crate::runtime::dict::imports::abs_path_of(path)
                .to_string_lossy()
                .replace('\\', "/");
            if !keep_tests {
                if let Some(data) = crate::runtime::dict::compiled::lookup_compiled_dic(&abs) {
                    return Ok(NebulaDic::from_shared(&abs, data));
                }
            }
            if !keep_tests && !crate::runtime::dict::imports::scoped_classes_active() {
                if let Some(dic) = reuse_cached_package(&abs) {
                    return Ok(dic);
                }
            }
            let hash = crate::runtime::dict::imports::package_hash(&abs)
                .ok_or_else(|| EngineError::new(format!("目录缺少词库文件（.n）：{path}")))?;
            if keep_tests {
                let pkg = crate::runtime::dict::imports::build_package_from_dir(&abs)?;
                return Ok(NebulaDic::from_build_value(&abs, pkg));
            }
            let data = build_package_cached(&abs, &hash, true, false);
            return Ok(NebulaDic::from_shared(&abs, data));
        }
        // 热路径（路由 / 网页词库按请求加载）：文件指纹未变且内存缓存命中时直接复用，
        // 跳过全文读取、sha256 与词法分析。
        if !keep_tests && !crate::runtime::dict::imports::scoped_classes_active() {
            if let Some(dic) = reuse_cached_file(path) {
                return Ok(dic);
            }
        }
        let bytes =
            std::fs::read(path).or_else(|e| crate::runtime::dict::imports::read_app_bytes(path).ok_or(e))?;
        let lines = split_lines(&bytes);
        let main_hash = crate::runtime::dict::imports::dic_hash_bytes(&bytes);
        let allow_cache = lines.len() != 1 && !keep_tests;
        Ok(NebulaDic::from_lines_hashed(
            path,
            &lines,
            &main_hash,
            allow_cache,
            keep_tests,
        ))
    }

    /// 以引擎同一套执行逻辑运行 `[函数]`词库信息 正文，返回其变量表。
    fn run_info_vars(&self) -> Result<std::collections::HashMap<String, crate::runtime::core::value::Value>> {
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
            output: crate::runtime::core::model::SingleValue::arc(),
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

    /// 静态读取 `[函数]`词库信息 的名称 / 描述 / 价格： 以引擎同一套执行逻辑运行 `[函数]`词库信息 正文，再读取局部变量（名称/描述/价格）。
    pub fn read_info(&self) -> Result<serde_json::Value> {
        let vars = self.run_info_vars()?;
        let name = vars
            .get("名称")
            .map(crate::runtime::core::value::convert::any_to_string)
            .unwrap_or_default();
        let desc = vars
            .get("描述")
            .map(crate::runtime::core::value::convert::any_to_string)
            .unwrap_or_default();
        let price_str = vars
            .get("价格")
            .map(crate::runtime::core::value::convert::any_to_string)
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

    /// 静态读取 `[函数]`词库信息 的全部变量（值统一转字符串）， 供插件在「名称 / 描述 / 价格」之外携带自定义元信息（如 版本 / 菜单 / 路由 / 接口）。
    pub fn read_info_all(&self) -> Result<serde_json::Value> {
        let vars = self.run_info_vars()?;
        let mut m = serde_json::Map::new();
        for (k, v) in vars {
            m.insert(k, serde_json::Value::String(crate::runtime::core::value::convert::any_to_string(&v)));
        }
        Ok(serde_json::Value::Object(m))
    }

    /// 静态读取词库头部 `[函数]`词库信息（读取失败时返回空信息）。
    pub fn info(&self) -> serde_json::Value {
        self.read_info()
            .unwrap_or_else(|_| serde_json::json!({ "name": "", "desc": "", "price": 0 }))
    }
}

mod cache;
mod gate;
mod init;
mod prepare;
mod exec;
mod invoke;
pub(crate) use cache::compiled_instrs_cached;
pub(crate) use cache::path_maybe_lib;
#[allow(unused_imports)]
use cache::DISK_CACHE_OVERRIDE;
pub use cache::set_disk_cache;
pub use cache::disk_cache_enabled;
pub use cache::init_dic_cache;
#[allow(unused_imports)]
use cache::build_dic_cached;
#[allow(unused_imports)]
use cache::build_package_cached;
#[allow(unused_imports)]
use cache::has_import_error;
#[allow(unused_imports)]
use cache::reuse_cached_file;
#[allow(unused_imports)]
use cache::reuse_cached_package;
#[allow(unused_imports)]
use init::InitSnapshot;
#[allow(unused_imports)]
use init::init_cache;
#[allow(unused_imports)]
use init::flat_lib_entry;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use gate::acquire_for_import;
pub(crate) use gate::enter_task_holding;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use gate::failure_of as lib_init_failure;
pub(crate) use gate::task_holding_snapshot;
#[allow(unused_imports)]
use gate::acquire_for_run;
#[allow(unused_imports)]
use gate::is_ready;
#[allow(unused_imports)]
use gate::LibGuard;
#[allow(unused_imports)]
use init::lib_modules;
pub use init::lib_name_of_path;
#[cfg(not(target_arch = "wasm32"))]
#[allow(unused_imports)]
use init::ext_loaded_libs;
#[cfg(not(target_arch = "wasm32"))]
#[allow(unused_imports)]
use init::extensions_allowed;
#[allow(unused_imports)]
use init::ensure_lib_extensions;
pub use init::lib_module;
/// 全局变量 `ALLOW_EXTENSIONS` 打开后，为已加载的库补加载私有扩展。
#[cfg(not(target_arch = "wasm32"))]
pub fn refresh_loaded_extensions() {
    let names: Vec<String> = match lib_modules().lock() {
        Ok(g) => g.keys().cloned().collect(),
        Err(e) => e.into_inner().keys().cloned().collect(),
    };
    for name in names {
        ensure_lib_extensions(&name);
    }
}
/// wasm 无原生扩展。
#[cfg(target_arch = "wasm32")]
pub fn refresh_loaded_extensions() {}
#[allow(unused_imports)]
use init::set_lib_dir_var;
pub use init::lib_module_get;
pub use init::apply_injections;
pub use init::injected_lib_func;
pub use init::lib_entry_initialized;
pub use init::clear_lib_init_done;
pub use init::clear_lib_runtime;
#[allow(unused_imports)]
use prepare::Prepared;
pub use prepare::RunCancel;
#[allow(unused_imports)]
use prepare::prepare_with_p;
#[allow(unused_imports)]
use prepare::prepare_with_p_sys;
#[allow(unused_imports)]
use prepare::prepare_script;
#[allow(unused_imports)]
use prepare::prepare_ctx;
#[allow(unused_imports)]
use prepare::fingerprint;
#[allow(unused_imports)]
use exec::run_init_once;
pub(crate) use exec::decorator_scope;
pub(crate) use exec::call_decorator;
#[allow(unused_imports)]
use exec::bind_decorator_params;
#[allow(unused_imports)]
use exec::decorator_ctx;
#[allow(unused_imports)]
use exec::run_middleware;
pub use exec::dic_run;
pub use exec::dic_run_script;
pub use exec::SnapshotRun;
#[allow(unused_imports)]
use exec::lib_scope_vars;
#[allow(unused_imports)]
use exec::snapshot_func;
#[allow(unused_imports)]
use exec::trigger_hit;
#[allow(unused_imports)]
use exec::find_global_func;
pub use exec::dic_run_snapshot_timeout;
pub use exec::dic_run_snapshot_timeout_dic;
pub use exec::dic_run_snapshot;
pub use exec::dic_run_file;
pub use exec::dic_run_with_p;
pub use exec::dic_run_with_p_cancel;
#[allow(unused_imports)]
use exec::run_ctx;
#[allow(unused_imports)]
use exec::run_ctx_with;
#[allow(unused_imports)]
use exec::run_ctx_inner;
pub use invoke::RunOutcome;
pub use invoke::dic_run_timeout;
pub use invoke::dic_run_event;
pub use invoke::dic_run_event_with_p;
pub use invoke::inject_func;
pub use invoke::dic_run_private;
pub use invoke::TestOutcome;
pub use invoke::dic_list_tests;
pub use invoke::dic_run_test;
#[allow(unused_imports)]
use invoke::test_entry_name;
pub use invoke::call_func;
pub use invoke::call_func_values;
#[allow(unused_imports)]
use invoke::ptr_file_fingerprint;
pub use invoke::ptr_run;
pub use invoke::ptr_run_event;
pub use invoke::ptr_run_event_vars;
#[allow(unused_imports)]
use invoke::ptr_run_with;
pub use invoke::call_category_func;
pub use invoke::call_func_with_p;
pub use invoke::call_broadcast_func;
pub use invoke::call_broadcast_func_value;
pub use invoke::call_broadcast_func_value_at;
#[allow(unused_imports)]
use invoke::call_entry_with_values_p;
#[allow(unused_imports)]
use invoke::lookup_func;
#[allow(unused_imports)]
use invoke::lookup_func_in;
pub use invoke::check_dic;
pub use invoke::check_dic_strict;
