//! 共用数值运算：赋值算子、`[...]` 与 `$计算$` 统一走这里。

use std::num::NonZeroU64;

use bigdecimal::{BigDecimal, Context, RoundingMode};
use num_bigint::BigInt;
use num_traits::{One, Signed, ToPrimitive, Zero};

use crate::runtime::core::value::number;

/// 正指数精确幂允许的最大结果位数（含尾数上界），防止超大指数耗尽内存。
const MAX_POW_DIGITS: u64 = 10_000_000;

/// 幂运算：正指数按结果位数取精度精确计算，负整数指数走默认精度，其它走 f64 近似。
pub fn pow(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    if b.is_integer() {
        if let Some(exp) = b.to_i64() {
            if exp == 0 {
                return Ok(BigDecimal::one());
            }
            if a.is_zero() {
                return if exp > 0 {
                    Ok(BigDecimal::zero())
                } else {
                    Err("除零".to_string())
                };
            }
            if a.is_one() {
                return Ok(BigDecimal::one());
            }
            if a == &BigDecimal::from(-1) {
                return Ok(if exp % 2 == 0 {
                    BigDecimal::one()
                } else {
                    BigDecimal::from(-1)
                });
            }
            if exp > 0 {
                let bound = a
                    .digits()
                    .checked_mul(exp as u64)
                    .filter(|d| *d <= MAX_POW_DIGITS)
                    .ok_or_else(|| "幂运算结果超出范围".to_string())?;
                let ctx = Context::new(
                    NonZeroU64::new(bound + 1).unwrap(),
                    RoundingMode::Down,
                );
                return Ok(a.powi_with_context(exp, &ctx));
            }
            let ctx = number::bigdecimal_context(number::current_context());
            return Ok(a.powi_with_context(exp, &ctx));
        }
        if a.is_zero() {
            return if b.is_positive() {
                Ok(BigDecimal::zero())
            } else {
                Err("除零".to_string())
            };
        }
        if a.is_one() {
            return Ok(BigDecimal::one());
        }
        if a == &BigDecimal::from(-1) {
            let is_even = b.to_i64().map(|e| e % 2 == 0).unwrap_or(false);
            return Ok(if is_even {
                BigDecimal::one()
            } else {
                BigDecimal::from(-1)
            });
        }
    }
    let af = number::to_f64(a);
    let bf = number::to_f64(b);
    if !af.is_finite() || !bf.is_finite() {
        return Err("幂运算结果超出范围".to_string());
    }
    let r = af.powf(bf);
    number::from_f64(r).ok_or_else(|| "幂运算结果超出范围".to_string())
}

/// 除法：除数为 0 报「除零」，按当前精度上下文舍入。
pub fn div(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    number::div(a, b)
}

/// a / b 的精确有理数整数表示（保持 scale 对齐）。
fn scaled_ratio(a: &BigDecimal, b: &BigDecimal) -> (BigInt, BigInt) {
    let (na, sa) = a.as_bigint_and_exponent();
    let (nb, sb) = b.as_bigint_and_exponent();
    let shift = sb as i128 - sa as i128;
    if shift >= 0 {
        (na * number::pow10_dec(shift as u64), nb)
    } else {
        (na, nb * number::pow10_dec((-shift) as u64))
    }
}

/// BigInt 精确向下取整除法：floor(num / den)。
fn floor_div_int(num: &BigInt, den: &BigInt) -> BigInt {
    let q = num / den;
    let r = num % den;
    if !r.is_zero() && (r.is_negative() != den.is_negative()) {
        q - 1u32
    } else {
        q
    }
}

/// 欧几里得整除：floor(a / b)。
pub fn euclid_div(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    if b.is_zero() {
        return Err("除零".to_string());
    }
    let (num, den) = scaled_ratio(a, b);
    Ok(BigDecimal::from(floor_div_int(&num, &den)))
}

/// 欧几里得取模：a - b * floor(a / b)，结果与除数同号。
pub fn euclid_mod(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    let q = euclid_div(a, b)?;
    Ok(a - b * &q)
}

