//! 共享状态原语的内置函数：锁、原子整数、字典、可变列表、令牌桶限流器。

use std::sync::Arc;
use std::time::Duration;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::state::shared_state::{self, AtomicHandle, DictHandle, LimiterHandle, ListHandle, LockHandle};
use crate::runtime::core::value::convert::any_to_string;
use crate::runtime::core::value::Value;

use super::err;

/// 取出第 index 个参数对应的锁句柄。
fn lock_handle(d: &DicInputs, index: usize) -> Result<Arc<LockHandle>> {
    let text = d.inputs.string(index);
    shared_state::lookup_lock(&text)
        .ok_or_else(|| err(format!("需要锁句柄（形如 锁#1），实际为：{}", shown(&text))))
}

/// 取出第 index 个参数对应的原子句柄。
fn atomic_handle(d: &DicInputs, index: usize) -> Result<Arc<AtomicHandle>> {
    let text = d.inputs.string(index);
    shared_state::lookup_atomic(&text).ok_or_else(|| {
        err(format!(
            "需要原子句柄（形如 原子#1），实际为：{}",
            shown(&text)
        ))
    })
}

/// 取出第 index 个参数对应的字典句柄。
fn dict_handle(d: &DicInputs, index: usize) -> Result<Arc<DictHandle>> {
    let text = d.inputs.string(index);
    shared_state::lookup_dict(&text).ok_or_else(|| {
        err(format!(
            "需要字典句柄（形如 字典#1），实际为：{}",
            shown(&text)
        ))
    })
}

/// 取出第 index 个参数对应的限流器句柄。
fn limiter_handle(d: &DicInputs, index: usize) -> Result<Arc<LimiterHandle>> {
    let text = d.inputs.string(index);
    shared_state::lookup_limiter(&text).ok_or_else(|| {
        err(format!(
            "需要限流器句柄（形如 限流器#1），实际为：{}",
            shown(&text)
        ))
    })
}

/// 取出第 index 个参数对应的列表句柄。
fn list_handle(d: &DicInputs, index: usize) -> Result<Arc<ListHandle>> {
    let text = d.inputs.string(index);
    shared_state::lookup_list(&text).ok_or_else(|| {
        err(format!(
            "需要列表句柄（形如 列表#1），实际为：{}",
            shown(&text)
        ))
    })
}

/// 读第 index 个参数的浮点数。
fn float_arg(d: &DicInputs, index: usize) -> Result<f64> {
    let value = d.inputs.get_cloned(index);
    match value {
        Value::Int(n) => Ok(n as f64),
        Value::Float(f) => Ok(f),
        Value::Str(text) => text
            .trim()
            .parse::<f64>()
            .map_err(|_| err(format!("需要数字，实际为：{}", shown(&text)))),
        Value::Null => Err(err("需要数字，实际为：空")),
        other => Err(err(format!(
            "需要数字，实际为：{}",
            shown(&text_of(&other))
        ))),
    }
}

/// 错误信息里展示的句柄文本。
fn shown(text: &str) -> String {
    if text.trim().is_empty() {
        "空".to_string()
    } else {
        text.to_string()
    }
}

/// 把参数转成文本：字符串原样，其它值按引擎的文本化规则。
fn text_of(value: &Value) -> String {
    match value {
        Value::Str(text) => text.clone(),
        other => any_to_string(other),
    }
}

/// 读第 index 个参数的整数；缺省或空串返回 default。
fn int_arg(d: &DicInputs, index: usize, default: i64) -> Result<i64> {
    let Some(value) = d.inputs.get(index) else {
        return Ok(default);
    };
    let text = text_of(value);
    let text = text.trim();
    if text.is_empty() {
        return Ok(default);
    }
    text.parse::<i64>()
        .map_err(|_| err(format!("需要整数，实际为：{}", text)))
}

