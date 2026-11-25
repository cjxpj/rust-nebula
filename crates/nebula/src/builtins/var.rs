use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::reg;
use crate::util::any_is_string;
use crate::value::{get_system_var, set_system_var, Value};

fn temp_store() -> &'static Mutex<HashMap<String, (Value, Option<Instant>)>> {
    static S: OnceLock<Mutex<HashMap<String, (Value, Option<Instant>)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn temp_get(key: &str) -> Option<Value> {
    let mut store = temp_store().lock().unwrap();
    let entry = store.get(key)?;
    if let Some(exp) = entry.1 {
        if Instant::now() >= exp {
            store.remove(key);
            return None;
        }
    }
    Some(entry.0.clone())
}

pub fn register() {
    // 系统变量：两参写入、一参读取；进程级共享，`%名%` 可直接回退读取。
    reg("系统变量", 2, false, |d| {
        let name = d.inputs.string(1);
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(super::err("系统变量名不能为空"));
        }
        if d.inputs.len_ok(&["2"]) {
            set_system_var(&name, d.inputs.get_cloned(2));
            // 能力策略 / 全局沙箱等策略项写入后立即重建。
            crate::settings::apply_runtime_side_effects(&name);
            return Ok(Value::Str(String::new()));
        }
        Ok(get_system_var(&name).unwrap_or(Value::Str(String::new())))
    });

    reg("存在变量", 1, false, |d| {
        if d.inputs.len_ok(&["2"]) {
            d.v.scope.set(&d.inputs.string(1), d.inputs.get_cloned(2));
            return Ok(Value::Str("false".to_string()));
        }
        if d.v.get(&d.inputs.string(1)).is_some() {
            Ok(Value::Str("true".to_string()))
        } else {
            Ok(Value::Str("false".to_string()))
        }
    });

    reg("变量文本", 1, false, |d| {
        Ok(Value::Str(any_is_string(
            &d.v.get(&d.inputs.string(1)).unwrap_or(Value::Null),
        )))
    });

    reg("临时写", 3, false, |d| {
        let key = d.inputs.string(1);
        if d.inputs.len_ok(&["2"]) {
            temp_store()
                .lock()
                .unwrap()
                .insert(key, (d.inputs.get_cloned(2), None));
            return Ok(Value::Str("OK".to_string()));
        }
        let t = d.inputs.int(3);
        if t == 0 {
            temp_store().lock().unwrap().remove(&key);
            return Ok(Value::Str("OK".to_string()));
        }
        let exp = Instant::now() + Duration::from_secs(t.max(0) as u64);
        temp_store()
            .lock()
            .unwrap()
            .insert(key, (d.inputs.get_cloned(2), Some(exp)));
        Ok(Value::Str("OK".to_string()))
    });

    reg("临时读", 2, false, |d| {
        match temp_get(&d.inputs.string(1)) {
            Some(v) => Ok(v),
            None => Ok(d.inputs.get_cloned(2)),
        }
    });
}
