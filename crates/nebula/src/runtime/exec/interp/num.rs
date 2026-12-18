use super::*;

/// _继承_ 的静态槽（引擎保留变量，词库构建时已登记，见 BuildValue::new）。
pub(super) fn give_id() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| crate::runtime::core::value::intern("_继承_"))
}

/// 读取调用方帧的 _继承_（a,b 形式）。
pub(super) fn caller_give(p: &Val) -> Option<String> {
    let id = give_id();
    let v = match p.get_slot(id) {
        Some(v) => Some(v),
        None if p.has_parent() => p.get_raw_id(id),
        None => None,
    };
    match v {
        Some(Value::Str(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// 读取函数帧里的位置参数文本（仅用于「实参含空格」的罕见补位路径）。
pub(super) fn param_text(funcv: &Val, i: usize) -> String {
    let id = crate::runtime::dict::runner::param_id(i);
    let v = if id != 0 {
        funcv.get_raw_id(id)
    } else {
        funcv.get_raw(&format!("参数{}", i))
    };
    match v {
        Some(v) => any_to_string(&v),
        None => String::new(),
    }
}

pub(super) fn to_int64(v: &Value) -> Option<i64> {
    match v {
        Value::Int(n) => Some(*n),
        Value::Float(f) => Some(*f as i64),
        Value::Str(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

pub(super) fn to_float64(v: &Value) -> Option<f64> {
    match v {
        Value::Float(f) => Some(*f),
        Value::Int(n) => Some(*n as f64),
        Value::Str(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

pub(super) fn add_int64(a: i64, b: i64) -> Option<i64> {
    a.checked_add(b)
}

pub(super) fn sub_int64(a: i64, b: i64) -> Option<i64> {
    a.checked_sub(b)
}

pub(super) fn mul_int64(a: i64, b: i64) -> Option<i64> {
    a.checked_mul(b)
}

pub(super) fn arith_overflow() -> String {
    "算术溢出：整数运算超出 64 位范围".to_string()
}

pub(super) fn num_add(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        return match add_int64(x, y) {
            Some(s) => Ok(Some(Value::Int(s))),
            None => Err(arith_overflow()),
        };
    }
    Ok(match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x + y)),
        _ => None,
    })
}

pub(super) fn num_sub(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        return match sub_int64(x, y) {
            Some(s) => Ok(Some(Value::Int(s))),
            None => Err(arith_overflow()),
        };
    }
    Ok(match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x - y)),
        _ => None,
    })
}

pub(super) fn num_mul(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        return match mul_int64(x, y) {
            Some(s) => Ok(Some(Value::Int(s))),
            None => Err(arith_overflow()),
        };
    }
    Ok(match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x * y)),
        _ => None,
    })
}

pub(super) fn num_div(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    match (to_float64(a), to_float64(b)) {
        (Some(_), Some(y)) if y == 0.0 => Err("除零".to_string()),
        (Some(x), Some(y)) => Ok(Some(Value::Float(x / y))),
        _ => Ok(None),
    }
}

pub(super) fn fail_arith(ctx: &ExecCtx, err: String) -> bool {
    handle_func_error(ctx, "算术", &err, false);
    true
}

pub(super) fn concat_left_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Int(_) | Value::Float(_) => any_to_string(v),
        _ => String::new(),
    }
}
