//! 内置函数注册表：全局与库私有函数表、注册/注销与代次递增。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

pub mod query;
pub mod type_methods;
pub use query::{
    call_func, entries, get_func, get_func_owned, has_func, has_func_owned, is_void, list_funcs,
    list_funcs_owned, FuncInfo,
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

/// 全局函数表 + 按 owner 隔离的库私有函数表。
#[derive(Default)]
struct Registry {
    global: HashMap<String, FuncDef>,
    owned: HashMap<String, HashMap<String, FuncDef>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// 当前注册表代次（单调递增，进程级）。
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// 注册一个内置字典函数。同名覆盖。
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
    registry()
        .lock()
        .unwrap()
        .global
        .insert(name.to_string(), def);
    bump_generation();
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
    registry()
        .lock()
        .unwrap()
        .global
        .insert(name.to_string(), def);
    bump_generation();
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
    registry()
        .lock()
        .unwrap()
        .owned
        .entry(owner.to_string())
        .or_default()
        .insert(name.to_string(), def);
    bump_generation();
}

/// 注销一个内置字典函数（供动态注入的云函数在连接断开时回收）。
pub fn unregister(name: &str) {
    registry().lock().unwrap().global.remove(name);
    bump_generation();
}

/// 注销某个库的全部私有函数（扩展卸载 / 热重载用）。
pub fn unregister_owner(owner: &str) {
    registry().lock().unwrap().owned.remove(owner);
    bump_generation();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::registry::{get_func, list_funcs};
    use crate::runtime::core::inputs::DicInputs;
    use crate::runtime::core::value::Value;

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
}

