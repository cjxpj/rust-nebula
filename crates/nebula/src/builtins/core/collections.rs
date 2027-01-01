//! 容器与算法：堆、优先队列、二分查找、有序插入、队列。
//!
//! 堆与队列是「句柄即值」的轻量对象：用 JSON 对象文本表示，字段存实际数据，
//! 通过 `$JSON设置$` 风格回写，避免引入新的 Value 变体。

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::builtins::{err};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

type E = crate::base::error::EngineError;

/// 从 JSON 文本读取数值数组。
fn number_list(d: &DicInputs, i: usize) -> Result<Vec<f64>, E> {
    let v = d.inputs.get(i);
    let values: Vec<Value> = match v {
        Some(Value::List(items)) => items.snapshot(),
        Some(Value::Tuple(items)) => (**items).clone(),
        Some(Value::Str(s)) => match crate::runtime::core::value::convert::is_json_result(s) {
            Some(Value::List(items)) => items.snapshot(),
            _ => return Err(err(format!("参数 {} 需要 JSON 数组", i))),
        },
        Some(Value::Null) | None => Vec::new(),
        _ => return Err(err(format!("参数 {} 需要 JSON 数组", i))),
    };
    Ok(values.iter().map(util_f64).collect())
}

/// 数组 → JSON 数组文本（保留整数形态）。
fn numbers_to_json(values: &[f64]) -> Value {
    Value::Str(number_array_json(values))
}

fn number_array_json(values: &[f64]) -> String {
    let parts: Vec<String> = values.iter().map(|v| number_text(*v)).collect();
    format!("[{}]", parts.join(","))
}

/// 数值 → 文本：整数形态去掉 `.0`，非有限值保持原样。
fn number_text(v: f64) -> String {
    if v.fract() == 0.0 && v.is_finite() && v.abs() < 9e15 {
        format!("{}", v as i64)
    } else {
        v.to_string()
    }
}

/// 数值 → 值：统一 Number。
fn number_value(v: f64) -> Value {
    Value::number(v)
}

/// 句柄对象的统一序列化：`{"类型":…,"数据":[…]}`。
fn handle_json(kind: &str, data: &Value) -> Value {
    let json = serde_json::to_string(&crate::runtime::core::value::convert::value_to_json(data))
        .unwrap_or_else(|_| "[]".to_string());
    Value::Str(format!("{{\"类型\":\"{}\",\"数据\":{}}}", kind, json))
}

fn util_f64(v: &Value) -> f64 {
    match v {
        Value::Number(n) => crate::runtime::core::value::number::to_f64(n),
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Str(s) => crate::runtime::core::value::number::parse(s)
            .map(|n| crate::runtime::core::value::number::to_f64(&n))
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// 最小 N 个：用最大堆保留 N 个最小元素。
fn smallest_n(d: &DicInputs) -> Result<Value, E> {
    let values = number_list(d, 1)?;
    let n = d.inputs.int_checked(2, 0, i64::MAX).map_err(err)?.max(0) as usize;
    if n == 0 || values.is_empty() {
        return Ok(numbers_to_json(&[]));
    }
    let mut heap: BinaryHeap<OrderedFloat> = BinaryHeap::new();
    for v in values {
        let x = OrderedFloat(v);
        if heap.len() < n {
            heap.push(x);
        } else if x < *heap.peek().unwrap() {
            heap.pop();
            heap.push(x);
        }
    }
    let mut out: Vec<f64> = heap.into_vec().into_iter().map(|x| x.0).collect();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    Ok(numbers_to_json(&out))
}

/// 最大 N 个：用最小堆保留 N 个最大元素。
fn largest_n(d: &DicInputs) -> Result<Value, E> {
    let values = number_list(d, 1)?;
    let n = d.inputs.int_checked(2, 0, i64::MAX).map_err(err)?.max(0) as usize;
    if n == 0 || values.is_empty() {
        return Ok(numbers_to_json(&[]));
    }
    let mut heap: BinaryHeap<std::cmp::Reverse<OrderedFloat>> = BinaryHeap::new();
    for v in values {
        let x = std::cmp::Reverse(OrderedFloat(v));
        if heap.len() < n {
            heap.push(x);
        } else if x < *heap.peek().unwrap() {
            heap.pop();
            heap.push(x);
        }
    }
    let mut out: Vec<f64> = heap.into_vec().into_iter().map(|x| (x.0).0).collect();
    out.sort_by(|a, b| b.partial_cmp(a).unwrap_or(Ordering::Equal));
    Ok(numbers_to_json(&out))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OrderedFloat(f64);

impl Eq for OrderedFloat {}

impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .partial_cmp(&other.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| self.0.to_bits().cmp(&other.0.to_bits()))
    }
}

/// `二分查找 有序数组 目标`：返回首个匹配下标，未找到返回 -1。
fn binary_search(d: &DicInputs) -> Result<Value, E> {
    let values = number_list(d, 1)?;
    let target = util_f64(d.inputs.get(2).unwrap_or(&Value::Null));
    let mut lo = 0usize;
    let mut hi = values.len();
    let mut found = None;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match values[mid].partial_cmp(&target).unwrap_or(Ordering::Equal) {
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
            Ordering::Equal => {
                found = Some(mid);
                hi = mid;
            }
        }
    }
    Ok(Value::number(found.map(|i| i as f64).unwrap_or(-1.0)))
}

