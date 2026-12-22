//! 统一数值入口：BigDecimal 解析、格式化、f64 互转与整数边界校验。

use bigdecimal::{BigDecimal, RoundingMode, ToPrimitive, Zero};
use num_traits::Signed;

use super::Value;
use crate::runtime::core::value::convert::any_to_string;

/// i64 可精确表示的最大整数：2^53 - 1。
pub const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;
/// 安全整数上界（i64 形式）。
pub const MAX_SAFE_INT_I64: i64 = 9_007_199_254_740_991;

/// 解析数值文本：先 trim，再按十进制小数解析（允许科学计数法）。
pub fn parse(raw: &str) -> Option<BigDecimal> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<BigDecimal>().ok()
}

/// 字面量数值化边界（D8）：规范十进制 `-?\d+(\.\d+)?`，无前导零（`0` / `0.x` 除外）。
pub fn parse_canonical_literal(raw: &str) -> Option<BigDecimal> {
    let s = raw;
    if s.is_empty() {
        return None;
    }
    let body = s.strip_prefix('-').unwrap_or(s);
    let (int_part, frac_part) = match body.split_once('.') {
        Some((i, f)) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (i, Some(f))
        }
        None => (body, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if int_part.len() > 1 && int_part.starts_with('0') {
        return None;
    }
    let _ = frac_part;
    s.parse::<BigDecimal>().ok()
}

/// f64 按最短十进制文本转 BigDecimal；非有限值返回 None。
pub fn from_f64(v: f64) -> Option<BigDecimal> {
    if !v.is_finite() {
        return None;
    }
    if v == 0.0 {
        return Some(BigDecimal::zero());
    }
    format!("{:e}", v).parse::<BigDecimal>().ok()
}

/// f64 → BigDecimal，非有限值回退 0（仅用于确定有限的内部来源）。
pub fn from_f64_lossy(v: f64) -> BigDecimal {
    from_f64(v).unwrap_or_else(BigDecimal::zero)
}

/// BigDecimal → f64；超出范围按 Double 转换得到 ±Infinity。
pub fn to_f64(v: &BigDecimal) -> f64 {
    v.to_f64().unwrap_or_else(|| {
        if v.is_negative() {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }
    })
}

/// 数值格式化：去尾零、普通范围不用科学计数法，超大数用科学计数法。
pub fn fmt(v: &BigDecimal) -> String {
    let n = v.normalized();
    if n.is_zero() {
        return "0".to_string();
    }
    let order = n.order_of_magnitude();
    if (-30..=60).contains(&order) {
        let s = n.to_plain_string();
        if s.contains('.') {
            return s.trim_end_matches('0').trim_end_matches('.').to_string();
        }
        return s;
    }
    n.to_scientific_notation()
}

/// 是否为安全整数：整数且落在 ±(2^53−1)。
pub fn is_safe_int(v: &BigDecimal) -> bool {
    if !v.is_integer() {
        return false;
    }
    let bound = BigDecimal::from(MAX_SAFE_INT_I64);
    v.abs() <= bound
}

/// 是否为整数。
pub fn is_integer(v: &BigDecimal) -> bool {
    v.is_integer()
}

/// 是否等于 0。
pub fn is_zero(v: &BigDecimal) -> bool {
    v.is_zero()
}

/// 是否等于 1。
pub fn is_one(v: &BigDecimal) -> bool {
    v == &BigDecimal::from(1)
}

/// 取精确 i64；非整数或越界返回 None。
pub fn to_i64(v: &BigDecimal) -> Option<i64> {
    if !v.is_integer() {
        return None;
    }
    v.to_i64()
}

/// 取 i64，非整数向零截断；越界返回 None。
pub fn to_i64_lossy(v: &BigDecimal) -> Option<i64> {
    v.to_i64()
}

/// 向下取整。
pub fn floor(v: &BigDecimal) -> BigDecimal {
    v.with_scale_round(0, RoundingMode::Floor)
}

/// 向上取整。
pub fn ceil(v: &BigDecimal) -> BigDecimal {
    v.with_scale_round(0, RoundingMode::Ceiling)
}

/// 向零取整（截断）。
pub fn trunc(v: &BigDecimal) -> BigDecimal {
    v.with_scale_round(0, RoundingMode::Down)
}

/// 取 Number 值；文本不参与。
pub fn as_number(v: &Value) -> Option<BigDecimal> {
    match v {
        Value::Number(n) => Some(n.clone()),
        _ => None,
    }
}

/// 取数值：Number 原样，文本按 number::parse 解析。
pub fn as_number_coerced(v: &Value) -> Option<BigDecimal> {
    match v {
        Value::Number(n) => Some(n.clone()),
        Value::Str(s) => parse(s),
        _ => None,
    }
}

/// JSON 数字 token：整数尽量输出整数 token，其余有限数按 f64，超出范围写 null。
pub fn to_json(v: &BigDecimal) -> serde_json::Value {
    if v.is_zero() {
        return serde_json::Value::Number(0.into());
    }
    if v.is_integer() {
        if let Some(i) = v.to_i64() {
            return serde_json::Value::Number(i.into());
        }
        if let Some(u) = v.to_u64() {
            return serde_json::Value::Number(u.into());
        }
    }
    let f = to_f64(v);
    if !f.is_finite() {
        return serde_json::Value::Null;
    }
    serde_json::Number::from_f64(f)
        .map(serde_json::Value::Number)
        .unwrap_or(serde_json::Value::Null)
}

fn actual_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => any_to_string(other),
    }
}

