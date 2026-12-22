//! 数组高阶函数：映射、过滤、归约、按键排序。

use std::cmp::Ordering;
use std::sync::Arc;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::FuncBox;
use crate::runtime::core::value::Value;

use super::super::err;
use super::super::reg;
use super::super::truthy;

/// 读取数组参数：结构化列表或 JSON 数组文本。
fn list_arg(d: &DicInputs, i: usize) -> Result<Vec<Value>> {
    let v = d
        .inputs
        .get(i)
        .ok_or_else(|| err("缺少数组参数（JSON 数组）"))?;
    match &v {
        Value::List(items) => Ok(items.snapshot()),
        Value::Tuple(items) => Ok((**items).clone()),
        Value::Str(s) => match crate::runtime::core::value::convert::is_json_result(s) {
            Some(Value::List(items)) => Ok(items.snapshot()),
            _ => Err(err(format!("需要 JSON 数组，实际为：{}", s))),
        },
        other => Err(err(format!(
            "需要 JSON 数组，实际为：{}",
            crate::runtime::core::value::convert::any_to_string(other)
        ))),
    }
}

/// 读取函数值参数。
fn func_arg(d: &DicInputs, i: usize) -> Result<Arc<FuncBox>> {
    match d.inputs.get(i) {
        Some(Value::Func(f)) => Ok(f.clone()),
        Some(other) => Err(err(format!(
            "需要函数值（用 `%函数@名%` 或 `[函数]` 函数框取得），实际为：{}",
            crate::runtime::core::value::convert::any_to_string(&other)
        ))),
        None => Err(err(
            "缺少函数值参数（用 `%函数@名%` 或 `[函数]` 函数框取得）",
        )),
    }
}

/// 调用回调并返回结构化结果。
fn call(d: &mut DicInputs, f: &Arc<FuncBox>, args: Vec<Value>) -> Result<Value> {
    crate::runtime::exec::interp::call_func_value(&d.dic, &d.v, f, args).map_err(err)
}

/// 排序键比较：两侧都能当数字时按数值，否则按文本。
fn cmp_key(a: &Value, b: &Value) -> Ordering {
    let num = |v: &Value| match v {
        Value::Number(f) => Some(crate::runtime::core::value::number::to_f64(f)),
        Value::Str(s) => crate::runtime::core::value::number::parse(s)
            .map(|n| crate::runtime::core::value::number::to_f64(&n)),
        _ => None,
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        _ => crate::runtime::core::value::convert::any_to_string(a).cmp(&crate::runtime::core::value::convert::any_to_string(b)),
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

/// `数组排序By 数组 回调 [倒序]`：回调返回排序键，稳定排序；第三个参数为 true 时降序。
fn sort_by(d: &mut DicInputs) -> Result<Value> {
    let items = list_arg(d, 1)?;
    let f = func_arg(d, 2)?;
    let desc = super::arg_bool(d, 3);
    let mut keyed = Vec::with_capacity(items.len());
    for item in items {
        let key = call(d, &f, vec![item.clone()])?;
        keyed.push((key, item));
    }
    keyed.sort_by(|a, b| {
        let o = cmp_key(&a.0, &b.0);
        if desc {
            o.reverse()
        } else {
            o
        }
    });
    Ok(Value::list(
        keyed.into_iter().map(|(_, item)| item).collect(),
    ))
}

/// 按点号路径取 JSON 字段；缺失路径与 `$JSON解析` 一致，返回空串。
fn field_value(item: &Value, path: &str) -> Value {
    let mut cur = item.clone();
    for seg in path.split('.') {
        cur = match cur {
            Value::Map(m) => m.get(seg).unwrap_or(Value::Str(String::new())),
            Value::List(l) => seg
                .parse::<usize>()
                .ok()
                .and_then(|i| l.get(i))
                .unwrap_or(Value::Str(String::new())),
            Value::Tuple(l) => seg
                .parse::<usize>()
                .ok()
                .and_then(|i| l.get(i).cloned())
                .unwrap_or(Value::Str(String::new())),
            _ => Value::Str(String::new()),
        };
    }
    cur
}

/// `数组排序键 数组 字段 [倒序]`：字段为空时按元素值排序，否则按对象字段排序；
/// 稳定排序，两侧都能转数值时按数值，否则按文本。
fn sort_by_key(d: &mut DicInputs) -> Result<Value> {
    let items = list_arg(d, 1)?;
    let field = d.inputs.string(2).trim().to_string();
    let desc = super::arg_bool(d, 3);
    let mut keyed = Vec::with_capacity(items.len());
    for item in items {
        let key = if field.is_empty() {
            item.clone()
        } else {
            field_value(&item, &field)
        };
        keyed.push((key, item));
    }
    keyed.sort_by(|a, b| {
        let o = cmp_key(&a.0, &b.0);
        if desc {
            o.reverse()
        } else {
            o
        }
    });
    Ok(Value::list(
        keyed.into_iter().map(|(_, item)| item).collect(),
    ))
}

/// 注册数组高阶函数。
pub(super) fn register() {
    reg("数组映射", 2, false, map);
    reg("数组过滤", 2, false, filter);
    reg("数组归约", 3, false, reduce);
    reg("数组排序By", 3, false, sort_by);
    reg("数组排序键", 3, false, sort_by_key);
}