/// `有序插入 有序数组 值`：保持升序，返回新数组。
fn ordered_insert(d: &DicInputs) -> Result<Value, E> {
    let mut values = number_list(d, 1)?;
    let target = util_f64(d.inputs.get(2).unwrap_or(&Value::Null));
    let pos = values.partition_point(|x| *x < target);
    values.insert(pos, target);
    Ok(numbers_to_json(&values))
}

/// 队列 / 堆句柄：JSON 对象文本 `{"类型":"队列","数据":[...]}`。
/// 这里用数组文本承载，配合专门的出队/入队函数返回结果与余量。
/// `队列创建`：返回空队列 JSON。
pub(crate) fn queue_new(_d: &mut DicInputs) -> Result<Value, E> {
    Ok(Value::Str("{\"类型\":\"队列\",\"数据\":[]}".to_string()))
}

fn queue_data(d: &DicInputs) -> Result<Vec<Value>, E> {
    let s = d.inputs.string(1);
    match crate::runtime::core::value::convert::is_json_result(&s) {
        Some(Value::Map(m)) => match m.get("数据") {
            Some(Value::List(items)) => Ok(items.snapshot()),
            _ => Err(err("队列格式错误：缺少 数据 数组")),
        },
        _ => Err(err("参数 1 需要队列对象（队列创建 的返回值）")),
    }
}

fn queue_to_json(items: &[Value]) -> Value {
    handle_json("队列", &Value::list(items.to_vec()))
}

/// `入队 队列 值`：返回新队列。
pub(crate) fn queue_push(d: &mut DicInputs) -> Result<Value, E> {
    let mut items = queue_data(d)?;
    items.push(d.inputs.get_cloned(2));
    Ok(queue_to_json(&items))
}

/// `出队 队列`：返回 `{"值":..., "队列":...}`。
pub(crate) fn queue_pop(d: &mut DicInputs) -> Result<Value, E> {
    let mut items = queue_data(d)?;
    if items.is_empty() {
        return Ok(Value::Str(
            "{\"值\":null,\"队列\":{\"类型\":\"队列\",\"数据\":[]}}".to_string(),
        ));
    }
    let head = items.remove(0);
    let head_json = serde_json::to_string(&crate::runtime::core::value::convert::value_to_json(&head))
        .unwrap_or_else(|_| "null".to_string());
    let rest = queue_to_json(&items);
    Ok(Value::Str(format!(
        "{{\"值\":{},\"队列\":{}}}",
        head_json,
        crate::runtime::core::value::convert::any_to_string(&rest)
    )))
}

/// `堆创建`：返回空堆对象。
pub(crate) fn heap_new(_d: &mut DicInputs) -> Result<Value, E> {
    Ok(Value::Str("{\"类型\":\"堆\",\"数据\":[]}".to_string()))
}

fn heap_data(d: &DicInputs) -> Result<Vec<f64>, E> {
    let s = d.inputs.string(1);
    match crate::runtime::core::value::convert::is_json_result(&s) {
        Some(Value::Map(m)) => match m.get("数据") {
            Some(Value::List(items)) => Ok(items.iter().map(|v| util_f64(&v)).collect()),
            _ => Err(err("堆格式错误：缺少 数据 数组")),
        },
        _ => Err(err("参数 1 需要堆对象（堆创建 的返回值）")),
    }
}

fn heap_to_json(items: &[f64]) -> Value {
    handle_json(
        "堆",
        &Value::list(items.iter().map(|v| number_value(*v)).collect()),
    )
}