/// 严格整数校验：要求整数并在 [min, max] 内。
pub fn to_i64_checked(v: &Value, min: i64, max: i64) -> Result<i64, String> {
    let err = || {
        format!(
            "参数错误：需要 {}..{} 范围内的整数，实际 {}",
            min,
            max,
            actual_text(v)
        )
    };
    let Some(x) = as_number_coerced(v) else {
        return Err(err());
    };
    if !x.is_integer() || x < BigDecimal::from(min) || x > BigDecimal::from(max) {
        return Err(err());
    }
    x.to_i64().ok_or_else(err)
}

/// 严格非负整数校验，返回 usize。
pub fn to_usize_checked(v: &Value) -> Result<usize, String> {
    let err = || {
        format!(
            "参数错误：需要 0..{} 范围内的整数，实际 {}",
            MAX_SAFE_INT_I64,
            actual_text(v)
        )
    };
    let Some(x) = as_number_coerced(v) else {
        return Err(err());
    };
    if !x.is_integer()
        || x.is_negative()
        || x > BigDecimal::from(MAX_SAFE_INT_I64)
        || x > BigDecimal::from(usize::MAX as u64)
    {
        return Err(err());
    }
    x.to_usize().ok_or_else(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> BigDecimal {
        BigDecimal::from_str(s).unwrap()
    }

    #[test]
    fn fmt_shortest_and_special() {
        assert_eq!(fmt(&dec("1")), "1");
        assert_eq!(fmt(&dec("-0")), "0");
        assert_eq!(fmt(&(dec("0.1") + dec("0.2"))), "0.3");
        assert_eq!(fmt(&dec("9007199254740991")), "9007199254740991");
        assert_eq!(fmt(&dec("9223372036854775807")), "9223372036854775807");
        assert_eq!(fmt(&dec("1e21")), "1000000000000000000000");
        assert_eq!(
            fmt(&dec("2").powi(4294967295)),
            dec("2").powi(4294967295).to_scientific_notation()
        );
    }

    #[test]
    fn parse_rules() {
        assert_eq!(parse(" 12 "), Some(dec("12")));
        assert_eq!(parse("1e3"), Some(dec("1000")));
        assert_eq!(parse("0x10"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn canonical_literal_rules() {
        assert_eq!(parse_canonical_literal("1.5"), Some(dec("1.5")));
        assert_eq!(parse_canonical_literal("-0"), Some(dec("0")));
        assert_eq!(parse_canonical_literal("0.25"), Some(dec("0.25")));
        assert_eq!(parse_canonical_literal("007"), None);
        assert_eq!(parse_canonical_literal("1e3"), None);
        assert_eq!(parse_canonical_literal("+5"), None);
        assert_eq!(parse_canonical_literal("1."), None);
    }

    #[test]
    fn safe_int_and_checks() {
        assert!(is_safe_int(&dec("9007199254740991")));
        assert!(!is_safe_int(&dec("9007199254740992")));
        assert!(!is_safe_int(&dec("1.5")));
        assert!(to_i64_checked(&Value::number(1.5), 0, 10).is_err());
        assert_eq!(to_i64_checked(&Value::Str(" 7 ".into()), 0, 10), Ok(7));
        assert_eq!(to_usize_checked(&Value::number(3.0)), Ok(3));
        assert!(to_usize_checked(&Value::number(-1.0)).is_err());
    }
}