/// 读必填整数参数。
fn required_int(d: &DicInputs, index: usize) -> Result<i64> {
    let text = text_of(&d.inputs.get_cloned(index));
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(err("需要整数，实际为：空"));
    }
    text.parse::<i64>()
        .map_err(|_| err(format!("需要整数，实际为：{}", text)))
}

/// 读可选超时毫秒：缺省一直等，0 只尝试一次，负数报错。
fn timeout_arg(d: &DicInputs, index: usize) -> Result<Option<Duration>> {
    if d.inputs.len() < index {
        return Ok(None);
    }
    let text = d.inputs.string(index);
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let ms = text
        .parse::<i64>()
        .map_err(|_| err(format!("超时毫秒需要非负整数，实际为：{}", text)))?;
    if ms < 0 {
        return Err(err("超时毫秒不能为负数"));
    }
    Ok(Some(Duration::from_millis(ms as u64)))
}

/// 创建锁：返回 `锁#N`。
fn create_lock(_d: &mut DicInputs) -> Result<Value> {
    let handle = shared_state::create_lock().map_err(|e| err(e))?;
    Ok(Value::Str(handle.display()))
}

/// 加锁 锁 [超时毫秒]：拿到返回 "true"，超时返回 "false"。
fn acquire_lock(d: &mut DicInputs) -> Result<Value> {
    let handle = lock_handle(d, 1)?;
    let timeout = timeout_arg(d, 2)?;
    let got = handle.acquire(timeout).map_err(|e| err(e))?;
    Ok(Value::Bool(got))
}

/// 尝试加锁 锁：不等待，返回 "true" / "false"。
fn try_lock(d: &mut DicInputs) -> Result<Value> {
    let handle = lock_handle(d, 1)?;
    Ok(Value::Bool(handle.try_acquire()))
}

/// 解锁 锁：返回 "true"；未持有时报错。
fn release_lock(d: &mut DicInputs) -> Result<Value> {
    let handle = lock_handle(d, 1)?;
    handle.release().map_err(|e| err(e))?;
    Ok(Value::Bool(true))
}

/// 创建原子 [初值]：返回 `原子#N`，初值缺省 0。
fn create_atomic(d: &mut DicInputs) -> Result<Value> {
    let initial = int_arg(d, 1, 0)?;
    let handle = shared_state::create_atomic(initial).map_err(|e| err(e))?;
    Ok(Value::Str(handle.display()))
}

/// 原子读 原子：返回当前值。
fn atomic_read(d: &mut DicInputs) -> Result<Value> {
    let handle = atomic_handle(d, 1)?;
    Ok(Value::Int(handle.load()))
}

/// 原子写 原子 值：返回 "true"。
fn atomic_write(d: &mut DicInputs) -> Result<Value> {
    let handle = atomic_handle(d, 1)?;
    let value = required_int(d, 2)?;
    handle.store(value);
    Ok(Value::Bool(true))
}

/// 原子加 原子 [增量]：返回加完后的值，增量缺省 1。
fn atomic_add(d: &mut DicInputs) -> Result<Value> {
    let handle = atomic_handle(d, 1)?;
    let delta = int_arg(d, 2, 1)?;
    Ok(Value::Int(handle.add(delta).map_err(|e| err(e))?))
}

/// 原子交换 原子 值：返回旧值。
fn atomic_swap(d: &mut DicInputs) -> Result<Value> {
    let handle = atomic_handle(d, 1)?;
    let value = required_int(d, 2)?;
    Ok(Value::Int(handle.swap(value)))
}

/// 原子比较并交换 原子 期望 新值：返回 "true" / "false"。
fn atomic_compare_exchange(d: &mut DicInputs) -> Result<Value> {
    let handle = atomic_handle(d, 1)?;
    let expected = required_int(d, 2)?;
    let new = required_int(d, 3)?;
    Ok(Value::Bool(handle.compare_exchange(expected, new)))
}

/// 创建字典：返回 `字典#N`。
fn create_dict(_d: &mut DicInputs) -> Result<Value> {
    let handle = shared_state::create_dict().map_err(|e| err(e))?;
    Ok(Value::Str(handle.display()))
}

