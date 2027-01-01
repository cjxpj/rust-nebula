//! 内置函数注册表：全局与库私有函数表、目录元数据、注册作用域、重复检测与 panic 隔离调用。

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::base::error::{EngineError, Result};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

pub mod catalog;
pub mod query;
pub mod type_methods;

pub use catalog::{Availability, BuiltinCategory, BuiltinMeta, CapUse, Scope, Stability};
pub use query::{
    FuncInfo, call_func, catalog, catalog_owned, duplicates, entries, find_meta, get_func,
    get_func_owned, has_func, has_func_owned, is_void, list_funcs, list_funcs_owned,
};

/// 一个已注册函数的定义。
#[derive(Clone)]
pub struct FuncDef {
    pub l: u32,
    pub unlimited: bool,
    /// 成功时只产生副作用、没有返回值（如 `写文件`）；供 lint 提示多余的 `_:`。
    pub void: bool,
    pub func: NasFunc,
    pub owner: Option<Arc<str>>,
}

/// 全局函数表 + 按 owner 隔离的库私有函数表 + 目录元数据。
#[derive(Default)]
struct Registry {
    global: HashMap<String, FuncDef>,
    owned: HashMap<String, HashMap<String, FuncDef>>,
    meta: HashMap<String, BuiltinMeta>,
    owned_meta: HashMap<String, HashMap<String, BuiltinMeta>>,
    duplicates: BTreeSet<String>,
    pending_caps: HashMap<String, Vec<CapUse>>,
    pending_aliases: HashMap<String, &'static str>,
    pending_stability: HashMap<String, Stability>,
    pending_signatures: HashMap<String, &'static str>,
    pending_rets: HashMap<String, &'static str>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

/// 取注册表锁；锁中毒说明此前注册期 panic 过，恢复内部数据继续使用。
fn lock_registry() -> MutexGuard<'static, Registry> {
    registry().lock().unwrap_or_else(|e| e.into_inner())
}

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// 当前注册表代次（单调递增，进程级）。
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

thread_local! {
    /// 注册作用域栈：`with_scope` 压栈，`register` / `register_void` 读取栈顶。
    static SCOPE_STACK: RefCell<Vec<Scope>> = const { RefCell::new(Vec::new()) };
}

