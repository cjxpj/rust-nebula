//! 变量类内置函数。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::reg;
use crate::util::any_is_string;
use crate::value::{set_thread_var_raw, Value};

fn temp_store() -> &'static Mutex<HashMap<String, (Value, Option<Instant>)>> {
    static S: OnceLock<Mutex<HashMap<String, (Value, Option<Instant>)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 进程级键值表：跨词库实例共享（`$全局变量` 只在一个 `NebulaDic` 实例内有效，
/// 而 WS 会话 / 路由请求每次都新建实例，运行期状态需要进程级存储）。
fn process_store() -> &'static Mutex<HashMap<String, Value>> {
    static S: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 写进程级变量（供原生插件写入跨实例状态，如交互回执码）。
pub fn process_set(key: &str, v: Value) {
    process_store().lock().unwrap().insert(key.to_string(), v);
}

/// 读进程级变量（不存在 → `None`）。
pub fn process_get(key: &str) -> Option<Value> {
    process_store().lock().unwrap().get(key).cloned()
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
    // 指针 <词库文件> [函数名/触发词]：创建指向词库函数 / 触发词的指针（可存变量、传参、跨库监听）。
    reg("指针", 2, false, |d| {
        let mut file = d.inputs.string(1);
        if file.trim().is_empty() {
            return Err(super::err("指针需要词库文件路径"));
        }
        if !std::path::Path::new(&file).is_absolute() {
            file = crate::layout::app_dir_path()
                .join(&file)
                .to_string_lossy()
                .into_owned();
        }
        let trigger = {
            let t = d.inputs.string(2);
            if t.trim().is_empty() {
                crate::model::MAIN_TRIGGER.to_string()
            } else {
                t
            }
        };
        Ok(Value::Ptr(std::sync::Arc::new(crate::value::PtrRef::Func {
            file,
            trigger,
            cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
        })))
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

    // 进程变量 <键> [值]：进程级共享（跨词库实例 / 跨 WS 会话），存运行期状态。
    reg("进程变量", 2, false, |d| {
        if d.inputs.len_ok(&["2"]) {
            process_set(&d.inputs.string(1), d.inputs.get_cloned(2));
            return Ok(Value::Str(String::new()));
        }
        Ok(process_get(&d.inputs.string(1)).unwrap_or(Value::Str(String::new())))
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
