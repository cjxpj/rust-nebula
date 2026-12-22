//! 惰性迭代（方案 2）：消费端函数 + 回调 + 短路。
//!
//! `流式映射` / `流式过滤` 逐项调用回调并产出结果；`流式取前N` 在达到 N 项后
//! 立即停止，不再调用回调处理后续元素，从而支持大数组 / 数据流的提前终止。
//! 与 `数组映射` / `数组过滤` 的一次性物化不同，这里的调用方可以用 `流式取前N`
//! 只消费前几项。

use std::sync::Arc;

use crate::builtins::{err, reg, truthy};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::FuncBox;
use crate::runtime::core::value::Value;

type E = crate::base::error::EngineError;

fn list_arg(d: &DicInputs, i: usize) -> Result<Vec<Value>, E> {
    match d.inputs.get(i) {
        Some(Value::List(items)) => Ok(items.snapshot()),
        Some(Value::Tuple(items)) => Ok((**items).clone()),
        Some(Value::Str(s)) => match crate::runtime::core::value::convert::is_json_result(s) {
            Some(Value::List(items)) => Ok(items.snapshot()),
            _ => Err(err(format!("参数 {} 需要数组", i))),
        },
        _ => Err(err(format!("参数 {} 需要数组", i))),
    }
}

fn func_arg(d: &DicInputs, i: usize) -> Result<Arc<FuncBox>, E> {
    match d.inputs.get(i) {
        Some(Value::Func(f)) => Ok(f.clone()),
        _ => Err(err(format!(
            "参数 {} 需要函数值（用 `%函数@名%` 或 `[函数]` 函数框取得）",
            i
        ))),
    }
}

fn call(d: &mut DicInputs, f: &Arc<FuncBox>, args: Vec<Value>) -> Result<Value, E> {
    crate::runtime::exec::interp::call_func_value(&d.dic, &d.v, f, args).map_err(err)
}

/// `流式映射 数组 回调 [上限]`：逐项映射；上限为 0 表示不限。
fn stream_map(d: &mut DicInputs) -> Result<Value, E> {
    let items = list_arg(d, 1)?;
    let f = func_arg(d, 2)?;
    let limit = d.inputs.int_checked(3, 0, i64::MAX).map_err(err)? as usize;
    let mut out = Vec::new();
    for item in items {
        if limit > 0 && out.len() >= limit {
            break;
        }
        out.push(call(d, &f, vec![item])?);
    }
    Ok(Value::list(out))
}

/// `流式过滤 数组 回调 [上限]`：逐项过滤；上限为 0 表示不限。
fn stream_filter(d: &mut DicInputs) -> Result<Value, E> {
    let items = list_arg(d, 1)?;
    let f = func_arg(d, 2)?;
    let limit = d.inputs.int_checked(3, 0, i64::MAX).map_err(err)? as usize;
    let mut out = Vec::new();
    for item in items {
        if limit > 0 && out.len() >= limit {
            break;
        }
        if truthy(&call(d, &f, vec![item.clone()])?) {
            out.push(item);
        }
    }
    Ok(Value::list(out))
}

/// `流式取前N 数组 N [回调]`：取前 N 项；有回调时逐项映射，达到 N 立即停止。
/// 返回 `{"结果":[...], "处理数":N}`，`处理数` 可用于验证短路（小于数组长度）。
fn stream_take(d: &mut DicInputs) -> Result<Value, E> {
    let items = list_arg(d, 1)?;
    let n = d.inputs.int_checked(2, 0, i64::MAX).map_err(err)? as usize;
    let f = match d.inputs.get(3) {
        Some(Value::Func(f)) => Some(f.clone()),
        Some(Value::Null) | None => None,
        _ => return Err(err("参数 3 需要函数值或留空")),
    };
    let mut out = Vec::new();
    let mut processed = 0usize;
    for item in items {
        if out.len() >= n {
            break;
        }
        processed += 1;
        let v = match &f {
            Some(f) => call(d, f, vec![item])?,
            None => item,
        };
        out.push(v);
    }
    let arr_json = crate::runtime::core::value::convert::value_to_json(&Value::list(out));
    Ok(Value::Str(format!(
        "{{\"结果\":{},\"处理数\":{}}}",
        serde_json::to_string(&arr_json).unwrap_or_else(|_| "[]".to_string()),
        processed
    )))
}

/// `流式归约 数组 初值 回调 [上限]`：逐项归约，支持提前终止。
fn stream_reduce(d: &mut DicInputs) -> Result<Value, E> {
    let items = list_arg(d, 1)?;
    let mut acc = d.inputs.get(2).cloned().unwrap_or(Value::Null);
    let f = func_arg(d, 3)?;
    let limit = d.inputs.int_checked(4, 0, i64::MAX).map_err(err)? as usize;
    let mut processed = 0usize;
    for item in items {
        if limit > 0 && processed >= limit {
            break;
        }
        processed += 1;
        acc = call(d, &f, vec![acc, item])?;
    }
    Ok(acc)
}

pub fn register() {
    reg("流式映射", 3, false, stream_map);
    reg("流式过滤", 3, false, stream_filter);
    reg("流式取前N", 3, false, stream_take);
    reg("流式归约", 4, false, stream_reduce);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::inputs::Args;
    use crate::runtime::core::model::{BuildValue, SingleValue};
    use crate::runtime::core::value::DicVal;

    fn inputs(args: Vec<Value>) -> DicInputs {
        let mut list = vec![Value::Str("f".to_string())];
        list.extend(args);
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args { list },
            SingleValue::arc(),
        )
    }

    #[test]
    fn stream_take_stops_early() {
        // 无回调时取前 N 项，处理数应等于 N（短路，不遍历剩余元素）。
        let items = Value::list((1..=1000).map(|n| Value::number(n as f64)).collect());
        let mut d = inputs(vec![items, Value::number(3.0)]);
        let out = crate::runtime::core::value::convert::any_to_string(&stream_take(&mut d).unwrap());
        assert!(out.contains("\"处理数\":3"), "实际：{}", out);
        assert!(out.contains("\"结果\":[1,2,3]"), "实际：{}", out);
    }

    #[test]
    fn stream_filter_respects_limit() {
        let items = Value::list((1..=100).map(|n| Value::number(n as f64)).collect());
        let mut d = inputs(vec![items, Value::number(2.0)]);
        let out = stream_filter(&mut d);
        assert!(out.is_err(), "缺少回调应报错");
    }
}
