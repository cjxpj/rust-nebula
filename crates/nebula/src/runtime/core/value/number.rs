//! 统一数值入口：BigDecimal 解析、格式化、f64 互转与整数边界校验。

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use bigdecimal::{BigDecimal, Context, RoundingMode, ToPrimitive, Zero};
use num_bigint::BigInt;
use num_traits::Signed;

use super::Value;
use crate::runtime::core::value::convert::any_to_string;

/// 默认有效数字位数（与历史 BigDecimal 除法精度保持一致）。
const DEFAULT_PRECISION: u64 = 100;
/// 允许设置的最大有效数字位数，避免超大精度耗尽内存。
pub const MAX_PRECISION: u64 = 100_000;

static NUM_PRECISION: AtomicU64 = AtomicU64::new(DEFAULT_PRECISION);
static NUM_ROUNDING: AtomicU8 = AtomicU8::new(6);

/// 当前数值计算的上下文（有效数字位数 + 舍入模式）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumericContext {
    pub precision: u64,
    pub rounding: RoundingMode,
}

/// 数值舍入模式名称（可回读）。
pub fn rounding_name(mode: RoundingMode) -> &'static str {
    match mode {
        RoundingMode::Up => "up",
        RoundingMode::Down => "down",
        RoundingMode::Ceiling => "ceiling",
        RoundingMode::Floor => "floor",
        RoundingMode::HalfUp => "half_up",
        RoundingMode::HalfDown => "half_down",
        RoundingMode::HalfEven => "half_even",
    }
}

/// 解析舍入模式名称；支持英文别名与中文常用名。
pub fn parse_rounding_mode(raw: &str) -> Option<RoundingMode> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "up" | "进一" | "远离零" => Some(RoundingMode::Up),
        "down" | "trunc" | "toward_zero" | "去尾" | "截断" | "向零" => Some(RoundingMode::Down),
        "ceiling" | "ceil" | "向上" => Some(RoundingMode::Ceiling),
        "floor" | "向下" => Some(RoundingMode::Floor),
        "half_up" | "half-up" | "halfup" | "四舍五入" => Some(RoundingMode::HalfUp),
        "half_down" | "half-down" | "halfdown" => Some(RoundingMode::HalfDown),
        "half_even" | "half-even" | "halfeven" | "banker" | "banker's" | "银行家" | "奇进偶舍"
        | "四舍六入五成双" => Some(RoundingMode::HalfEven),
        _ => None,
    }
}

fn rounding_tag(mode: RoundingMode) -> u8 {
    match mode {
        RoundingMode::Up => 0,
        RoundingMode::Down => 1,
        RoundingMode::Ceiling => 2,
        RoundingMode::Floor => 3,
        RoundingMode::HalfUp => 4,
        RoundingMode::HalfDown => 5,
        RoundingMode::HalfEven => 6,
    }
}

fn tag_rounding(tag: u8) -> RoundingMode {
    match tag {
        0 => RoundingMode::Up,
        1 => RoundingMode::Down,
        2 => RoundingMode::Ceiling,
        3 => RoundingMode::Floor,
        4 => RoundingMode::HalfUp,
        5 => RoundingMode::HalfDown,
        _ => RoundingMode::HalfEven,
    }
}

/// 读取当前数值上下文。
pub fn current_context() -> NumericContext {
    NumericContext {
        precision: NUM_PRECISION.load(Ordering::Relaxed).max(1),
        rounding: tag_rounding(NUM_ROUNDING.load(Ordering::Relaxed)),
    }
}

/// 设置当前数值上下文；`rounding` 为 None 时保留当前舍入模式。
pub fn set_context(precision: u64, rounding: Option<RoundingMode>) -> Result<NumericContext, String> {
    if precision == 0 || precision > MAX_PRECISION {
        return Err(format!("精度需要 1..{} 范围内的整数，实际 {}", MAX_PRECISION, precision));
    }
    NUM_PRECISION.store(precision, Ordering::Relaxed);
    if let Some(mode) = rounding {
        NUM_ROUNDING.store(rounding_tag(mode), Ordering::Relaxed);
    }
    Ok(current_context())
}

/// 由当前上下文构造 bigdecimal Context。
pub fn bigdecimal_context(ctx: NumericContext) -> Context {
    let p = NonZeroU64::new(ctx.precision.clamp(1, MAX_PRECISION))
        .unwrap_or_else(|| NonZeroU64::new(1).unwrap());
    Context::new(p, ctx.rounding)
}

pub(crate) fn pow10_dec(n: u64) -> BigInt {
    BigInt::from(10u32).pow(n as u32)
}

/// floor(log10(|n| / |d|))，n、d 非零且取绝对值。
fn floor_log10_ratio(n: &BigInt, d: &BigInt) -> i64 {
    let dn = n.magnitude().to_str_radix(10).len() as i64;
    let dd = d.magnitude().to_str_radix(10).len() as i64;
    let e0 = dn - dd;
    let ge = if e0 >= 0 {
        n >= &(d * pow10_dec(e0 as u64))
    } else {
        &(n * pow10_dec((-e0) as u64)) >= d
    };
    if ge {
        e0
    } else {
        e0 - 1
    }
}

