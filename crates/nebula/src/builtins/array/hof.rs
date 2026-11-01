//! 数组高阶函数：映射、过滤、归约、按键排序。
//!
//! 回调一律是 `$引用 函数$` 或函数框得到的函数值；每次调用以闭包捕获环境播种，
//! 注入实参后执行，返回值按 JSON 解析成结构化值（解析失败按文本）。

use std::cmp::Ordering;
use std::sync::Arc;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::FuncBox;
use crate::value::Value;

use super::super::err;
use super::super::reg;

/// 读取数组参数：结构化列表或 JSON 数组文本。
fn list_arg(d: &DicInputs, i: usize) -> Result<Vec<Value>> {
    let v = d
        .inputs
        .get(i)
        .ok_or_else(|| err("缺少数组参数（JSON 数组）"))?;
    match &v {
        Value::List(items) => Ok((**items).clone()),
        Value::Str(s) => match crate::util::is_json_result(s) {
            Some(Value::List(items)) => Ok((*items).clone()),
            _ => Err(err(format!("需要 JSON 数组，实际为：{}", s))),
        },
        other => Err(err(format!(
            "需要 JSON 数组，实际为：{}",
            crate::util::any_to_string(other)
        ))),
    }
}

/// 读取函数值参数。
fn func_arg(d: &DicInputs, i: usize) -> Result<Arc<FuncBox>> {
    match d.inputs.get(i) {
        Some(Value::Func(f)) => Ok(f.clone()),
        Some(other) => Err(err(format!(
            "需要函数值（先用 `$引用 函数名$` 取得），实际为：{}",
            crate::util::any_to_string(&other)
        ))),
        None => Err(err("缺少函数值参数（先用 `$引用 函数名$` 取得）")),
    }
}

/// 调用回调并返回结构化结果。
fn call(d: &mut DicInputs, f: &Arc<FuncBox>, args: Vec<Value>) -> Result<Value> {
    crate::interp::call_func_value(&d.dic, &d.v, f, args).map_err(err)
}

/// 回调用真值：布尔 / 数值按值判断，文本按 `false` / `0` / `null` / 空串为假。
fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Null => false,
        other => {
            let t = crate::util::any_to_string(other);
            !matches!(
                t.trim(),
                "" | "false" | "False" | "FALSE" | "0" | "null" | "NULL" | "Null"
            )
        }
    }
}

/// 排序键比较：两侧都能当数字时按数值，否则按文本。
fn cmp_key(a: &Value, b: &Value) -> Ordering {
    let num = |v: &Value| match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Str(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        _ => crate::util::any_to_string(a).cmp(&crate::util::any_to_string(b)),
    }
}

/// `数组映射 数组 回调`：逐项调用，返回结果列表。
fn map(d: &mut DicInputs) -> Result<Value> {
    let items = list_arg(d, 1)?;
    let f = func_arg(d, 2)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(call(d, &f, vec![item])?);
    }
    Ok(Value::list(out))
}

/// `数组过滤 数组 回调`：保留回调结果为真的元素。
fn filter(d: &mut DicInputs) -> Result<Value> {
    let items = list_arg(d, 1)?;
    let f = func_arg(d, 2)?;
    let mut out = Vec::new();
    for item in items {
        if truthy(&call(d, &f, vec![item.clone()])?) {
            out.push(item);
        }
    }
    Ok(Value::list(out))
}

/// `数组归约 数组 初值 回调`：回调收到 `(累计值, 当前元素)`。
fn reduce(d: &mut DicInputs) -> Result<Value> {
    let items = list_arg(d, 1)?;
    let mut acc = d.inputs.get(2).cloned().unwrap_or(Value::Null);
    let f = func_arg(d, 3)?;
    for item in items {
        acc = call(d, &f, vec![acc, item])?;
    }
    Ok(acc)
}

/// `数组排序By 数组 回调`：回调返回排序键，稳定升序。
fn sort_by(d: &mut DicInputs) -> Result<Value> {
    let items = list_arg(d, 1)?;
    let f = func_arg(d, 2)?;
    let mut keyed = Vec::with_capacity(items.len());
    for item in items {
        let key = call(d, &f, vec![item.clone()])?;
        keyed.push((key, item));
    }
    keyed.sort_by(|a, b| cmp_key(&a.0, &b.0));
    Ok(Value::list(keyed.into_iter().map(|(_, item)| item).collect()))
}

/// 注册数组高阶函数。
pub(super) fn register() {
    reg("数组映射", 2, false, map);
    reg("数组过滤", 2, false, filter);
    reg("数组归约", 3, false, reduce);
    reg("数组排序By", 2, false, sort_by);
}
