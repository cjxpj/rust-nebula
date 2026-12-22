use super::*;

use crate::runtime::core::value::number::as_number_coerced;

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

/// 数值加法：任一侧不能转数值返回 None（由调用方回退到文本追加）。
pub(super) fn num_add(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    Ok(match (as_number_coerced(a), as_number_coerced(b)) {
        (Some(x), Some(y)) => Some(Value::number(x + y)),
        _ => None,
    })
}

/// 数值减法。
pub(super) fn num_sub(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    Ok(match (as_number_coerced(a), as_number_coerced(b)) {
        (Some(x), Some(y)) => Some(Value::number(x - y)),
        _ => None,
    })
}

/// 数值乘法。
pub(super) fn num_mul(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    Ok(match (as_number_coerced(a), as_number_coerced(b)) {
        (Some(x), Some(y)) => Some(Value::number(x * y)),
        _ => None,
    })
}

/// 数值除法：除零报错。
pub(super) fn num_div(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    match (as_number_coerced(a), as_number_coerced(b)) {
        (Some(x), Some(y)) => crate::runtime::num::number_ops::div(&x, &y).map(|v| Some(Value::number(v))),
        _ => Ok(None),
    }
}

/// 算术错误上报。
pub(super) fn fail_arith(ctx: &ExecCtx, err: String) -> bool {
    handle_func_error(ctx, "算术", &err, false);
    true
}

/// 追加运算左侧的文本形态：数值按统一格式化，其它非文本按空串。
pub(super) fn concat_left_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Number(_) => any_to_string(v),
        _ => String::new(),
    }
}