fn div_with_context(
    a: &BigDecimal,
    b: &BigDecimal,
    precision: u64,
    mode: RoundingMode,
) -> Result<BigDecimal, String> {
    if b.is_zero() {
        return Err("除零".to_string());
    }
    let (na, sa) = a.as_bigint_and_exponent();
    let (nb, sb) = b.as_bigint_and_exponent();
    if na.is_zero() {
        return Ok(BigDecimal::zero());
    }
    let neg = na.is_negative() != nb.is_negative();
    let n = na.abs();
    let d = nb.abs();
    let e_ratio = floor_log10_ratio(&n, &d) as i128;
    let p = precision.max(1) as i128;
    let e = e_ratio + (sb as i128 - sa as i128);
    let target_scale = p - 1 - e;
    let scale_i64 = i64::try_from(target_scale)
        .map_err(|_| "除法结果指数超出范围".to_string())?;
    let shift = p - 1 - e_ratio;
    let (num, den) = if shift >= 0 {
        let k = u64::try_from(shift).map_err(|_| "除法精度超出范围".to_string())?;
        (n * pow10_dec(k), d)
    } else {
        let k = u64::try_from(-shift).map_err(|_| "除法精度超出范围".to_string())?;
        (n, d * pow10_dec(k))
    };
    let mut q = &num / &den;
    let rem = &num % &den;
    let up = if rem.is_zero() {
        false
    } else {
        match mode {
            RoundingMode::Up => true,
            RoundingMode::Down => false,
            RoundingMode::Ceiling => !neg,
            RoundingMode::Floor => neg,
            RoundingMode::HalfUp => &rem * 2u32 >= den,
            RoundingMode::HalfDown => &rem * 2u32 > den,
            RoundingMode::HalfEven => match (&rem * 2u32).cmp(&den) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => (&q % 2u32).ne(&BigInt::zero()),
            },
        }
    };
    if up {
        q += 1u32;
    }
    if q.is_zero() {
        return Ok(BigDecimal::zero());
    }
    if neg {
        q = -q;
    }
    Ok(BigDecimal::new(q, scale_i64))
}

/// 按当前精度上下文除法。
pub fn div(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    let ctx = current_context();
    div_with_context(a, b, ctx.precision, ctx.rounding)
}

/// 按当前精度上下文开平方根。
pub fn sqrt(v: &BigDecimal) -> Option<BigDecimal> {
    if v.is_negative() {
        return None;
    }
    let ctx = bigdecimal_context(current_context());
    v.sqrt_with_context(&ctx)
}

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
    // 安全整数直接用 i64 输出，跳过 normalized / order_of_magnitude 与字符串清理。
    if let Some(i) = to_safe_i64(v) {
        return i.to_string();
    }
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

/// 取安全整数（精确 i64 且落在 ±(2^53−1)）：走内部 scale 快判，避免对超大指数做展开或构造边界。
pub fn to_safe_i64(v: &BigDecimal) -> Option<i64> {
    let (int_val, scale) = v.as_bigint_and_scale();
    if int_val.is_zero() {
        return Some(0);
    }
    // scale > 0 表示带小数位；快速路径只处理整数（调用方会回退精确 BigDecimal 路径）。
    // scale < -15 时值至少 1e16，已超过安全整数上界。
    if !(-15..=0).contains(&scale) {
        return None;
    }
    let exp = (-scale) as u32;
    let i = int_val.to_i64()?;
    let pow = 10i64.checked_pow(exp)?;
    let r = i.checked_mul(pow)?;
    if (-MAX_SAFE_INT_I64..=MAX_SAFE_INT_I64).contains(&r) {
        Some(r)
    } else {
        None
    }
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

/// 数值格式化为合法 JSON 数字文本（保留完整十进制精度，不转 f64）。
pub fn fmt_json(v: &BigDecimal) -> String {
    let n = v.normalized();
    if n.is_zero() {
        return "0".to_string();
    }
    // BigDecimal Display 在阈值外自动使用科学计数法，输出即合法 JSON 数字。
    n.to_string()
}

/// serde_json 数字 → BigDecimal（arbitrary_precision 下读取原始十进制文本）。
pub fn from_json(n: &serde_json::Number) -> Option<BigDecimal> {
    parse(n.as_str())
}

/// BigDecimal → serde_json 数字，保留完整十进制精度。
pub fn to_json(v: &BigDecimal) -> serde_json::Value {
    serde_json::Value::Number(serde_json::Number::from_string_unchecked(fmt_json(v)))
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
    let min_v = BigDecimal::from(min);
    let max_v = BigDecimal::from(max);
    if !x.is_integer() || x < min_v || x > max_v {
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
    let max_safe = BigDecimal::from(MAX_SAFE_INT_I64);
    let max_usize = BigDecimal::from(usize::MAX as u64);
    if !x.is_integer() || x.is_negative() || x > max_safe || x > max_usize {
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
    fn context_precision_and_rounding() {
        let r = div_with_context(&dec("1"), &dec("3"), 5, RoundingMode::HalfUp).unwrap();
        assert_eq!(fmt(&r), "0.33333");
        let r = div_with_context(&dec("2"), &dec("3"), 3, RoundingMode::HalfEven).unwrap();
        assert_eq!(fmt(&r), "0.667");
        let r = div_with_context(&dec("1"), &dec("8"), 2, RoundingMode::HalfEven).unwrap();
        assert_eq!(fmt(&r), "0.12");
        let r = div_with_context(&dec("1"), &dec("8"), 2, RoundingMode::HalfUp).unwrap();
        assert_eq!(fmt(&r), "0.13");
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
