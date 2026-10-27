//! 类型检查内置函数：$类型检查$ / $类型断言$。

use super::reg;
use crate::types::{check_value, encode_error, parse_type};
use crate::value::Value;

pub fn register() {
    reg("类型检查", 2, false, |d| {
        let value = d.inputs.get_cloned(1);
        let raw = d.inputs.string(2);
        let ty = match parse_type(&raw) {
            Ok(t) => t,
            Err(e) => return Err(super::err(encode_error(&e))),
        };
        Ok(Value::Str(if check_value(&value, &ty).is_ok() {
            "true".to_string()
        } else {
            "false".to_string()
        }))
    });

    reg("类型断言", 2, false, |d| {
        let value = d.inputs.get_cloned(1);
        let raw = d.inputs.string(2);
        let ty = match parse_type(&raw) {
            Ok(t) => t,
            Err(e) => return Err(super::err(encode_error(&e))),
        };
        match check_value(&value, &ty) {
            Ok(()) => Ok(Value::Str("true".to_string())),
            Err(e) => Err(super::err(encode_error(&format!("类型断言失败：{}", e)))),
        }
    });
}
