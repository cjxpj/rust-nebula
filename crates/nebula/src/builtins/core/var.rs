use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::runtime::core::value::convert::any_is_string;
use crate::runtime::core::value::{get_global_var, set_global_var, Value};

fn temp_store() -> &'static Mutex<HashMap<String, (Value, Option<Instant>)>> {
    #[allow(clippy::type_complexity)]
    static S: OnceLock<Mutex<HashMap<String, (Value, Option<Instant>)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 临时变量上限：动态 key 不能无限占内存，超限时清掉已过期项，仍超限则整体清空。
const TEMP_STORE_LIMIT: usize = 4096;

fn temp_insert(key: String, value: Value, exp: Option<Instant>) {
    let mut store = temp_store().lock().unwrap();
    if store.len() >= TEMP_STORE_LIMIT {
        let now = Instant::now();
        store.retain(|_, (_, e)| match e {
            None => true,
            Some(t) => *t > now,
        });
        if store.len() >= TEMP_STORE_LIMIT {
            store.clear();
        }
    }
    store.insert(key, (value, exp));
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

/// 内置函数「全局变量」实现。
pub(crate) fn global_var(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let name = d.inputs.string(1);
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(super::err("全局变量名不能为空"));
    }
    if d.inputs.len_ok(&["2"]) {
        set_global_var(&name, d.inputs.get_cloned(2));
        return Ok(Value::Str(String::new()));
    }
    Ok(get_global_var(&name).unwrap_or(Value::Str(String::new())))
}

/// 内置函数「存在变量」实现。
pub(crate) fn variable_exists(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len_ok(&["2"]) {
        d.v.scope.set(&d.inputs.string(1), d.inputs.get_cloned(2));
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(d.v.get(&d.inputs.string(1)).is_some()))
}

/// 内置函数「变量文本」实现。
pub(crate) fn variable_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(any_is_string(
        &d.v.get(&d.inputs.string(1)).unwrap_or(Value::Null),
    )))
}

/// 内置函数「临时写」实现。
pub(crate) fn temp_write(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = d.inputs.string(1);
    if d.inputs.len_ok(&["2"]) {
        temp_insert(key, d.inputs.get_cloned(2), None);
        return Ok(Value::Str("OK".to_string()));
    }
    let t = d
        .inputs
        .int_checked(3, 0, i64::MAX)
        .map_err(crate::builtins::err)?;
    if t == 0 {
        temp_store().lock().unwrap().remove(&key);
        return Ok(Value::Str("OK".to_string()));
    }
    let exp = Instant::now() + Duration::from_secs(t.max(0) as u64);
    temp_insert(key, d.inputs.get_cloned(2), Some(exp));
    Ok(Value::Str("OK".to_string()))
}

/// 内置函数「临时读」实现。
pub(crate) fn temp_read(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match temp_get(&d.inputs.string(1)) {
        Some(v) => Ok(v),
        None => Ok(d.inputs.get_cloned(2)),
    }
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[test]
    fn variable_function_runs_body_on_read() {
        assert_eq!(run("\n[变量]a\n$复读 a$\n\n[f]main\n%a%\n"), "aa");
    }

    #[test]
    fn real_variable_shadows_variable_function() {
        let src = "\n[变量]a\n$复读 a$\n\n[f]main\na:真实\n%a%\n";
        assert_eq!(run(src), "真实");
    }

    #[test]
    fn variable_function_body_reads_module_state() {
        let src = "前缀:hi\n\n[变量]问候\n$复读 %前缀% 2$\n\n[f]main\n%问候%\n";
        assert_eq!(run(src), "hihi");
    }

    #[test]
    fn variable_function_self_reference_does_not_recurse() {
        let src = "\n[变量]自\n%自%\n\n[f]main\n%自%\n";
        assert_eq!(run(src), "%自%");
    }

    #[test]
    fn public_variable_function_reads_by_bare_name() {
        assert_eq!(run("\n[公开变量]a\n$复读 a$\n\n[f]main\n%a%\n"), "aa");
    }

    #[test]
    fn class_variable_function_runs_on_member_read() {
        let src = "\n[函数:玩家]new\n玩家.基础:10\n\n[变量:玩家]生命\n[%字段.基础%+1]\n\n[f]main\np:new $玩家$\n%p.生命%\n";
        assert_eq!(run(src), "11");
    }
}
