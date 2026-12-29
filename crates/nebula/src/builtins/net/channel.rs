
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::base::cancel;
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::{Val, Value};
use crate::runtime::state::channel::{self, Channel};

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

/// 读超时毫秒：缺省一直等，0 只尝试一次，负数报错。
fn timeout(d: &DicInputs, index: usize) -> Result<Timeout> {
    if d.inputs.len() < index {
        return Ok(Timeout::Forever);
    }
    let text = d.inputs.string(index);
    timeout_from_text(&text)
}

/// 解析超时毫秒文本。
fn timeout_from_text(raw: &str) -> Result<Timeout> {
    let text = raw.trim();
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
        Value::Number(n) => crate::runtime::core::value::number::to_i64_lossy(n)
            .ok_or_else(|| err("容量需要 0 到 1000000 之间的整数"))?,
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

/// 从脚本值里取通道句柄：只认通道对象。
fn channel_of(value: &Value) -> Option<Arc<Channel>> {
    let Value::Class(class) = value else {
        return None;
    };
    class.local_value.native_arc()?.downcast::<Channel>().ok()
}

/// 注册一个对象方法。
fn method(
    methods: &mut HashMap<String, NasFunc>,
    name: &str,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    methods.insert(name.to_string(), Arc::new(f) as NasFunc);
}

/// 构造通道对象：发送 / 接收 / 关闭都走对象方法。
fn channel_object(channel: Arc<Channel>) -> Value {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    {
        let ch = channel.clone();
        method(&mut methods, "发送", move |d| {
            let text = d.inputs.string(1);
            match timeout(d, 2)? {
                Timeout::Attempt => {
                    if ch.try_send(text).map_err(err)? {
                        Ok(Value::Bool(true))
                    } else {
                        Err(err("通道已满"))
                    }
                }
                Timeout::Forever => {
                    ch.send(text, None).map_err(err)?;
                    Ok(Value::Bool(true))
                }
                Timeout::Wait(limit) => {
                    ch.send(text, Some(limit)).map_err(err)?;
                    Ok(Value::Bool(true))
                }
            }
        });
    }
    {
        let ch = channel.clone();
        method(&mut methods, "接收", move |d| {
            let text = match timeout(d, 1)? {
                Timeout::Attempt => ch.try_recv().map_err(err)?,
                Timeout::Forever => ch.recv(None).map_err(err)?,
                Timeout::Wait(limit) => ch.recv(Some(limit)).map_err(err)?,
            };
            Ok(Value::Str(text.unwrap_or_default()))
        });
    }
    {
        let ch = channel.clone();
        method(&mut methods, "关闭", move |_d| {
            ch.close();
            Ok(Value::Bool(true))
        });
    }
    let local = Val::arc();
    local.set_class_name(Some("通道".to_string()));
    local.set_native(channel);
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(methods),
    }))
}

/// 创建通道 [容量]：返回通道对象。
fn create_channel(d: &mut DicInputs) -> Result<Value> {
    let capacity = capacity(d)?;
    Ok(channel_object(channel::create(capacity)))
}

/// 从参数里收集通道对象：支持多个通道参数、列表 / 参数组，以及末尾可选超时毫秒。
#[allow(clippy::type_complexity)]
fn select_args(d: &DicInputs) -> Result<(Vec<(Value, Arc<Channel>)>, Timeout)> {
    let count = d.inputs.len();
    if count == 0 {
        return Err(err("需要通道（如 %通道%）"));
    }
    let mut channels: Vec<(Value, Arc<Channel>)> = Vec::new();
    let mut timeout = Timeout::Forever;
    let push_channel = |value: Value, channels: &mut Vec<(Value, Arc<Channel>)>| -> Result<()> {
        let handle = channel_of(&value).ok_or_else(|| {
            err(format!(
                "需要通道对象，实际为：{}",
                shown_value(&value)
            ))
        })?;
        channels.push((value, handle));
        Ok(())
    };
    for index in 1..=count {
        let value = d.inputs.get_cloned(index);
        match &value {
            Value::List(items) => {
                if index != count && !channels.is_empty() {
                    return Err(err("通道列表后面不能再写其它参数"));
                }
                for item in items.iter() {
                    push_channel(item, &mut channels)?;
                }
            }
            Value::Tuple(items) => {
                if index != count && !channels.is_empty() {
                    return Err(err("通道列表后面不能再写其它参数"));
                }
                for item in items.iter() {
                    push_channel(item.clone(), &mut channels)?;
                }
            }
            Value::Class(_) => push_channel(value, &mut channels)?,
            _ => {
                if index != count {
                    return Err(err(format!(
                        "需要通道对象，实际为：{}",
                        shown_value(&value)
                    )));
                }
                let text = match &value {
                    Value::Str(text) => text.clone(),
                    other => crate::runtime::core::value::convert::any_to_string(other),
                };
                timeout = timeout_from_text(&text)?;
            }
        }
    }
    if channels.is_empty() {
        return Err(err("需要至少一个通道对象"));
    }
    Ok((channels, timeout))
}

/// 错误信息里展示的值文本。
fn shown_value(value: &Value) -> String {
    match value {
        Value::Str(text) if text.trim().is_empty() => "空".to_string(),
        Value::Str(text) => text.clone(),
        other => crate::runtime::core::value::convert::any_to_string(other),
    }
}

/// 选择通道 通道...（或通道列表） [超时毫秒]：返回第一个有数据的通道与值。
fn select(d: &mut DicInputs) -> Result<Value> {
    let (channels, timeout) = select_args(d)?;
    let deadline = match timeout {
        Timeout::Wait(limit) => Some(Instant::now() + limit),
        _ => None,
    };
    loop {
        for (value, channel) in &channels {
            if let Some(text) = channel.try_recv().map_err(err)? {
                return Ok(selected(value.clone(), &text));
            }
        }
        if channels.iter().all(|(_, channel)| channel.is_closed()) {
            return Ok(selected(Value::Str(String::new()), ""));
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
        crate::security::quota::sleep_ms(10).map_err(err)?;
    }
}

/// 选择结果的形状：`{通道, 值}`，通道字段保留通道对象本身。
fn selected(channel: Value, text: &str) -> Value {
    let mut map = IndexMap::new();
    map.insert("通道".to_string(), channel);
    map.insert("值".to_string(), Value::Str(text.to_string()));
    Value::map(map)
}

/// 注册通道相关的内置函数。
pub fn register() {
    super::reg("创建通道", 2, false, create_channel);
    super::reg("选择通道", 1, true, select);
}