/// 字典读 字典 键 [默认值]：键不存在时返回默认值（缺省空文本）。
fn dict_read(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    let key = d.inputs.string(2);
    if key.is_empty() {
        return Err(err("字典读：键不能为空"));
    }
    match dict.get(&key) {
        Some(value) => Ok(value),
        None if d.inputs.len() >= 3 => Ok(d.inputs.get_cloned(3)),
        None => Ok(Value::Str(String::new())),
    }
}

/// 字典写 字典 键 值：返回 "true"。
fn dict_write(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    let key = d.inputs.string(2);
    if key.is_empty() {
        return Err(err("字典写：键不能为空"));
    }
    dict.set(key, d.inputs.get_cloned(3));
    Ok(Value::Bool(true))
}

/// 字典删 字典 键：返回 "true" / "false"。
fn dict_remove(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    let key = d.inputs.string(2);
    if key.is_empty() {
        return Err(err("字典删：键不能为空"));
    }
    Ok(Value::Bool(dict.remove(&key)))
}

/// 字典存在 字典 键：返回 "true" / "false"。
fn dict_contains(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    let key = d.inputs.string(2);
    if key.is_empty() {
        return Err(err("字典存在：键不能为空"));
    }
    Ok(Value::Bool(dict.contains(&key)))
}