/// `堆压入 堆 值`：二分插入保持升序（整堆重排是 O(n log n)，插入是 O(n)）。
pub(crate) fn heap_push(d: &mut DicInputs) -> Result<Value, E> {
    let mut items = heap_data(d)?;
    let x = util_f64(d.inputs.get(2).unwrap_or(&Value::Null));
    let pos = items.partition_point(|v| *v < x);
    items.insert(pos, x);
    Ok(heap_to_json(&items))
}

/// `堆弹出 堆`：返回 `{"值":..., "堆":...}`，空堆值为 null。
pub(crate) fn heap_pop(d: &mut DicInputs) -> Result<Value, E> {
    let mut items = heap_data(d)?;
    // 外部传入的堆对象不保证有序，弹出前补一次排序。
    items.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let Some(head) = items.first().copied() else {
        return Ok(Value::Str(
            "{\"值\":null,\"堆\":{\"类型\":\"堆\",\"数据\":[]}}".to_string(),
        ));
    };
    items.remove(0);
    let rest = heap_to_json(&items);
    Ok(Value::Str(format!(
        "{{\"值\":{},\"堆\":{}}}",
        number_text(head),
        crate::runtime::core::value::convert::any_to_string(&rest)
    )))
}

/// 内置函数「最大N个」实现。
pub(crate) fn max_n(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    largest_n(d)
}

/// 内置函数「最小N个」实现。
pub(crate) fn min_n(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    smallest_n(d)
}

/// 内置函数「二分查找」实现。
pub(crate) fn binary_search_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    binary_search(d)
}

/// 内置函数「有序插入」实现。
pub(crate) fn sorted_insert(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    ordered_insert(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::inputs::{Args, DicInputs};
    use crate::runtime::core::model::{BuildValue, SingleValue};
    use crate::runtime::core::value::DicVal;
    use std::sync::Arc;

    fn d(args: &[&str]) -> DicInputs {
        let mut list = vec!["f".to_string()];
        list.extend(args.iter().map(|s| s.to_string()));
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

    #[test]
    fn smallest_largest_n() {
        let mut inputs = d(&["[5,3,9,1,7]", "3"]);
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&smallest_n(&inputs).unwrap()),
            "[1,3,5]"
        );
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&largest_n(&inputs).unwrap()),
            "[9,7,5]"
        );
        inputs = d(&["[]", "3"]);
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&smallest_n(&inputs).unwrap()),
            "[]"
        );
    }

    #[test]
    fn binary_search_and_insert() {
        let mut inputs = d(&["[1,3,5,7]", "5"]);
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&binary_search(&inputs).unwrap()),
            "2"
        );
        inputs = d(&["[1,3,5,7]", "4"]);
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&binary_search(&inputs).unwrap()),
            "-1"
        );
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&ordered_insert(&inputs).unwrap()),
            "[1,3,4,5,7]"
        );
    }

    #[test]
    fn queue_and_heap() {
        let mut q = queue_new(&mut d(&[])).unwrap();
        let s = crate::runtime::core::value::convert::any_to_string(&q);
        let mut inputs = d(&[&s, "a"]);
        q = queue_push(&mut inputs).unwrap();
        let s2 = crate::runtime::core::value::convert::any_to_string(&q);
        let mut inputs2 = d(&[&s2, "b"]);
        q = queue_push(&mut inputs2).unwrap();
        let s3 = crate::runtime::core::value::convert::any_to_string(&q);
        let mut inputs3 = d(&[&s3]);
        let pop = queue_pop(&mut inputs3).unwrap();
        assert!(crate::runtime::core::value::convert::any_to_string(&pop).contains("\"值\":\"a\""));

        let h = heap_new(&mut d(&[])).unwrap();
        let hs = crate::runtime::core::value::convert::any_to_string(&h);
        let mut hi = d(&[&hs, "5"]);
        let h1 = heap_push(&mut hi).unwrap();
        let hs1 = crate::runtime::core::value::convert::any_to_string(&h1);
        let mut hi2 = d(&[&hs1, "2"]);
        let h2 = heap_push(&mut hi2).unwrap();
        let hs2 = crate::runtime::core::value::convert::any_to_string(&h2);
        let mut hi3 = d(&[&hs2]);
        let popped = heap_pop(&mut hi3).unwrap();
        assert!(crate::runtime::core::value::convert::any_to_string(&popped).contains("\"值\":2"));
    }
}
