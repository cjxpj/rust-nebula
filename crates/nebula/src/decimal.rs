//! 十进制定点数：`$十进制 ...$` 构造的值与十进制算术。
//!
//! 用 `rust_decimal` 保留十进制精度（`0.1 + 0.2` 不会得到二进制浮点误差），
//! 类型标注写 `十进制`；文本输出会去掉多余的小数零。

use std::str::FromStr;

pub use rust_decimal::Decimal;

use crate::value::Value;

/// 把值转成十进制：十进制原样、整数精确转换、浮点 / 文本按十进制解析。
pub fn from_value(v: &Value) -> Option<Decimal> {
    match v {
        Value::Decimal(d) => Some(*d),
        Value::Int(n) => Some(Decimal::from(*n)),
        Value::Float(f) => Decimal::from_f64_retain(*f),
        Value::Str(s) => parse(s),
        _ => None,
    }
}

/// 解析十进制文本；空串、非法字符或超出精度范围返回 None。
pub fn parse(raw: &str) -> Option<Decimal> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    Decimal::from_str(t).ok()
}

/// 十进制显示文本：去掉末尾多余的零（`1.2300` → `1.23`）。
pub fn to_text(d: &Decimal) -> String {
    d.normalize().to_string()
}

/// 十进制 → JSON 数字；精度无法用 JSON 数字表示时回退成文本。
pub fn to_json(d: &Decimal) -> serde_json::Value {
    let s = to_text(d);
    match s.parse::<serde_json::Number>() {
        Ok(n) => serde_json::Value::Number(n),
        Err(_) => serde_json::Value::String(s),
    }
}