/// 字典键 字典：返回 JSON 数组文本（按插入顺序）。
fn dict_keys(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    Ok(Value::Str(
        serde_json::to_string(&dict.keys()).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// 字典长度 字典：返回键数量。
fn dict_len(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    Ok(Value::Int(dict.len() as i64))
}

/// 字典清空 字典：返回 "true"。
fn dict_clear(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    dict.clear();
    Ok(Value::Bool(true))
}

/// 字典全部 字典：返回 JSON 对象文本。
fn dict_all(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    let mut object = serde_json::Map::new();
    for (key, value) in dict.snapshot() {
        object.insert(key, crate::runtime::core::value::convert::value_to_json(&value));
    }
    Ok(Value::Str(serde_json::Value::Object(object).to_string()))
}

/// 字典原子加 字典 键 [增量]：返回加完后的值，增量缺省 1。
fn dict_add(d: &mut DicInputs) -> Result<Value> {
    let dict = dict_handle(d, 1)?;
    let key = d.inputs.string(2);
    if key.is_empty() {
        return Err(err("字典原子加：键不能为空"));
    }
    let delta = int_arg(d, 3, 1)?;
    Ok(Value::Int(dict.add(&key, delta).map_err(|e| err(e))?))
}

/// 创建列表 [容量]：返回 `列表#N`，容量只影响预分配、不限制长度。
fn create_list(d: &mut DicInputs) -> Result<Value> {
    let capacity = int_arg(d, 1, 0)?;
    if capacity < 0 || capacity as u128 > shared_state::MAX_LIST_CAPACITY as u128 {
        return Err(err(format!(
            "容量需要 0 到 {} 之间的整数",
            shared_state::MAX_LIST_CAPACITY
        )));
    }
    let handle = shared_state::create_list(capacity as usize).map_err(|e| err(e))?;
    Ok(Value::Str(handle.display()))
}

/// 列表追加 列表 值...：返回追加后的长度。
fn list_extend(d: &mut DicInputs) -> Result<Value> {
    let handle = list_handle(d, 1)?;
    if d.inputs.len() < 2 {
        return Err(err("列表追加：缺少要追加的值"));
    }
    let values = (2..=d.inputs.len())
        .map(|i| append_value(d.inputs.get_cloned(i)))
        .collect();
    Ok(Value::Int(handle.extend(values) as i64))
}

/// 列表取 列表 索引：支持负索引（-1 为最后一个）。
fn list_get(d: &mut DicInputs) -> Result<Value> {
    let handle = list_handle(d, 1)?;
    let index = required_int(d, 2)?;
    handle.get(index).map_err(|e| err(e))
}

/// 列表长度 列表：返回元素个数。
fn list_len(d: &mut DicInputs) -> Result<Value> {
    let handle = list_handle(d, 1)?;
    Ok(Value::Int(handle.len() as i64))
}

/// 列表完成 列表：返回 JSON 数组快照，句柄可以继续追加。
fn list_finish(d: &mut DicInputs) -> Result<Value> {
    let handle = list_handle(d, 1)?;
    Ok(Value::Str(any_to_string(&Value::list(handle.snapshot()))))
}

/// 追加值：能按 JSON 解析的文本存结构，其余保持文本。
fn append_value(value: Value) -> Value {
    match value {
        Value::Str(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(json) => crate::runtime::core::value::convert::json_to_value(&json),
            Err(_) => Value::Str(text),
        },
        other => other,
    }
}

/// 创建限流器 速率 [容量]：返回 `限流器#N`，容量缺省取速率（至少 1）。
fn create_limiter(d: &mut DicInputs) -> Result<Value> {
    let rate = float_arg(d, 1)?;
    let capacity = if d.inputs.len() >= 2 {
        float_arg(d, 2)?
    } else {
        rate.max(1.0)
    };
    let handle = shared_state::create_limiter(rate, capacity).map_err(|e| err(e))?;
    Ok(Value::Str(handle.display()))
}

/// 限流 限流器 [令牌数]：取到返回 "true"，取不到返回 "false"。
fn limiter_take(d: &mut DicInputs) -> Result<Value> {
    let limiter = limiter_handle(d, 1)?;
    let tokens = if d.inputs.len() >= 2 {
        float_arg(d, 2)?
    } else {
        1.0
    };
    if !tokens.is_finite() || tokens <= 0.0 {
        return Err(err("限流：令牌数必须大于 0"));
    }
    Ok(Value::Bool(limiter.take(tokens)))
}

/// 限流器状态 限流器：返回 {剩余,容量,速率} JSON 文本。
fn limiter_status(d: &mut DicInputs) -> Result<Value> {
    let limiter = limiter_handle(d, 1)?;
    let (left, capacity, rate) = limiter.snapshot();
    let body = serde_json::json!({
        "剩余": left,
        "容量": capacity,
        "速率": rate,
    });
    Ok(Value::Str(body.to_string()))
}

/// 注册共享状态相关的内置函数。
pub fn register() {
    super::reg("创建锁", 1, false, create_lock);
    super::reg("加锁", 3, false, acquire_lock);
    super::reg("尝试加锁", 2, false, try_lock);
    super::reg("解锁", 2, false, release_lock);

    super::reg("创建原子", 2, false, create_atomic);
    super::reg("原子读", 2, false, atomic_read);
    super::reg("原子写", 3, false, atomic_write);
    super::reg("原子加", 3, false, atomic_add);
    super::reg("原子交换", 3, false, atomic_swap);
    super::reg("原子比较并交换", 4, false, atomic_compare_exchange);

    super::reg("创建字典", 0, false, create_dict);
    super::reg("字典读", 3, false, dict_read);
    super::reg("字典写", 3, false, dict_write);
    super::reg("字典删", 2, false, dict_remove);
    super::reg("字典存在", 2, false, dict_contains);
    super::reg("字典键", 1, false, dict_keys);
    super::reg("字典长度", 1, false, dict_len);
    super::reg("字典清空", 1, false, dict_clear);
    super::reg("字典全部", 1, false, dict_all);
    super::reg("字典原子加", 3, false, dict_add);
    super::reg("创建列表", 1, false, create_list);
    super::reg("列表追加", 2, true, list_extend);
    super::reg("列表取", 2, false, list_get);
    super::reg("列表长度", 1, false, list_len);
    super::reg("列表完成", 1, false, list_finish);

    super::reg("创建限流器", 2, false, create_limiter);
    super::reg("限流", 2, false, limiter_take);
    super::reg("限流器状态", 1, false, limiter_status);
}
