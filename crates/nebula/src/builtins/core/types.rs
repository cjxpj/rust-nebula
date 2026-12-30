//! 类型检查内置函数：$类型检查$ / $类型断言$。

use crate::lang::types::{check_value, encode_error, parse_type};
use crate::runtime::core::value::Value;

/// 内置函数「类型检查」实现。
pub(crate) fn 类型检查(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let value = d.inputs.get_cloned(1);
    let raw = d.inputs.string(2);
    let ty = match parse_type(&raw) {
        Ok(t) => t,
        Err(e) => return Err(super::err(encode_error(&e))),
    };
    Ok(Value::Bool(check_value(&value, &ty).is_ok()))
}

/// 内置函数「类型断言」实现。
pub(crate) fn 类型断言(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let value = d.inputs.get_cloned(1);
    let raw = d.inputs.string(2);
    let ty = match parse_type(&raw) {
        Ok(t) => t,
        Err(e) => return Err(super::err(encode_error(&e))),
    };
    match check_value(&value, &ty) {
        Ok(()) => Ok(Value::Bool(true)),
        Err(e) => Err(super::err(encode_error(&format!("类型断言失败：{}", e)))),
    }
}
