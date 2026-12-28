//! 注册表的只读查询：按名查找、可见函数列表、目录投影与隔离调用。

use std::collections::HashMap;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

use super::catalog::{Availability, BuiltinCategory, BuiltinMeta, CapUse, Stability};
use super::{lock_registry, FuncDef};

/// 参数规则字符串（`N` 或 `N..`）。
fn rule_of(def: &FuncDef) -> String {
    super::catalog::rule_of(def.l, def.unlimited)
}

/// 是否为「成功时没有返回值」的全局内置函数；未注册或未知都按 `false`。
pub fn is_void(name: &str) -> bool {
    lock_registry()
        .global
        .get(name)
        .map(|def| def.void)
        .unwrap_or(false)
}

/// 按名查全局函数。
pub fn get_func(name: &str) -> Option<FuncDef> {
    lock_registry().global.get(name).cloned()
}

/// 按名查函数：有 owner 时先查该库私有表，再回退全局。
pub fn get_func_owned(name: &str, owner: Option<&str>) -> Option<FuncDef> {
    let reg = lock_registry();
    if let Some(o) = owner {
        if let Some(def) = reg.owned.get(o).and_then(|m| m.get(name)) {
            return Some(def.clone());
        }
    }
    reg.global.get(name).cloned()
}

/// 全局函数是否存在。
pub fn has_func(name: &str) -> bool {
    lock_registry().global.contains_key(name)
}

/// 是否可解析：有 owner 时先看该库私有表，再看全局。
pub fn has_func_owned(name: &str, owner: Option<&str>) -> bool {
    let reg = lock_registry();
    if let Some(o) = owner {
        if reg.owned.get(o).is_some_and(|m| m.contains_key(name)) {
            return true;
        }
    }
    reg.global.contains_key(name)
}

/// 以最小上下文按名调用一个已注册函数（带 panic 隔离）。
pub fn call_func(name: &str, args: Vec<Value>) -> Option<Result<Value>> {
    let def = get_func(name)?;
    let dic = crate::runtime::dict::runner::NebulaDic::from_text("", "").data.clone();
    let mut di = DicInputs::new(
        dic,
        crate::runtime::core::value::DicVal::new(),
        crate::runtime::core::inputs::Args { list: args },
        crate::runtime::core::model::SingleValue::arc(),
    );
    Some(super::invoke(&def, name, &mut di))
}

/// 一个内置函数的结构化快照，供文档检查与工具展示使用。
///
/// 只做只读快照，不影响注册、查找或调用的任何行为。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuncInfo {
    /// 函数名。
    pub name: String,
    /// 声明的参数个数（最少参数数）。
    pub l: usize,
    /// 参数是否可变（规则为 `N..`）。
    pub unlimited: bool,
    /// 是否为库私有函数（`register_owned` 注册；全局函数为 `false`）。
    pub owned: bool,
    /// 领域分组。
    pub category: BuiltinCategory,
    /// 稳定性分级。
    pub stability: Stability,
    /// 可用性标注。
    pub availability: &'static [Availability],
    /// 能力需求。
    pub caps: &'static [CapUse],
}

impl FuncInfo {
    /// 由元数据构造快照。
    fn from_meta(meta: &BuiltinMeta, owned: bool) -> FuncInfo {
        FuncInfo {
            name: meta.name.clone(),
            l: meta.l as usize,
            unlimited: meta.unlimited,
            owned,
            category: meta.category,
            stability: meta.stability.clone(),
            availability: meta.availability,
            caps: meta.caps,
        }
    }
}

/// 按名称排序列出当前注册表中的全部函数快照。
///
/// 全局函数每个名字一条；库私有函数按注册记录各列一条（不同 owner 的同名函数会
/// 出现多条，`owned` 均为 `true`）。同一名称的记录按 `owned`、`l` 稳定排序，
/// 便于测试与工具输出比较。
pub fn entries() -> Vec<FuncInfo> {
    let reg = lock_registry();
    let mut v: Vec<FuncInfo> = Vec::with_capacity(reg.global.len());
    for (name, def) in &reg.global {
        match reg.meta.get(name) {
            Some(meta) => v.push(FuncInfo::from_meta(meta, false)),
            None => v.push(FuncInfo {
                name: name.clone(),
                l: def.l as usize,
                unlimited: def.unlimited,
                owned: false,
                category: BuiltinCategory::Runtime,
                stability: Stability::Stable,
                availability: &[Availability::All],
                caps: &[],
            }),
        }
    }
    for (owner, m) in &reg.owned {
        for (name, def) in m {
            match reg.owned_meta.get(owner).and_then(|meta| meta.get(name)) {
                Some(meta) => v.push(FuncInfo::from_meta(meta, true)),
                None => v.push(FuncInfo {
                    name: name.clone(),
                    l: def.l as usize,
                    unlimited: def.unlimited,
                    owned: true,
                    category: BuiltinCategory::Runtime,
                    stability: Stability::Stable,
                    availability: &[Availability::All],
                    caps: &[],
                }),
            }
        }
    }
    v.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then(a.owned.cmp(&b.owned))
            .then(a.l.cmp(&b.l))
    });
    v
}