/// 在指定注册作用域内执行 `f`；离开时自动弹出（panic 也会弹出）。
pub fn with_scope<T>(scope: Scope, f: impl FnOnce() -> T) -> T {
    struct PopGuard;
    impl Drop for PopGuard {
        fn drop(&mut self) {
            SCOPE_STACK.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }
    SCOPE_STACK.with(|stack| stack.borrow_mut().push(scope));
    let _guard = PopGuard;
    f()
}

/// 当前线程栈顶作用域。
fn current_scope() -> Option<Scope> {
    SCOPE_STACK.with(|stack| stack.borrow().last().cloned())
}

/// 由作用域构造函数元数据（无作用域时回落 Runtime 并告警）。
fn meta_from_scope(name: &str, l: u32, unlimited: bool, void: bool, owned: bool) -> BuiltinMeta {
    let scope = current_scope();
    let (category, availability) = match scope {
        Some(scope) => (scope.category, scope.availability_slice()),
        None => {
            catalog::warn_unscoped(name);
            (
                BuiltinCategory::Runtime,
                catalog::intern_availability(&[Availability::All]),
            )
        }
    };
    BuiltinMeta {
        name: name.to_string(),
        category,
        l,
        unlimited,
        void,
        stability: Stability::Stable,
        availability,
        caps: &[],
        alias_of: None,
        owned,
        doc_anchor: None,
        source: None,
        signature: None,
        ret: None,
        pure: false,
    }
}

/// 把显式注册的别名 / 稳定性 / 能力声明合并进元数据。
fn apply_pending(reg: &Registry, name: &str, meta: &mut BuiltinMeta) {
    if let Some(alias) = reg.pending_aliases.get(name) {
        meta.alias_of = Some(*alias);
    }
    if let Some(stability) = reg.pending_stability.get(name) {
        meta.stability = stability.clone();
    }
    if let Some(pending) = reg.pending_caps.get(name) {
        if !pending.is_empty() {
            let mut merged = meta.caps.to_vec();
            for cu in pending {
                if !merged.contains(cu) {
                    merged.push(cu.clone());
                }
            }
            meta.caps = catalog::intern_caps(&merged);
            meta.pure = false;
        }
    }
    if let Some(signature) = reg.pending_signatures.get(name) {
        meta.signature = Some(*signature);
    }
    if let Some(ret) = reg.pending_rets.get(name) {
        meta.ret = Some(*ret);
    }
}

/// 插入全局函数并同步目录元数据。
fn insert_global(reg: &mut Registry, name: &str, def: FuncDef) {
    let duplicate = reg.global.contains_key(name);
    if duplicate {
        reg.duplicates.insert(name.to_string());
    }
    let mut meta = match reg.meta.get(name) {
        // 已发布的目录标注（如平台注入函数）保留分组 / 可用性 / 稳定性，只刷新参数规则。
        Some(existing) => {
            let mut m = existing.clone();
            m.l = def.l;
            m.unlimited = def.unlimited;
            m.void = def.void;
            m.owned = false;
            m
        }
        None => meta_from_scope(name, def.l, def.unlimited, def.void, false),
    };
    apply_pending(reg, name, &mut meta);
    reg.global.insert(name.to_string(), def);
    reg.meta.insert(name.to_string(), meta);
    bump_generation();
    debug_assert!(!duplicate, "内置函数重复注册：{name}");
}

/// 注册一个内置字典函数。同名覆盖会记入重复列表（调试构建触发断言）。
pub fn register(
    name: &str,
    l: u32,
    unlimited: bool,
    func: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    let def = FuncDef {
        l,
        unlimited,
        void: false,
        func: std::sync::Arc::new(func),
        owner: None,
    };
    let mut reg = lock_registry();
    insert_global(&mut reg, name, def);
}

/// 注册一个「成功时没有返回值」的内置函数（只产生副作用）。
pub fn register_void(
    name: &str,
    l: u32,
    unlimited: bool,
    func: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    let def = FuncDef {
        l,
        unlimited,
        void: true,
        func: std::sync::Arc::new(func),
        owner: None,
    };
    let mut reg = lock_registry();
    insert_global(&mut reg, name, def);
}

/// 注册一个库私有函数：只有 owner 相同的调用方可见，同名时覆盖全局函数。
pub fn register_owned(
    owner: &str,
    name: &str,
    l: u32,
    unlimited: bool,
    func: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    let def = FuncDef {
        l,
        unlimited,
        void: false,
        func: std::sync::Arc::new(func),
        owner: Some(Arc::from(owner)),
    };
    let mut reg = lock_registry();
    let mut meta = meta_from_scope(name, l, unlimited, false, true);
    apply_pending(&reg, name, &mut meta);
    reg.owned
        .entry(owner.to_string())
        .or_default()
        .insert(name.to_string(), def);
    reg.owned_meta
        .entry(owner.to_string())
        .or_default()
        .insert(name.to_string(), meta);
    bump_generation();
}

/// 注销一个内置字典函数（供动态注入的云函数在连接断开时回收）。
pub fn unregister(name: &str) {
    let mut reg = lock_registry();
    reg.global.remove(name);
    reg.meta.remove(name);
    reg.duplicates.remove(name);
    bump_generation();
}

/// 注销某个库的全部私有函数（扩展卸载 / 热重载用）。
pub fn unregister_owner(owner: &str) {
    let mut reg = lock_registry();
    reg.owned.remove(owner);
    reg.owned_meta.remove(owner);
    bump_generation();
}

/// 显式声明一项能力需求（与注册作用域配合使用，也可在注册后补充）。
pub fn reg_cap(name: &str, cap: &'static str, arg_indexes: &'static [u8], net_resource: bool) {
    let cu = CapUse {
        cap,
        arg_indexes,
        net_resource,
    };
    let mut reg = lock_registry();
    {
        let list = reg.pending_caps.entry(name.to_string()).or_default();
        if !list.contains(&cu) {
            list.push(cu.clone());
        }
    }
    if let Some(meta) = reg.meta.get_mut(name) {
        let mut caps = meta.caps.to_vec();
        if !caps.contains(&cu) {
            caps.push(cu);
        }
        meta.caps = catalog::intern_caps(&caps);
        meta.pure = false;
    }
}

/// 把某个名字标记为另一个函数的别名（仅改元数据，不改变调用行为）。
pub fn reg_alias(alias: &str, canonical: &'static str) {
    let mut reg = lock_registry();
    reg.pending_aliases.insert(alias.to_string(), canonical);
    if let Some(meta) = reg.meta.get_mut(alias) {
        meta.alias_of = Some(canonical);
    }
}

/// 为内置函数登记参数签名（`名=类型` 空格分隔，仅用于悬停标题展示）。
pub fn reg_signature(name: &str, signature: &'static str) {
    let mut reg = lock_registry();
    reg.pending_signatures.insert(name.to_string(), signature);
    if let Some(meta) = reg.meta.get_mut(name) {
        meta.signature = Some(signature);
    }
}

/// 为内置函数登记返回类型说明（签名 `=> 类型`，用于悬停标题展示与静态类型推断）。
pub fn reg_ret(name: &str, ret: &'static str) {
    let mut reg = lock_registry();
    reg.pending_rets.insert(name.to_string(), ret);
    if let Some(meta) = reg.meta.get_mut(name) {
        meta.ret = Some(ret);
    }
}

/// 把某个函数标记为内部函数（不进补全与公开清单）。
pub fn reg_internal(name: &str) {
    let mut reg = lock_registry();
    reg.pending_stability
        .insert(name.to_string(), Stability::Internal);
    if let Some(meta) = reg.meta.get_mut(name) {
        meta.stability = Stability::Internal;
    }
}

/// 把某个函数标记为实验性（可随时调整 / 移除）。
pub fn reg_experimental(name: &str) {
    let mut reg = lock_registry();
    reg.pending_stability
        .insert(name.to_string(), Stability::Experimental);
    if let Some(meta) = reg.meta.get_mut(name) {
        meta.stability = Stability::Experimental;
    }
}

/// 把某个函数标记为已废弃（携带起始版本与推荐替代名）。
pub fn reg_deprecated(name: &str, since: &'static str, replacement: Option<&'static str>) {
    let stability = Stability::Deprecated { since, replacement };
    let mut reg = lock_registry();
    reg.pending_stability
        .insert(name.to_string(), stability.clone());
    if let Some(meta) = reg.meta.get_mut(name) {
        meta.stability = stability;
    }
}

/// 标记某个内置函数为官方能力包的兼容入口（目录可用性追加 Package 标注）。
pub fn reg_package(name: &str, package: &'static str) {
    let mut reg = lock_registry();
    let value = Availability::Package(package);
    if let Some(meta) = reg.meta.get_mut(name) {
        let mut list = meta.availability.to_vec();
        if !list.contains(&value) {
            list.push(value);
        }
        meta.availability = catalog::intern_availability(&list);
    }
}

/// 标记某个全局函数为纯函数（无能力需求，审计用）。
pub fn mark_pure(name: &str) {
    let mut reg = lock_registry();
    if let Some(meta) = reg.meta.get_mut(name) {
        if meta.caps.is_empty() {
            meta.pure = true;
        }
    }
}

/// 发布合成目录条目（不注册实现体）：用于宿主注入 / 平台专属函数的目录占位。
pub fn declare_meta(
    name: &str,
    l: u32,
    unlimited: bool,
    category: BuiltinCategory,
    availability: &'static [Availability],
    stability: Stability,
) {
    let mut reg = lock_registry();
    if reg.global.contains_key(name) {
        if let Some(meta) = reg.meta.get_mut(name) {
            meta.category = category;
            meta.availability = availability;
            if meta.stability == Stability::Stable {
                meta.stability = stability;
            }
        }
        return;
    }
    let mut meta = BuiltinMeta {
        name: name.to_string(),
        category,
        l,
        unlimited,
        void: false,
        stability,
        availability,
        caps: &[],
        alias_of: None,
        owned: false,
        doc_anchor: None,
        source: None,
        signature: None,
        ret: None,
        pure: false,
    };
    apply_pending(&reg, name, &mut meta);
    reg.meta.insert(name.to_string(), meta);
    bump_generation();
}

/// 统一调用封装：捕获内置函数 panic，转成含函数名的语言错误。
pub fn invoke(def: &FuncDef, name: &str, di: &mut DicInputs) -> Result<Value> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (def.func)(di))) {
        Ok(result) => result,
        Err(payload) => {
            let detail = panic_message(payload);
            Err(EngineError::new(format!(
                "内置函数 {} 执行异常：{}",
                name, detail
            )))
        }
    }
}

