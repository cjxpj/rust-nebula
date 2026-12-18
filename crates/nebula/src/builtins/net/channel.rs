//! 通道内置函数：创建、发送、接收、关闭、选择。

use std::sync::Arc;
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::base::cancel;
use crate::runtime::state::channel::{self, Channel};
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

use super::err;

/// 超时参数的三种含义。
enum Timeout {
    /// 没写超时：一直等。
    Forever,
    /// 写了 0：只试一次，不等待。
    Attempt,
    /// 等待这么多毫秒。
    Wait(Duration),
}

/// 取出第 index 个参数对应的通道，非通道文本给出清晰错误。
fn handle(d: &DicInputs, index: usize) -> Result<Arc<Channel>> {
    handle_text(&d.inputs.string(index))
}

/// 按文本找通道。
fn handle_text(text: &str) -> Result<Arc<Channel>> {
    channel::lookup(text).ok_or_else(|| {
        let shown = if text.trim().is_empty() {
            "空".to_string()
        } else {
            text.to_string()
        };
        err(format!("需要通道句柄（形如 通道#1），实际为：{}", shown))
    })
}

/// 读超时毫秒：缺省一直等，0 只尝试一次，负数报错。
fn timeout(d: &DicInputs, index: usize) -> Result<Timeout> {
    if d.inputs.len() < index {
        return Ok(Timeout::Forever);
    }
    let text = d.inputs.string(index);
    let text = text.trim();
    if text.is_empty() {
        return Ok(Timeout::Forever);
    }
    let ms = text
        .parse::<i64>()
        .map_err(|_| err(format!("超时毫秒需要非负整数，实际为：{}", text)))?;
    if ms < 0 {
        return Err(err("超时毫秒不能为负数"));
    }
    if ms == 0 {
        return Ok(Timeout::Attempt);
    }
    Ok(Timeout::Wait(Duration::from_millis(ms as u64)))
}

/// 读容量：缺省 0（无界），范围 0 到 1000000。
fn capacity(d: &DicInputs) -> Result<usize> {
    let value = match d.inputs.get(1) {
        Some(value) => value,
        None => return Ok(0),
    };
    let n = match value {
        Value::Int(n) => *n,
        other => {
            let text = match other {
                Value::Str(text) => text.trim().to_string(),
                other => crate::runtime::core::value::convert::any_to_string(other),
            };
            if text.is_empty() {
                return Ok(0);
            }
            text.parse::<i64>()
                .map_err(|_| err("容量需要 0 到 1000000 之间的整数"))?
        }
    };
    if n < 0 || n as u128 > channel::MAX_CAPACITY as u128 {
        return Err(err("容量需要 0 到 1000000 之间的整数"));
    }
    Ok(n as usize)
}

/// 创建通道 [容量]：返回 `通道#N`。
fn create_channel(d: &mut DicInputs) -> Result<Value> {
    let capacity = capacity(d)?;
    let channel = channel::create(capacity).map_err(|e| err(e))?;
    Ok(Value::Str(channel.display()))
}

/// 通道发送 通道 值 [超时毫秒]：成功返回 "true"。
fn send(d: &mut DicInputs) -> Result<Value> {
    let channel = handle(d, 1)?;
    let text = d.inputs.string(2);
    match timeout(d, 3)? {
        Timeout::Attempt => {
            let sent = channel.try_send(text).map_err(|e| err(e))?;
            if sent {
                Ok(Value::Bool(true))
            } else {
                Err(err("通道已满"))
            }
        }
        Timeout::Forever => {
            channel.send(text, None).map_err(|e| err(e))?;
            Ok(Value::Bool(true))
        }
        Timeout::Wait(limit) => {
            channel.send(text, Some(limit)).map_err(|e| err(e))?;
            Ok(Value::Bool(true))
        }
    }
}