/// 列出全部全局函数名与参数规则（N 或 N..，供前端补全）。
pub fn list_funcs() -> Vec<(String, String)> {
    let reg = lock_registry();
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
    let reg = lock_registry();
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

/// 导出全局函数目录（含平台合成条目），按名称稳定排序。
pub fn catalog() -> Vec<BuiltinMeta> {
    let reg = lock_registry();
    let mut v: Vec<BuiltinMeta> = reg.meta.values().cloned().collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// 导出某个库 owner 的私有函数目录，按名称稳定排序。
pub fn catalog_owned(owner: &str) -> Vec<BuiltinMeta> {
    let reg = lock_registry();
    let mut v: Vec<BuiltinMeta> = reg
        .owned_meta
        .get(owner)
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// 按名查目录元数据（全局与合成条目）。
pub fn find_meta(name: &str) -> Option<BuiltinMeta> {
    lock_registry().meta.get(name).cloned()
}

/// 同名重复注册过的全局函数名（去重、有序）。
pub fn duplicates() -> Vec<String> {
    lock_registry().duplicates.iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::registry::{register, register_owned, unregister, unregister_owner};
    use crate::runtime::core::inputs::DicInputs;
    use crate::runtime::core::value::Value;

    /// entries() 返回注册表快照：包含全局与库私有函数、按名称排序且字段正确。
    #[test]
    fn entries_snapshot_is_sorted_and_complete() {
        register("__测试_条目_全局", 2, true, |_d: &mut DicInputs| {
            Ok(Value::Str(String::new()))
        });
        register_owned(
            "__测试_条目_Lib",
            "__测试_条目_私有",
            1,
            false,
            |_d: &mut DicInputs| Ok(Value::Str(String::new())),
        );

        let all = entries();
        let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "entries() 必须按名称排序");

        let global = all
            .iter()
            .find(|f| f.name == "__测试_条目_全局")
            .expect("全局函数应出现在快照中");
        assert_eq!((global.l, global.unlimited, global.owned), (2, true, false));
        assert_eq!(global.category, BuiltinCategory::Runtime);
        assert_eq!(global.stability, Stability::Stable);

        let owned = all
            .iter()
            .find(|f| f.name == "__测试_条目_私有")
            .expect("库私有函数应出现在快照中");
        assert_eq!((owned.l, owned.unlimited, owned.owned), (1, false, true));

        unregister("__测试_条目_全局");
        unregister_owner("__测试_条目_Lib");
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
        assert_eq!(catalog_owned("__测试_LibA").len(), 2);

        unregister_owner("__测试_LibA");
        assert!(!has_func_owned("__测试_私有", Some("__测试_LibA")));
        assert!(has_func("__测试_同名全局"));
        unregister_owner("__测试_LibB");
        unregister("__测试_同名全局");
    }

    /// 目录按名称排序并包含显式能力声明。
    #[test]
    fn catalog_is_sorted_and_reflects_caps() {
        crate::runtime::registry::reg_cap("__测试_目录_能力", "fs.read", &[1], false);
        with_scope_for_test(BuiltinCategory::Io, || {
            register("__测试_目录_能力", 1, false, |_d: &mut DicInputs| {
                Ok(Value::Str(String::new()))
            });
        });
        let meta = find_meta("__测试_目录_能力").expect("元数据");
        assert_eq!(meta.category, BuiltinCategory::Io);
        assert_eq!(meta.caps.len(), 1);
        assert_eq!(meta.caps[0].cap, "fs.read");
        assert_eq!(meta.caps[0].arg_indexes, &[1u8][..]);
        let all = catalog();
        let mut names: Vec<&str> = all.iter().map(|m| m.name.as_str()).collect();
        let sorted = {
            let mut s = names.clone();
            s.sort();
            s
        };
        assert_eq!(names, sorted);
        names.clear();
        unregister("__测试_目录_能力");
    }

    fn with_scope_for_test(category: BuiltinCategory, f: impl FnOnce()) {
        crate::runtime::registry::with_scope(crate::runtime::registry::Scope::new(category), f);
    }
}
