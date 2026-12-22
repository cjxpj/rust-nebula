
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::convert::any_to_string;
use crate::runtime::core::value::{Val, Value};
use crate::runtime::state::shared_state;
use crate::runtime::state::shared_state::{AtomicHandle, DictHandle, LimiterHandle, ListHandle, LockHandle};

use super::err;

/// 读第 index 个参数的浮点数。
fn float_arg(d: &DicInputs, index: usize) -> Result<f64> {
    let value = d.inputs.get_cloned(index);
    match value {
        Value::Number(n) => Ok(crate::runtime::core::value::number::to_f64(&n)),
        Value::Str(ref text) => crate::runtime::core::value::number::parse(text)
            .map(|n| crate::runtime::core::value::number::to_f64(&n))
            .ok_or_else(|| err(format!("需要数字，实际为：{}", shown(text)))),
        Value::Null => Err(err("需要数字，实际为：空")),
        other => Err(err(format!(
            "需要数字，实际为：{}",
            shown(&text_of(&other))
        ))),
    }
}

/// 错误信息里展示的文本。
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
    if matches!(value, Value::Str(s) if s.trim().is_empty()) {
        return Ok(default);
    }
    crate::runtime::core::value::number::to_i64_checked(value, i64::MIN, i64::MAX)
        .map_err(|e| err(e))
}

/// 读必填整数参数。
fn required_int(d: &DicInputs, index: usize) -> Result<i64> {
    let value = d.inputs.get_cloned(index);
    if matches!(&value, Value::Str(s) if s.trim().is_empty()) || value.is_null() {
        return Err(err("需要整数，实际为：空"));
    }
    crate::runtime::core::value::number::to_i64_checked(&value, i64::MIN, i64::MAX)
        .map_err(|e| err(e))
}

/// 读可选超时毫秒：缺省一直等，0 只尝试一次，负数报错。
fn timeout_arg(d: &DicInputs, index: usize) -> Result<Option<Duration>> {
    if d.inputs.len() < index {
        return Ok(None);
    }
    let value = d.inputs.get_cloned(index);
    if matches!(&value, Value::Str(s) if s.trim().is_empty()) {
        return Ok(None);
    }
    let ms = crate::runtime::core::value::number::to_i64_checked(&value, 0, i64::MAX)
        .map_err(|_| err(format!("超时毫秒需要非负整数，实际为：{}", d.inputs.string(index))))?;
    Ok(Some(Duration::from_millis(ms as u64)))
}

/// 把句柄与对象方法包装成脚本对象；原生句柄随对象值存活。
fn handle_object(
    kind: &str,
    handle: Arc<dyn std::any::Any + Send + Sync>,
    methods: HashMap<String, NasFunc>,
) -> Value {
    let local = Val::arc();
    local.set_class_name(Some(kind.to_string()));
    local.set_native(handle);
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(methods),
    }))
}

/// 注册一个对象方法。
fn method(
    methods: &mut HashMap<String, NasFunc>,
    name: &str,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    methods.insert(name.to_string(), Arc::new(f) as NasFunc);
}