/// 通道接收 通道 [超时毫秒]：没数据返回空串。
fn recv(d: &mut DicInputs) -> Result<Value> {
    let channel = handle(d, 1)?;
    let text = match timeout(d, 2)? {
        Timeout::Attempt => channel.try_recv().map_err(|e| err(e))?,
        Timeout::Forever => channel.recv(None).map_err(|e| err(e))?,
        Timeout::Wait(limit) => channel.recv(Some(limit)).map_err(|e| err(e))?,
    };
    Ok(Value::Str(text.unwrap_or_default()))
}

/// 关闭通道 通道：返回 "true"。
fn close(d: &mut DicInputs) -> Result<Value> {
    let channel = handle(d, 1)?;
    channel.close();
    Ok(Value::Bool(true))
}

/// 选择通道 通道列表 [超时毫秒]：返回第一个有数据的通道。
fn select(d: &mut DicInputs) -> Result<Value> {
    let texts = handles(d, 1)?;
    let mut channels = Vec::with_capacity(texts.len());
    for text in &texts {
        channels.push(handle_text(text)?);
    }
    let timeout = timeout(d, 2)?;
    let deadline = match timeout {
        Timeout::Wait(limit) => Some(Instant::now() + limit),
        _ => None,
    };
    loop {
        for (index, channel) in channels.iter().enumerate() {
            if let Some(text) = channel.try_recv().map_err(|e| err(e))? {
                return Ok(selected(&texts[index], &text));
            }
        }
        if channels.iter().all(|channel| channel.is_closed()) {
            return Ok(selected("", ""));
        }
        if cancel::is_cancelled() {
            return Err(err("执行已取消"));
        }
        match timeout {
            Timeout::Attempt => return Ok(Value::Str(String::new())),
            Timeout::Wait(_) => {
                if matches!(deadline, Some(deadline) if Instant::now() >= deadline) {
                    return Ok(Value::Str(String::new()));
                }
            }
            Timeout::Forever => {}
        }
        crate::security::quota::sleep_ms(10).map_err(|e| err(e))?;
    }
}

/// 选择结果的形状：`{通道, 值}`。
fn selected(channel: &str, text: &str) -> Value {
    let mut map = IndexMap::new();
    map.insert("通道".to_string(), Value::Str(channel.to_string()));
    map.insert("值".to_string(), Value::Str(text.to_string()));
    Value::map(map)
}

/// 读通道列表：Value::List、JSON 数组字符串或逗号分隔文本。
fn handles(d: &DicInputs, index: usize) -> Result<Vec<String>> {
    let items = match d.inputs.get(index) {
        Some(Value::List(items)) | Some(Value::Tuple(items)) => items
            .iter()
            .map(|item| match item {
                Value::Str(text) => text.clone(),
                other => crate::runtime::core::value::convert::any_to_string(other),
            })
            .collect(),
        Some(other) => split_list(&match other {
            Value::Str(text) => text.clone(),
            other => crate::runtime::core::value::convert::any_to_string(other),
        })?,
        None => return Err(err("需要通道列表（如 通道#1,通道#2）")),
    };
    if items.is_empty() {
        return Err(err("需要通道列表（如 通道#1,通道#2）"));
    }
    Ok(items)
}

/// 逗号分隔文本或 JSON 数组 → 通道句柄列表。
fn split_list(text: &str) -> Result<Vec<String>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    if text.starts_with('[') {
        let items: Vec<serde_json::Value> = serde_json::from_str(text)
            .map_err(|_| err(format!("通道列表需要 JSON 数组，实际为：{}", text)))?;
        return Ok(items
            .iter()
            .map(|item| match item {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect());
    }
    Ok(text
        .split([',', '，'])
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect())
}

/// 注册通道相关的内置函数。
pub fn register() {
    super::reg("创建通道", 2, false, create_channel);
    super::reg("通道发送", 3, false, send);
    super::reg("通道接收", 2, false, recv);
    super::reg("关闭通道", 1, false, close);
    super::reg("选择通道", 2, false, select);
}