fn int_operand(x: &BigDecimal) -> Result<i64, String> {
    if number::is_safe_int(x) {
        x.to_i64()
            .ok_or_else(|| "算术：位运算需要安全整数范围内的整数".to_string())
    } else {
        Err("算术：位运算需要 -9007199254740991..9007199254740991 内的整数".to_string())
    }
}

fn checked_result(v: i128) -> Result<BigDecimal, String> {
    if v < -(number::MAX_SAFE_INT_I64 as i128) || v > number::MAX_SAFE_INT_I64 as i128 {
        Err("算术：位运算结果超出安全整数范围".to_string())
    } else {
        Ok(BigDecimal::from(v))
    }
}

fn shift_count(y: &BigDecimal) -> Result<u32, String> {
    let n = int_operand(y)?;
    if !(0..=63).contains(&n) {
        return Err("算术：移位位数需要 0..=63 范围内的整数".to_string());
    }
    Ok(n as u32)
}

pub fn bit_and(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    Ok(BigDecimal::from(int_operand(a)? & int_operand(b)?))
}

pub fn bit_or(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    Ok(BigDecimal::from(int_operand(a)? | int_operand(b)?))
}

pub fn bit_xor(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    Ok(BigDecimal::from(int_operand(a)? ^ int_operand(b)?))
}

pub fn bit_not(a: &BigDecimal) -> Result<BigDecimal, String> {
    let x = int_operand(a)?;
    Ok(BigDecimal::from(-x - 1))
}

pub fn shl(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    let x = int_operand(a)? as i128;
    let n = shift_count(b)?;
    checked_result(x.checked_shl(n).unwrap_or(i128::MAX))
}

pub fn shr(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    let x = int_operand(a)?;
    let n = shift_count(b)?;
    Ok(BigDecimal::from(x >> n))
}

/// 按位对齐旧中文运算符的右移：负位数报错，超过 63 位按 64 位饱和。
pub fn shr_sat(a: &BigDecimal, b: &BigDecimal) -> Result<BigDecimal, String> {
    let x = int_operand(a)?;
    let n = int_operand(b)?;
    if n < 0 {
        return Err("算术：移位位数需要 0..=63 范围内的整数".to_string());
    }
    if n >= 64 {
        return Ok(BigDecimal::from(if x < 0 { -1i64 } else { 0i64 }));
    }
    Ok(BigDecimal::from(x >> n as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn d(s: &str) -> BigDecimal {
        BigDecimal::from_str(s).unwrap()
    }

    #[test]
    fn euclid_ops() {
        assert_eq!(euclid_div(&d("-7"), &d("2")).unwrap(), d("-4"));
        assert_eq!(euclid_div(&d("7"), &d("-2")).unwrap(), d("-4"));
        assert_eq!(euclid_mod(&d("-7"), &d("2")).unwrap(), d("1"));
        assert_eq!(euclid_mod(&d("7"), &d("-2")).unwrap(), d("-1"));
        assert!(div(&d("1"), &d("0")).is_err());
        assert!(euclid_mod(&d("1"), &d("0")).is_err());
    }

    #[test]
    fn bit_ops_bounds() {
        assert_eq!(shl(&d("1"), &d("3")).unwrap(), d("8"));
        assert_eq!(bit_not(&d("5")).unwrap(), d("-6"));
        assert!(shl(&d("1"), &d("53")).is_err());
        assert!(shl(&d("1.5"), &d("1")).is_err());
        assert!(shl(&d("1"), &d("64")).is_err());
    }

    #[test]
    fn decimal_math() {
        assert_eq!(div(&d("1"), &d("10")).unwrap() + div(&d("2"), &d("10")).unwrap(), d("0.3"));
        assert_eq!(pow(&d("2"), &d("10")).unwrap(), d("1024"));
        assert_eq!(pow(&d("2"), &d("-2")).unwrap(), d("0.25"));
        assert!(pow(&d("0"), &d("-2")).is_err());
        let p = pow(&d("2"), &d("1000000")).unwrap();
        assert_eq!(
            p,
            BigDecimal::from(num_bigint::BigInt::from(2u32).pow(1_000_000))
        );
        assert_eq!(p.digits(), 301030);
        assert!(pow(&d("2"), &d("4294967295")).is_err());
    }
}