/// 创建锁：返回带「加锁 / 尝试加锁 / 解锁」方法的锁对象。
fn create_lock(_d: &mut DicInputs) -> Result<Value> {
    let handle = shared_state::create_lock();
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    {
        let h: Arc<LockHandle> = handle.clone();
        method(&mut methods, "加锁", move |d| {
            let timeout = timeout_arg(d, 1)?;
            let got = h.acquire(timeout).map_err(err)?;
            Ok(Value::Bool(got))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "尝试加锁", move |_d| {
            Ok(Value::Bool(h.try_acquire()))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "解锁", move |_d| {
            h.release().map_err(err)?;
            Ok(Value::Bool(true))
        });
    }
    Ok(handle_object("锁", handle, methods))
}

/// 创建原子 [初值]：返回带「读 / 写 / 加 / 交换 / 比较并交换」方法的原子对象，初值缺省 0。
fn create_atomic(d: &mut DicInputs) -> Result<Value> {
    let initial = int_arg(d, 1, 0)?;
    let handle = shared_state::create_atomic(initial);
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    {
        let h: Arc<AtomicHandle> = handle.clone();
        method(&mut methods, "读", move |_d| Ok(Value::number(h.load() as f64)));
    }
    {
        let h = handle.clone();
        method(&mut methods, "写", move |d| {
            let value = required_int(d, 1)?;
            h.store(value);
            Ok(Value::Bool(true))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "加", move |d| {
            let delta = int_arg(d, 1, 1)?;
            Ok(Value::number((h.add(delta).map_err(err)?) as f64))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "交换", move |d| {
            let value = required_int(d, 1)?;
            Ok(Value::number((h.swap(value)) as f64))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "比较并交换", move |d| {
            let expected = required_int(d, 1)?;
            let new = required_int(d, 2)?;
            Ok(Value::Bool(h.compare_exchange(expected, new)))
        });
    }
    Ok(handle_object("原子", handle, methods))
}

/// 创建字典：返回带读写等方法的并发字典对象。
fn create_dict(_d: &mut DicInputs) -> Result<Value> {
    let handle = shared_state::create_dict();
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    {
        let h: Arc<DictHandle> = handle.clone();
        method(&mut methods, "读", move |d| {
            let key = d.inputs.string(1);
            if key.is_empty() {
                return Err(err("字典.读：键不能为空"));
            }
            match h.get(&key) {
                Some(value) => Ok(value),
                None if d.inputs.len() >= 2 => Ok(d.inputs.get_cloned(2)),
                None => Ok(Value::Str(String::new())),
            }
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "写", move |d| {
            let key = d.inputs.string(1);
            if key.is_empty() {
                return Err(err("字典.写：键不能为空"));
            }
            h.set(key, d.inputs.get_cloned(2));
            Ok(Value::Bool(true))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "删", move |d| {
            let key = d.inputs.string(1);
            if key.is_empty() {
                return Err(err("字典.删：键不能为空"));
            }
            Ok(Value::Bool(h.remove(&key)))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "存在", move |d| {
            let key = d.inputs.string(1);
            if key.is_empty() {
                return Err(err("字典.存在：键不能为空"));
            }
            Ok(Value::Bool(h.contains(&key)))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "键", move |_d| {
            Ok(Value::Str(
                serde_json::to_string(&h.keys()).unwrap_or_else(|_| "[]".to_string()),
            ))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "长度", move |_d| Ok(Value::number(h.len() as f64)));
    }
    {
        let h = handle.clone();
        method(&mut methods, "清空", move |_d| {
            h.clear();
            Ok(Value::Bool(true))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "全部", move |_d| {
            let mut object = serde_json::Map::new();
            for (key, value) in h.snapshot() {
                object.insert(
                    key,
                    crate::runtime::core::value::convert::value_to_json(&value),
                );
            }
            Ok(Value::Str(serde_json::Value::Object(object).to_string()))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "原子加", move |d| {
            let key = d.inputs.string(1);
            if key.is_empty() {
                return Err(err("字典.原子加：键不能为空"));
            }
            let delta = int_arg(d, 2, 1)?;
            Ok(Value::number((h.add(&key, delta).map_err(err)?) as f64))
        });
    }
    Ok(handle_object("字典", handle, methods))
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

/// 创建列表 [容量]：返回带「追加 / 取 / 长度 / 完成」方法的可变列表对象。
fn create_list(d: &mut DicInputs) -> Result<Value> {
    let capacity = int_arg(d, 1, 0)?;
    if capacity < 0 || capacity as u128 > shared_state::MAX_LIST_CAPACITY as u128 {
        return Err(err(format!(
            "容量需要 0 到 {} 之间的整数",
            shared_state::MAX_LIST_CAPACITY
        )));
    }
    let handle = shared_state::create_list(capacity as usize).map_err(err)?;
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    {
        let h: Arc<ListHandle> = handle.clone();
        method(&mut methods, "追加", move |d| {
            if d.inputs.len() < 1 {
                return Err(err("列表.追加：缺少要追加的值"));
            }
            let values = (1..=d.inputs.len())
                .map(|i| append_value(d.inputs.get_cloned(i)))
                .collect();
            Ok(Value::number((h.extend(values) as i64) as f64))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "取", move |d| {
            let index = required_int(d, 1)?;
            h.get(index).map_err(err)
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "长度", move |_d| Ok(Value::number(h.len() as f64)));
    }
    {
        let h = handle.clone();
        method(&mut methods, "完成", move |_d| {
            Ok(Value::Str(any_to_string(&Value::list(h.snapshot()))))
        });
    }
    Ok(handle_object("列表", handle, methods))
}

/// 创建限流器 速率 [容量]：返回带「限流 / 状态」方法的令牌桶对象，容量缺省取速率（至少 1）。
fn create_limiter(d: &mut DicInputs) -> Result<Value> {
    let rate = float_arg(d, 1)?;
    let capacity = if d.inputs.len() >= 2 {
        float_arg(d, 2)?
    } else {
        rate.max(1.0)
    };
    let handle = shared_state::create_limiter(rate, capacity).map_err(err)?;
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    {
        let h: Arc<LimiterHandle> = handle.clone();
        method(&mut methods, "限流", move |d| {
            let tokens = if d.inputs.len() >= 1 {
                float_arg(d, 1)?
            } else {
                1.0
            };
            if !tokens.is_finite() || tokens <= 0.0 {
                return Err(err("限流：令牌数必须大于 0"));
            }
            Ok(Value::Bool(h.take(tokens)))
        });
    }
    {
        let h = handle.clone();
        method(&mut methods, "状态", move |_d| {
            let (left, capacity, rate) = h.snapshot();
            let body = serde_json::json!({
                "剩余": left,
                "容量": capacity,
                "速率": rate,
            });
            Ok(Value::Str(body.to_string()))
        });
    }
    Ok(handle_object("限流器", handle, methods))
}

/// 注册共享状态相关的内置函数。
pub fn register() {
    super::reg("创建锁", 0, false, create_lock);
    super::reg("创建原子", 1, false, create_atomic);
    super::reg("创建字典", 0, false, create_dict);
    super::reg("创建列表", 1, false, create_list);
    super::reg("创建限流器", 2, false, create_limiter);
}
