//! 共享状态原语的内置函数：锁、原子整数、共享表。
//!
//! 句柄是纯文本（`锁#N` / `原子#N` / `共享表#N`），可从变量、JSON、并发单元和
//! 任务之间直接传递；内置函数按文本从登记表查回。

use std::sync::Arc;
use std::time::Duration;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::shared_state::{self, AtomicHandle, LockHandle, TableHandle};
use crate::util::any_to_string;
use crate::value::Value;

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

/// 取出第 index 个参数对应的共享表句柄。
fn table_handle(d: &DicInputs, index: usize) -> Result<Arc<TableHandle>> {
    let text = d.inputs.string(index);
    shared_state::lookup_table(&text).ok_or_else(|| {
        err(format!(
            "需要共享表句柄（形如 共享表#1），实际为：{}",
            shown(&text)
        ))
    })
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
    Ok(Value::Str(if got { "true" } else { "false" }.to_string()))
}

/// 尝试加锁 锁：不等待，返回 "true" / "false"。
fn try_lock(d: &mut DicInputs) -> Result<Value> {
    let handle = lock_handle(d, 1)?;
    Ok(Value::Str(
        if handle.try_acquire() {
            "true"
        } else {
            "false"
        }
        .to_string(),
    ))
}

/// 解锁 锁：返回 "true"；未持有时报错。
fn release_lock(d: &mut DicInputs) -> Result<Value> {
    let handle = lock_handle(d, 1)?;
    handle.release().map_err(|e| err(e))?;
    Ok(Value::Str("true".to_string()))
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
    Ok(Value::Str("true".to_string()))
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
    Ok(Value::Str(
        if handle.compare_exchange(expected, new) {
            "true"
        } else {
            "false"
        }
        .to_string(),
    ))
}

/// 创建共享表：返回 `共享表#N`。
fn create_table(_d: &mut DicInputs) -> Result<Value> {
    let handle = shared_state::create_table().map_err(|e| err(e))?;
    Ok(Value::Str(handle.display()))
}

/// 共享表设置 表 键 值：返回 "true"。
fn table_set(d: &mut DicInputs) -> Result<Value> {
    let handle = table_handle(d, 1)?;
    let key = text_of(&d.inputs.get_cloned(2));
    let value = text_of(&d.inputs.get_cloned(3));
    if key.trim().is_empty() {
        return Err(err("键不能为空"));
    }
    handle.set(key, value);
    Ok(Value::Str("true".to_string()))
}

/// 共享表获取 表 键：返回文本，不存在返回空串。
fn table_get(d: &mut DicInputs) -> Result<Value> {
    let handle = table_handle(d, 1)?;
    let key = text_of(&d.inputs.get_cloned(2));
    Ok(Value::Str(handle.get(&key).unwrap_or_default()))
}

/// 共享表删除 表 键：返回 "true" / "false"。
fn table_delete(d: &mut DicInputs) -> Result<Value> {
    let handle = table_handle(d, 1)?;
    let key = text_of(&d.inputs.get_cloned(2));
    Ok(Value::Str(
        if handle.remove(&key) { "true" } else { "false" }.to_string(),
    ))
}

/// 共享表键 表：返回按插入顺序排列的 JSON 数组。
fn table_keys(d: &mut DicInputs) -> Result<Value> {
    let handle = table_handle(d, 1)?;
    Ok(Value::list(
        handle.keys().into_iter().map(Value::Str).collect(),
    ))
}

/// 共享表原子加 表 键 [增量]：读改写一次完成，返回新值，增量缺省 1。
fn table_add(d: &mut DicInputs) -> Result<Value> {
    let handle = table_handle(d, 1)?;
    let key = text_of(&d.inputs.get_cloned(2));
    if key.trim().is_empty() {
        return Err(err("键不能为空"));
    }
    let delta = int_arg(d, 3, 1)?;
    Ok(Value::Int(handle.add(&key, delta).map_err(|e| err(e))?))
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

    super::reg("创建共享表", 1, false, create_table);
    super::reg("共享表设置", 4, false, table_set);
    super::reg("共享表获取", 3, false, table_get);
    super::reg("共享表删除", 3, false, table_delete);
    super::reg("共享表键", 2, false, table_keys);
    super::reg("共享表原子加", 4, false, table_add);
}
