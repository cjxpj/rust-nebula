//! 构建期装饰器：`@$名称 参数...$` 在词条注册前运行一次。
//!
//! 返回值语义与 Python 装饰器一致：取正文最后一个非空输出作为返回值替换掉函数；
//! 返回函数指针（`%变量名%` / `%函数@名%`）保留目标词条，返回其它值等于把函数替换成
//! 非函数值、目标词条移除；没有输出是新增特性，默认返回函数指针（保留目标词条）。
//!
//! `[装饰器:变量名]名称` 会在执行正文前把当前被装饰函数的指针写入局部变量 `变量名`，
//! 正文用 `%变量名%` 读取；不读取指针时直接写 `[装饰器]名称`。需要收集函数指针时，
//! 在正文里显式追加进变量（如 `.f+:%变量名%`），构建结束后扫描本文件 `[f]初始化`
//! 建立的共享作用域里的函数名列表，带到运行期还原成函数值。
//! 求值在本文件 `[f]初始化` 建立的共享作用域里进行：初始化先跑一次，装饰器随后
//! 在同一作用域里读写模块变量。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::model::{BuildDic, BuildValue, BuildWarning};

const DECORATOR_CATEGORY: &str = "装饰器";

/// 当前文件所属的库名（`pkg/<库名>/...` 或 `cloud-pkg/<库名>/...`），不在库内返回 None。
fn decorator_owner(dic_path: &str) -> Option<String> {
    let root = crate::imports::lib_root_of(dic_path)?;
    let name = root.rsplit(['/', '\\']).next()?;
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// 对当前文件已解析出的词条求值全部装饰器调用，返回装饰器收集的函数指针列表
/// （(所属库, 变量名, 函数名列表)），交由运行期在 `[f]初始化` 之后还原成函数值。
pub(crate) fn apply_decorators(
    dic_path: &str,
    chajian_text: &mut HashMap<String, Vec<Arc<BuildDic>>>,
    dic_text: &mut Vec<Arc<BuildDic>>,
    warnings: &mut Vec<BuildWarning>,
) -> Vec<(Option<String>, String, Vec<String>)> {
    let mut jobs: Vec<Arc<BuildDic>> = Vec::new();
    for list in chajian_text.values() {
        for entry in list {
            if !entry.decorators.is_empty() {
                jobs.push(entry.clone());
            }
        }
    }
    for entry in dic_text.iter() {
        if !entry.decorators.is_empty() {
            jobs.push(entry.clone());
        }
    }
    if jobs.is_empty() {
        return Vec::new();
    }

    // 临时词库只包含当前文件已解析的条目；`[f]初始化` 先在同一作用域里执行一次，
    // 装饰器据此取得 `f:[]` 这类模块变量。
    let mut bv = BuildValue::new();
    bv.dic = dic_text.clone();
    bv.dic_funcs = chajian_text.clone();
    let dic = crate::runner::NebulaDic::from_build_value(dic_path, bv);
    crate::runner::decorator_scope(&dic);

    let mut disabled: HashSet<*const BuildDic> = HashSet::new();
    let mut decorated: HashSet<String> = HashSet::new();
    for entry in jobs.iter() {
        if disabled.contains(&Arc::as_ptr(entry)) {
            continue;
        }
        for call in entry.decorators.iter() {
            match crate::runner::call_decorator(&dic, &call.name, &call.args, entry) {
                Some(out) => {
                    decorated.insert(entry.trigger.clone());
                    if !keeps(&dic, &out, &entry.trigger) {
                        disabled.insert(Arc::as_ptr(entry));
                        break;
                    }
                }
                None => {
                    let declared = dic
                        .data
                        .dic_funcs
                        .get(DECORATOR_CATEGORY)
                        .and_then(|list| list.iter().find(|e| e.trigger == call.name));
                    match declared {
                        Some(def) => {
                            let rule = if def.param_rule.is_empty() {
                                "0"
                            } else {
                                def.param_rule.as_str()
                            };
                            let max = crate::inputs::rule_max(rule)
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "不限".to_string());
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::DECORATOR_INVALID,
                                "error",
                                dic_path,
                                call.line,
                                1,
                                format!(
                                    "装饰器「{}」参数数量不符：最多 {} 个，实际 {} 个",
                                    call.name,
                                    max,
                                    call.args.len()
                                ),
                            ));
                        }
                        None => warnings.push(BuildWarning::new(
                            crate::diagnostic::code::DECORATOR_UNKNOWN,
                            "error",
                            dic_path,
                            call.line,
                            1,
                            format!(
                                "装饰器「{}」未声明：请在词库中写 `[装饰器]{} 参数`（读取函数指针写 `[装饰器:变量名]{}`）",
                                call.name, call.name, call.name
                            ),
                        )),
                    }
                }
            }
        }
    }

    // 装饰器正文在共享作用域里显式追加的列表（如 `.f+:%f%`）就是运行期的指针来源。
    let owner = decorator_owner(dic_path);
    let deco_vars = collect_pointers(&dic, &decorated, owner.as_deref());

    // 被拒绝的词条从注册表移除；保留的词条清空待求值调用，避免被引入后重复求值。
    for list in chajian_text.values_mut() {
        list.retain(|entry| !disabled.contains(&Arc::as_ptr(entry)));
        for entry in list.iter_mut() {
            clear_decorators(entry);
        }
    }
    chajian_text.retain(|_, list| !list.is_empty());

    dic_text.retain(|entry| !disabled.contains(&Arc::as_ptr(entry)));
    for entry in dic_text.iter_mut() {
        clear_decorators(entry);
    }
    deco_vars
}

/// 从装饰器共享作用域里取出「函数名列表」变量：元素含本次被装饰的函数名才收集。
fn collect_pointers(
    dic: &crate::runner::NebulaDic,
    decorated: &HashSet<String>,
    owner: Option<&str>,
) -> Vec<(Option<String>, String, Vec<String>)> {
    if decorated.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, value) in dic.val.root().get_all() {
        let Some(names) = json_string_list(&value) else {
            continue;
        };
        if !names.iter().any(|n| decorated.contains(n)) {
            continue;
        }
        if crate::model::is_merge_reserved(&name) {
            continue;
        }
        out.push((owner.map(str::to_string), name, names));
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// 值按 JSON 数组读取成字符串列表；不是数组或含非字符串元素时返回 None。
fn json_string_list(v: &crate::value::Value) -> Option<Vec<String>> {
    match v {
        crate::value::Value::Str(s) => {
            let j = crate::util::is_json_result(s)?;
            json_string_list(&j)
        }
        crate::value::Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match item {
                    crate::value::Value::Str(s) => out.push(s.clone()),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// 清空已求值过的装饰器调用，避免被引入后重复求值。
fn clear_decorators(entry: &mut Arc<BuildDic>) {
    if entry.decorators.is_empty() {
        return;
    }
    Arc::make_mut(entry).decorators.clear();
}

/// 装饰器返回值决定词条去留（与 Python 装饰器一致：返回值替换函数）：
/// 没有输出时默认返回函数指针（保留目标词条）；返回函数指针（`%变量名%` / `%函数@名%`）保留；
/// 返回其它值（含 `true` / `false` / 普通文本）等于把函数替换成非函数值，目标词条移除。
fn keeps(dic: &crate::runner::NebulaDic, out: &str, own: &str) -> bool {
    let Some(last) = out.lines().rev().find(|line| !line.trim().is_empty()) else {
        return true;
    };
    let value = last.trim();
    value == own || dic.data.callable_names().contains(value)
}