/// 把 panic payload 转成可读文本。
fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知 panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::inputs::DicInputs;
    use crate::runtime::core::value::Value;
    use crate::runtime::registry::{get_func, list_funcs};

    /// 注册后 FuncDef.l / unlimited 与 list_funcs 重建的规则字符串互相一致。
    #[test]
    fn register_and_list_funcs_reflect_l_and_unlimited() {
        register("__测试_上限", 2, false, |_d: &mut DicInputs| {
            Ok(Value::Str(String::new()))
        });
        register("__测试_无上限", 1, true, |_d: &mut DicInputs| {
            Ok(Value::Str(String::new()))
        });

        let a = get_func("__测试_上限").expect("已注册");
        assert_eq!((a.l, a.unlimited), (2, false));
        let b = get_func("__测试_无上限").expect("已注册");
        assert_eq!((b.l, b.unlimited), (1, true));

        let list = list_funcs();
        let rule_of = |name: &str| list.iter().find(|(k, _)| k == name).map(|(_, r)| r.clone());
        assert_eq!(rule_of("__测试_上限").as_deref(), Some("2"));
        assert_eq!(rule_of("__测试_无上限").as_deref(), Some("1.."));

        unregister("__测试_上限");
        unregister("__测试_无上限");
        assert!(get_func("__测试_上限").is_none());
    }

    /// 注册作用域嵌套与退出：内层覆盖外层，离开后恢复外层；元数据落到目录。
    #[test]
    fn with_scope_nests_and_restores() {
        with_scope(
            Scope::new(BuiltinCategory::Io).desktop().feature("image"),
            || {
                register("__测试_作用域_外", 1, false, |_d: &mut DicInputs| {
                    Ok(Value::Str(String::new()))
                });
                with_scope(Scope::new(BuiltinCategory::Text), || {
                    register("__测试_作用域_内", 0, false, |_d: &mut DicInputs| {
                        Ok(Value::Str(String::new()))
                    });
                });
            },
        );
        let outer = find_meta("__测试_作用域_外").expect("外层元数据");
        assert_eq!(outer.category, BuiltinCategory::Io);
        assert!(outer.availability.contains(&Availability::Desktop));
        assert!(outer.availability.contains(&Availability::Feature("image")));
        let inner = find_meta("__测试_作用域_内").expect("内层元数据");
        assert_eq!(inner.category, BuiltinCategory::Text);
        assert_eq!(inner.availability, &[Availability::All]);
        unregister("__测试_作用域_外");
        unregister("__测试_作用域_内");
    }

    /// 无作用域注册回落到 Runtime 分组，并带 All 可用性。
    #[test]
    fn unscoped_register_falls_back_to_runtime() {
        register("__测试_无作用域", 0, false, |_d: &mut DicInputs| {
            Ok(Value::Str(String::new()))
        });
        let meta = find_meta("__测试_无作用域").expect("元数据");
        assert_eq!(meta.category, BuiltinCategory::Runtime);
        assert_eq!(meta.availability, &[Availability::All]);
        unregister("__测试_无作用域");
    }

    /// 重复注册记录到 duplicates()，调试构建断言失败，注销后清理。
    #[test]
    fn duplicate_registration_is_recorded_and_asserted() {
        let name = "__测试_重复注册";
        register(name, 0, false, |_d: &mut DicInputs| {
            Ok(Value::Str("a".to_string()))
        });
        let result = std::panic::catch_unwind(|| {
            register(name, 0, false, |_d: &mut DicInputs| {
                Ok(Value::Str("b".to_string()))
            });
        });
        assert!(
            result.is_err() || !cfg!(debug_assertions),
            "调试构建应触发 debug_assert"
        );
        assert!(duplicates().iter().any(|n| n == name), "应记录重复注册");
        unregister(name);
        assert!(!duplicates().iter().any(|n| n == name), "注销后不再报重复");
    }

    /// panic 隔离：内置函数 panic 转成含函数名的错误，后续调用正常。
    #[test]
    fn invoke_isolates_panic_and_recovers_lock() {
        register("__测试_panic", 0, false, |_d: &mut DicInputs| {
            panic!("故意失败");
        });
        let def = get_func("__测试_panic").expect("已注册");
        let dic = crate::runtime::dict::runner::NebulaDic::from_text("", "")
            .data
            .clone();
        let mut di = DicInputs::new(
            dic,
            crate::runtime::core::value::DicVal::new(),
            crate::runtime::core::inputs::Args::default(),
            crate::runtime::core::model::SingleValue::arc(),
        );
        let err = invoke(&def, "__测试_panic", &mut di).expect_err("panic 应转成错误");
        assert!(
            err.message.contains("内置函数 __测试_panic 执行异常"),
            "{}",
            err.message
        );
        assert!(err.message.contains("故意失败"), "{}", err.message);
        // 进程存活、注册表仍可用。
        register("__测试_之后", 0, false, |_d: &mut DicInputs| {
            Ok(Value::Str("ok".to_string()))
        });
        assert!(get_func("__测试_之后").is_some());
        unregister("__测试_panic");
        unregister("__测试_之后");
    }
}
