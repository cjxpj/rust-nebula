use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::NasFunc;
use crate::value::Value;

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// 当前注册表代次（单调递增，进程级）。
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone)]
pub struct FuncDef {
    pub l: u32,
    pub unlimited: bool,
    pub func: NasFunc,
    pub owner: Option<Arc<str>>,
}

#[derive(Default)]
struct Registry {
    global: HashMap<String, FuncDef>,
    owned: HashMap<String, HashMap<String, FuncDef>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn rule_of(def: &FuncDef) -> String {
    if def.unlimited {
        format!("{}..", def.l)
    } else {
        def.l.to_string()
    }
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

/// 批量注册。
pub fn register_all(defs: Vec<(&str, u32, bool, NasFunc)>) {
    let mut reg = registry().lock().unwrap();
    for (name, l, unlimited, func) in defs {
        reg.global.insert(
            name.to_string(),
            FuncDef {
                l,
                unlimited,
                func,
                owner: None,
            },
        );
    }
    drop(reg);
    bump_generation();
}

/// 按名查全局函数。
pub fn get_func(name: &str) -> Option<FuncDef> {
    registry().lock().unwrap().global.get(name).cloned()
}

/// 按名查函数：有 owner 时先查该库私有表，再回退全局。
pub fn get_func_owned(name: &str, owner: Option<&str>) -> Option<FuncDef> {
    let reg = registry().lock().unwrap();
    if let Some(o) = owner {
        if let Some(def) = reg.owned.get(o).and_then(|m| m.get(name)) {
            return Some(def.clone());
        }
    }
    reg.global.get(name).cloned()
}

pub fn has_func(name: &str) -> bool {
    registry().lock().unwrap().global.contains_key(name)
}

/// 是否可解析：有 owner 时先看该库私有表，再看全局。
pub fn has_func_owned(name: &str, owner: Option<&str>) -> bool {
    let reg = registry().lock().unwrap();
    if let Some(o) = owner {
        if reg.owned.get(o).is_some_and(|m| m.contains_key(name)) {
            return true;
        }
    }
    reg.global.contains_key(name)
}

/// 以最小上下文按名调用一个已注册函数。
pub fn call_func(name: &str, args: Vec<Value>) -> Option<Result<Value>> {
    let def = get_func(name)?;
    let dic = crate::runner::NebulaDic::from_text("", "").data.clone();
    let mut di = DicInputs::new(
        dic,
        crate::value::DicVal::new(),
        crate::inputs::Args { list: args },
        crate::model::SingleValue::arc(),
    );
    Some((def.func)(&mut di))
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

/// 注销某库的单个私有函数。
pub fn unregister_owned(owner: &str, name: &str) {
    let mut reg = registry().lock().unwrap();
    if let Some(m) = reg.owned.get_mut(owner) {
        m.remove(name);
        if m.is_empty() {
            reg.owned.remove(owner);
        }
    }
    drop(reg);
    bump_generation();
}

pub type ValueProvider =
    std::sync::Arc<dyn Fn(&mut DicInputs, &[String]) -> Result<Value> + Send + Sync + 'static>;

fn value_registry() -> &'static Mutex<HashMap<String, ValueProvider>> {
    static V: OnceLock<Mutex<HashMap<String, ValueProvider>>> = OnceLock::new();
    V.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 注册（或覆盖）一个「插件变量」提供者。
pub fn register_value(name: &str, f: ValueProvider) {
    value_registry().lock().unwrap().insert(name.to_string(), f);
}

/// 查询「插件变量」提供者。
pub fn get_value(name: &str) -> Option<ValueProvider> {
    value_registry().lock().unwrap().get(name).cloned()
}

/// 列出全部全局函数名与参数规则（N 或 N..，供前端补全 / 积木展示）。
pub fn list_funcs() -> Vec<(String, String)> {
    let reg = registry().lock().unwrap();
    let mut v: Vec<(String, String)> = reg
        .global
        .iter()
        .map(|(k, d)| (k.clone(), rule_of(d)))
        .collect();
    v.sort();
    v
}

/// 列出某调用方可见的函数：全局 + 该库私有（私有同名遮蔽全局）。
pub fn list_funcs_owned(owner: Option<&str>) -> Vec<(String, String)> {
    let reg = registry().lock().unwrap();
    let mut map: HashMap<String, String> = reg
        .global
        .iter()
        .map(|(k, d)| (k.clone(), rule_of(d)))
        .collect();
    if let Some(o) = owner {
        if let Some(m) = reg.owned.get(o) {
            for (k, d) in m {
                map.insert(k.clone(), rule_of(d));
            }
        }
    }
    let mut v: Vec<(String, String)> = map.into_iter().collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// 库私有函数按 owner 隔离：同名互不覆盖，且同名时遮蔽全局函数。
    #[test]
    fn owned_funcs_are_isolated_by_owner() {
        let mk = |v: &'static str| move |_d: &mut DicInputs| Ok(Value::Str(v.to_string()));
        register_owned("__测试_LibA", "__测试_私有", 1, false, mk("A"));
        register_owned("__测试_LibB", "__测试_私有", 1, false, mk("B"));
        register("__测试_同名全局", 0, false, |_d: &mut DicInputs| {
            Ok(Value::Str("G".to_string()))
        });
        register_owned("__测试_LibA", "__测试_同名全局", 0, false, mk("A"));

        assert!(get_func_owned("__测试_私有", Some("__测试_LibA")).is_some());
        assert!(get_func_owned("__测试_私有", Some("__测试_LibB")).is_some());
        assert!(get_func_owned("__测试_私有", None).is_none());
        assert!(has_func_owned("__测试_私有", Some("__测试_LibA")));
        assert!(!has_func_owned("__测试_私有", None));
        let a = list_funcs_owned(Some("__测试_LibA"));
        assert!(a.iter().any(|(n, _)| n == "__测试_同名全局"));

        unregister_owner("__测试_LibA");
        assert!(!has_func_owned("__测试_私有", Some("__测试_LibA")));
        assert!(has_func("__测试_同名全局"));
        unregister_owner("__测试_LibB");
        unregister("__测试_同名全局");
    }
}
