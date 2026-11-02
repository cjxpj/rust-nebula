use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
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
        Ok(Value::Ptr(std::sync::Arc::new(
            crate::value::PtrRef::Func {
                cache: crate::value::PtrRef::shared_cache(&file),
                file,
                trigger,
            },
        )))
    });

    // 引用：把词库内已有函数（或函数参数）转成可传递的函数值。
    reg("引用", 2, false, |d| {
        let value = d.inputs.get_cloned(1);
        if matches!(value, Value::Func(_)) {
            return Ok(value);
        }
        let name = match &value {
            Value::Str(s) => s.trim().to_string(),
            other => crate::util::any_to_string(other).trim().to_string(),
        };
        if name.is_empty() {
            return Err(super::err("引用需要函数名"));
        }
        // L7：`引用 别名.方法` 先把前缀当模块别名 / 对象实例解析，
        // 再从它的方法表取词条；裸函数名仍走词库索引（引入的模块函数不在顶层索引里）。
        if let Some((var, method)) = name.split_once('.') {
            let (var, method) = (var.trim(), method.trim());
            if !var.is_empty() && !method.is_empty() {
                if let Some(Value::Class(class_data)) = d.v.get(var) {
                    let index = class_data.get_func_index();
                    if let Some(entry) = index.get(method).and_then(|list| list.first()) {
                        return Ok(Value::Func(Arc::new(crate::model::FuncBox {
                            default: String::new(),
                            content: entry.text.clone(),
                            line_nums: entry.line_nums.clone(),
                            params: entry.param_rule.clone(),
                            ret_type: entry.ret_type.clone(),
                            type_params: entry.type_params.clone(),
                            owner: entry.owner.clone(),
                            source_path: entry.source_path.clone(),
                            captured: None,
                            self_name: String::new(),
                            compiled: Arc::new(Mutex::new(crate::model::CompiledBody::None)),
                        })));
                    }
                }
            }
        }
        let index = d.dic.get_func_index();
        let entry = index
            .get(&name)
            .and_then(|list| list.first())
            .cloned()
            .ok_or_else(|| super::err(format!("引用：找不到函数 {}", name)))?;
        Ok(Value::Func(Arc::new(crate::model::FuncBox {
            default: String::new(),
            content: entry.text.clone(),
            line_nums: entry.line_nums.clone(),
            params: entry.param_rule.clone(),
            ret_type: entry.ret_type.clone(),
            type_params: entry.type_params.clone(),
            owner: entry.owner.clone(),
            source_path: entry.source_path.clone(),
            captured: None,
            self_name: String::new(),
            compiled: Arc::new(Mutex::new(crate::model::CompiledBody::None)),
        })))
    });

    // 系统变量：两参写入、一参读取；进程级共享，`%名%` 可直接回退读取。
    reg("系统变量", 2, false, |d| {
        let name = d.inputs.string(1);
        let name = name.trim().trim_matches('_').to_string();
        if name.is_empty() {
            return Err(super::err("系统变量名不能为空"));
        }
        if d.inputs.len_ok(&["2"]) {
            // 读取侧 thread_var_name("%_名_%") 会剥掉一层下划线得到 "名"，
            // 因此写入键必须与读取键一致，不能再包一层下划线。
            set_system_var(&name, d.inputs.get_cloned(2));
            // 数据根变了，lib/ 自动引入也要跟着换根。
            if name == crate::layout::DATA_DIR_VAR {
                let lib_dir = crate::layout::app_dir_path().join(crate::layout::LIB_DIR_NAME);
                let _ = crate::imports::refresh_auto_import_dir(crate::layout::LIB_DIR_NAME, &lib_dir);
            }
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
