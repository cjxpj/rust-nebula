//! 共用数值运算：赋值算子、`[...]` 与 `$计算$` 统一走这里。

use crate::runtime::core::value::number::MAX_SAFE_INT;

/// 除法：除数为 0 报「除零」。
pub fn div(a: f64, b: f64) -> Result<f64, String> {
    if b == 0.0 {
        return Err("除零".to_string());
    }
    Ok(a / b)
}

/// 欧几里得整除：floor(a / b)。
pub fn euclid_div(a: f64, b: f64) -> Result<f64, String> {
    if b == 0.0 {
        return Err("除零".to_string());
    }
    Ok((a / b).floor())
}

/// 欧几里得取模：a - b * floor(a / b)，结果与除数同号。
pub fn euclid_mod(a: f64, b: f64) -> Result<f64, String> {
    if b == 0.0 {
        return Err("除零".to_string());
    }
    Ok(a - b * (a / b).floor())
}

fn int_operand(x: f64) -> Result<i64, String> {
    if x.is_finite() && x.fract() == 0.0 && x.abs() <= MAX_SAFE_INT {
        Ok(x as i64)
    } else {
        Err("算术：位运算需要 -9007199254740991..9007199254740991 内的整数".to_string())
    }
}

fn checked_result(v: i128) -> Result<f64, String> {
    if v < -(MAX_SAFE_INT as i128) || v > MAX_SAFE_INT as i128 {
        Err("算术：位运算结果超出安全整数范围".to_string())
    } else {
        Ok(v as f64)
    }
}

fn shift_count(y: f64) -> Result<u32, String> {
    let n = int_operand(y)?;
    if !(0..=63).contains(&n) {
        return Err("算术：移位位数需要 0..=63 范围内的整数".to_string());
    }
    Ok(n as u32)
}

pub fn bit_and(a: f64, b: f64) -> Result<f64, String> {
    Ok((int_operand(a)? & int_operand(b)?) as f64)
}

pub fn bit_or(a: f64, b: f64) -> Result<f64, String> {
    Ok((int_operand(a)? | int_operand(b)?) as f64)
}

pub fn bit_xor(a: f64, b: f64) -> Result<f64, String> {
    Ok((int_operand(a)? ^ int_operand(b)?) as f64)
}

pub fn bit_not(a: f64) -> Result<f64, String> {
    let x = int_operand(a)?;
    Ok((-x - 1) as f64)
}

pub fn shl(a: f64, b: f64) -> Result<f64, String> {
    let x = int_operand(a)? as i128;
    let n = shift_count(b)?;
    checked_result(x.checked_shl(n).unwrap_or(i128::MAX))
}

pub fn shr(a: f64, b: f64) -> Result<f64, String> {
    let x = int_operand(a)?;
    let n = shift_count(b)?;
    Ok((x >> n) as f64)
}

/// 按位对齐旧中文运算符的右移：负位数报错，超过 63 位按 64 位饱和。
pub fn shr_sat(a: f64, b: f64) -> Result<f64, String> {
    let x = int_operand(a)?;
    let n = int_operand(b)?;
    if n < 0 {
        return Err("算术：移位位数需要 0..=63 范围内的整数".to_string());
    }
    if n >= 64 {
        return Ok(if x < 0 { -1.0 } else { 0.0 });
    }
    Ok((x >> n as u32) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn euclid_ops() {
        assert_eq!(euclid_div(-7.0, 2.0).unwrap(), -4.0);
        assert_eq!(euclid_div(7.0, -2.0).unwrap(), -4.0);
        assert_eq!(euclid_mod(-7.0, 2.0).unwrap(), 1.0);
        assert_eq!(euclid_mod(7.0, -2.0).unwrap(), -1.0);
        assert!(div(1.0, 0.0).is_err());
        assert!(euclid_mod(1.0, 0.0).is_err());
    }

    #[test]
    fn bit_ops_bounds() {
        assert_eq!(shl(1.0, 3.0).unwrap(), 8.0);
        assert_eq!(bit_not(5.0).unwrap(), -6.0);
        assert!(shl(1.0, 53.0).is_err());
        assert!(shl(1.5, 1.0).is_err());
        assert!(shl(1.0, 64.0).is_err());
    }
}
