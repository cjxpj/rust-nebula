//! 内置字典函数注册表。
//!
//! 进程级单例：内置函数模块与插件在启动时通过 `register` 注册，词库运行时按名查表调用。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::NasFunc;
use crate::value::Value;

/// 注册表代次：每次注册 / 注销都递增，供 JIT 判定原生代码是否过期。
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// 当前注册表代次（单调递增，进程级）。
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// 字典函数定义。
///
/// 定义在本模块（而非 `plugin`）以免注册表反向依赖插件宿主；`plugin::FuncDef`
/// 仍以再导出方式提供，保持原有对外路径不变。
#[derive(Clone)]
pub struct FuncDef {
    /// 最多参数个数；`unlimited` 为真时忽略本字段（其中保留原最小个数，仅供展示）。
    pub l: u32,
    /// 是否无上限（对应旧规则 `N..`）。
    pub unlimited: bool,
    pub func: NasFunc,
}

fn registry() -> &'static Mutex<HashMap<String, FuncDef>> {
    static R: OnceLock<Mutex<HashMap<String, FuncDef>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 注册一个内置字典函数。同名覆盖。
///
/// `l` 为最多参数个数，`unlimited` 为无上限开关（为真时忽略 `l`）。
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
    };
    registry().lock().unwrap().insert(name.to_string(), def);
    bump_generation();
}

/// 批量注册。
pub fn register_all(defs: Vec<(&str, u32, bool, NasFunc)>) {
    let mut map = registry().lock().unwrap();
    for (name, l, unlimited, func) in defs {
        map.insert(name.to_string(), FuncDef { l, unlimited, func });
    }
    drop(map);
    bump_generation();
}

/// 按名查函数。
pub fn get_func(name: &str) -> Option<FuncDef> {
    registry().lock().unwrap().get(name).cloned()
}

pub fn has_func(name: &str) -> bool {
    registry().lock().unwrap().contains_key(name)
}

/// 以**最小上下文**按名调用一个已注册函数。
///
/// 供宿主/插件调用「不依赖词库上下文」的函数使用——典型是宿主注入的手机端函数
/// （如 Android 的 `终端执行`，由 Kotlin 经 Termux 执行）。`args[0]` 约定为函数名本身
/// （与词典函数入参布局一致）。返回 `None` 表示函数未注册。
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
    registry().lock().unwrap().remove(name);
    bump_generation();
}

// ===================== 插件变量通道 =====================

/// 「插件变量」提供者：`(当前输入, 除键名外的参数)` → 值。
///
/// 插件用 [`register_value`] 把自己掌握的运行期数据（令牌 / 上下文 / 序列 / 沙箱等）
/// 登记到**一个通用内置函数名**下，词库侧统一用 `$插件变量 <键> [参数…]$` 读取，
/// 从而不必为每项能力各注册一个插件私有原语。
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

/// 列出全部函数名与参数规则（`N` 或 `N..`，供前端补全 / 积木展示）。
pub fn list_funcs() -> Vec<(String, String)> {
    let map = registry().lock().unwrap();
    let mut v: Vec<(String, String)> = map
        .iter()
        .map(|(k, d)| {
            let rule = if d.unlimited {
                format!("{}..", d.l)
            } else {
                d.l.to_string()
            };
            (k.clone(), rule)
        })
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 注册后 `FuncDef.l` / `unlimited` 与 `list_funcs` 重建的规则字符串互相一致。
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
