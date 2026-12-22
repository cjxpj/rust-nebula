//! 统一数值入口：解析、格式化与安全整数边界校验。

use super::Value;
use crate::runtime::core::value::convert::any_to_string;

/// f64 可精确表示的最大整数：2^53 - 1。
pub const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;

/// 解析数值文本：先 trim，再按 f64 解析（允许科学计数法）。
pub fn parse(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok()
}

/// 字面量数值化边界（D8）：规范十进制 `-?\d+(\.\d+)?`，无前导零（`0` / `0.x` 除外）。
pub fn parse_canonical_literal(raw: &str) -> Option<f64> {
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
    s.parse::<f64>().ok()
}

/// 数值格式化：最短往返、不用科学计数法，整值不带小数点，`-0` 归一为 `0`。
pub fn fmt(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    // 整值按 f64 的精确整数值展开，避免大整数出现科学计数法或补零误差。
    if v.fract() == 0.0 && v.abs() < 1.7014118346046923e38 {
        return format!("{}", v as i128);
    }
    let s = format!("{}", v);
    if s.contains('e') || s.contains('E') {
        let neg = s.starts_with('-');
        let body = s.trim_start_matches('-');
        let (mant, exp) = body.split_once(['e', 'E']).unwrap_or((body, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        let (int_part, frac_part) = mant.split_once('.').unwrap_or((mant, ""));
        let digits = format!("{}{}", int_part, frac_part);
        let point = int_part.len() as i32 + exp;
        let out = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point >= digits.len() as i32 {
            format!("{}{}", digits, "0".repeat((point - digits.len() as i32) as usize))
        } else {
            let p = point as usize;
            format!("{}.{}", &digits[..p], &digits[p..])
        };
        let out = out.trim_end_matches('0').trim_end_matches('.').to_string();
        return if neg && out != "0" { format!("-{}", out) } else { out };
    }
    s
}

/// 是否为安全整数：有限、无小数且落在 ±(2^53−1)。
pub fn is_safe_int(v: f64) -> bool {
    v.is_finite() && v.fract() == 0.0 && v.abs() <= MAX_SAFE_INT
}

/// 取 Number 值；文本不参与。
pub fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

/// 取数值：Number 原样，文本按 number::parse 解析。
pub fn as_number_coerced(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Str(s) => parse(s),
        _ => None,
    }
}

/// JSON 数字 token：安全整数输出整数 token，其余有限数按 f64，非有限写 null。
pub fn to_json(v: f64) -> serde_json::Value {
    if !v.is_finite() {
        return serde_json::Value::Null;
    }
    if is_safe_int(v) {
        return serde_json::Value::Number((v as i64).into());
    }
    serde_json::Number::from_f64(v)
        .map(serde_json::Value::Number)
        .unwrap_or(serde_json::Value::Null)
}

fn actual_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => any_to_string(other),
    }
}

/// 严格整数校验：要求有限、无小数并在 [min, max] 内。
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
    if !x.is_finite() || x.fract() != 0.0 || x < min as f64 || x > max as f64 {
        return Err(err());
    }
    Ok(x as i64)
}

/// 严格非负整数校验，返回 usize。
pub fn to_usize_checked(v: &Value) -> Result<usize, String> {
    let err = || {
        format!(
            "参数错误：需要 0..{} 范围内的整数，实际 {}",
            MAX_SAFE_INT as u64,
            actual_text(v)
        )
    };
    let Some(x) = as_number_coerced(v) else {
        return Err(err());
    };
    if !to_i64_usize_ok(x) {
        return Err(err());
    }
    Ok(x as usize)
}

fn to_i64_usize_ok(x: f64) -> bool {
    x.is_finite() && x.fract() == 0.0 && x >= 0.0 && x <= MAX_SAFE_INT && x <= usize::MAX as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_shortest_and_special() {
        assert_eq!(fmt(1.0), "1");
        assert_eq!(fmt(-0.0), "0");
        assert_eq!(fmt(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(fmt(9_007_199_254_740_991.0), "9007199254740991");
        assert_eq!(fmt(9_007_199_254_740_992.0), "9007199254740992");
        assert_eq!(fmt(9223372036854775807.0), "9223372036854775808");
        assert_eq!(fmt(1e21), "1000000000000000000000");
        assert_eq!(fmt(f64::NAN), "NaN");
        assert_eq!(fmt(f64::INFINITY), "+Inf");
        assert_eq!(fmt(f64::NEG_INFINITY), "-Inf");
    }

    #[test]
    fn parse_rules() {
        assert_eq!(parse(" 12 "), Some(12.0));
        assert_eq!(parse("1e3"), Some(1000.0));
        assert_eq!(parse("0x10"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn canonical_literal_rules() {
        assert_eq!(parse_canonical_literal("1.5"), Some(1.5));
        assert_eq!(parse_canonical_literal("-0"), Some(-0.0));
        assert_eq!(parse_canonical_literal("0.25"), Some(0.25));
        assert_eq!(parse_canonical_literal("007"), None);
        assert_eq!(parse_canonical_literal("1e3"), None);
        assert_eq!(parse_canonical_literal("+5"), None);
        assert_eq!(parse_canonical_literal("1."), None);
    }

    #[test]
    fn safe_int_and_checked() {
        assert!(is_safe_int(9_007_199_254_740_991.0));
        assert!(is_safe_int(9_007_199_254_740_992.0) == false);
        assert!(!is_safe_int(1.5));
        assert!(!is_safe_int(f64::NAN));
        assert_eq!(
            to_i64_checked(&Value::Number(1.5), 0, 10).unwrap_err(),
            "参数错误：需要 0..10 范围内的整数，实际 1.5"
        );
        assert_eq!(to_i64_checked(&Value::Str(" 7 ".into()), 0, 10), Ok(7));
        assert_eq!(to_usize_checked(&Value::Number(3.0)), Ok(3));
        assert!(to_usize_checked(&Value::Number(-1.0)).is_err());
    }
}
