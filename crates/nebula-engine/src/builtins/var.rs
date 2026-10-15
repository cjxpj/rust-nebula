//! 变量类内置函数。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::reg;
use crate::util::any_is_string;
use crate::value::{set_thread_var_raw, get_thread_var_raw, Value};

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
    // 线程变量 <键> [值]
    reg("线程变量", 2, false, |d| {
        if d.inputs.len_ok(&["2"]) {
            set_thread_var_raw(&d.inputs.string(1), d.inputs.get_cloned(2));
            return Ok(Value::Str(String::new()));
        }
        Ok(get_thread_var_raw(&d.inputs.string(1)).unwrap_or(Value::Str(String::new())))
    });

    // 设置系统变量 <名> <值>：键规范化为 _名_。
    reg("设置系统变量", 2, false, |d| {
        let name = d.inputs.string(1);
        let name = name.trim().trim_matches('_').to_string();
        if name.is_empty() {
            return Err(super::err("系统变量名不能为空"));
        }
        set_thread_var_raw(&format!("_{}_", name), d.inputs.get_cloned(2));
        Ok(Value::Str(String::new()))
    });

    // 变量 <键> [值]
    reg("变量", 2, false, |d| {
        if d.inputs.len_ok(&["2"]) {
            d.v.p.set(&d.inputs.string(1), d.inputs.get_cloned(2));
            return Ok(Value::Str(String::new()));
        }
        Ok(d.v.get(&d.inputs.string(1)).unwrap_or(Value::Str(String::new())))
    });

    // 存在变量 <键> [值]
    reg("存在变量", 1, false, |d| {
        if d.inputs.len_ok(&["2"]) {
            d.v.p.set(&d.inputs.string(1), d.inputs.get_cloned(2));
            return Ok(Value::Str("false".to_string()));
        }
        if d.v.p.get(&d.inputs.string(1)).is_some() || d.v.g.get(&d.inputs.string(1)).is_some() {
            Ok(Value::Str("true".to_string()))
        } else {
            Ok(Value::Str("false".to_string()))
        }
    });

    // 全局变量 <键> [值]
    reg("全局变量", 2, false, |d| {
        if d.inputs.len_ok(&["2"]) {
            d.v.g.set(&d.inputs.string(1), d.inputs.get_cloned(2));
            return Ok(Value::Str(String::new()));
        }
        Ok(d.v.g.get(&d.inputs.string(1)).unwrap_or(Value::Str(String::new())))
    });

    // 锁变量 <键1,键2,...>
    reg("锁变量", 1, false, |d| {
        for s in d.inputs.string(1).split(',') {
            d.v.p.set_lock(s, true);
        }
        Ok(Value::Str(String::new()))
    });

    // 变量文本 <键>
    reg("变量文本", 1, false, |d| {
        Ok(Value::Str(any_is_string(
            &d.v.p.get(&d.inputs.string(1)).unwrap_or(Value::Null),
        )))
    });

    // 临时写 <键> [值] [过期秒]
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

    // 临时读 <键> [默认值]
    reg("临时读", 2, false, |d| {
        match temp_get(&d.inputs.string(1)) {
            Some(v) => Ok(v),
            None => Ok(d.inputs.get_cloned(2)),
        }
    });
}
