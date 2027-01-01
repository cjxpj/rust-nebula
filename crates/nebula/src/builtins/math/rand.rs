use rand::Rng;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::base::util::rand_num;
use crate::runtime::core::value::Value;

/// 内置函数「随机大小字母」实现。
pub(crate) fn random_mixed_case(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 0)
}

/// 内置函数「随机大写字母」实现。
pub(crate) fn random_upper(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 1)
}

/// 内置函数「随机小写字母」实现。
pub(crate) fn random_lower(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 2)
}

/// 内置函数「随机大小字母数字」实现。
pub(crate) fn random_mixed_alnum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 3)
}

/// 内置函数「随机小写字母数字」实现。
pub(crate) fn random_lower_alnum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 4)
}

/// 内置函数「随机大写字母数字」实现。
pub(crate) fn random_upper_alnum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 5)
}

/// 内置函数「随机数字」实现。
pub(crate) fn random_digit(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    rand_letter(d, 6)
}

/// 设置随机种子：Rust 用线程 RNG，此处为无操作。
pub(crate) fn rand_seed(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(String::new()))
}

/// 随机小数：无参返回 [0,1)；两参返回 [min,max)。
pub(crate) fn rand_float(d: &mut DicInputs) -> Result<Value> {
    let mut rng = rand::thread_rng();
    if d.inputs.len() >= 2 {
        let mut min = d.inputs.float_checked(1).map_err(crate::builtins::err)?;
        let mut max = d.inputs.float_checked(2).map_err(crate::builtins::err)?;
        if min > max {
            std::mem::swap(&mut min, &mut max);
        }
        let r: f64 = rng.gen();
        Ok(Value::number(min + r * (max - min)))
    } else {
        Ok(Value::number(rng.gen::<f64>()))
    }
}

/// 正态分布：无参返回标准正态，两参返回 N(均值, 标准差)。采用 Box-Muller 变换。
pub(crate) fn rand_normal(d: &mut DicInputs) -> Result<Value> {
    let (mean, std) = if d.inputs.len() >= 2 {
        (
            d.inputs.float_checked(1).map_err(crate::builtins::err)?,
            d.inputs.float_checked(2).map_err(crate::builtins::err)?,
        )
    } else {
        (0.0, 1.0)
    };
    let mut rng = rand::thread_rng();
    let u1: f64 = rng.gen::<f64>().max(f64::MIN_POSITIVE);
    let u2: f64 = rng.gen();
    let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
    Ok(Value::number(z * std + mean))
}

/// 指数分布：参数 λ（率参数），均值 1/λ。
pub(crate) fn rand_exp_dist(d: &mut DicInputs) -> Result<Value> {
    let mut lambda = 1.0f64;
    if !d.inputs.is_empty() && !d.inputs.string(1).trim().is_empty() {
        let v = d.inputs.float_checked(1).map_err(crate::builtins::err)?;
        if v <= 0.0 {
            return Err(crate::builtins::err("指数分布：λ 必须大于 0"));
        }
        lambda = v;
    }
    let mut rng = rand::thread_rng();
    let u: f64 = rng.gen::<f64>().max(f64::MIN_POSITIVE);
    Ok(Value::number(-u.ln() / lambda))
}

/// 随机文本：单参时从字符串随机取一个字符；双参时按分隔符切分后随机取一段。
pub(crate) fn rand_string(d: &mut DicInputs) -> Result<Value> {
    if d.inputs.len() == 1 {
        let s = d.inputs.string(1);
        let chars: Vec<char> = s.chars().collect();
        let min = 0i64;
        let max = chars.len() as i64 - 1;
        let rn = rand_num(min, max);
        if rn == min - 1 || rn < 0 || rn as usize >= chars.len() {
            return Ok(Value::Str(String::new()));
        }
        Ok(Value::Str(chars[rn as usize].to_string()))
    } else {
        let sep = d.inputs.string(1);
        let src = d.inputs.string(2);
        let parts: Vec<String> = if sep.is_empty() {
            src.chars().map(|c| c.to_string()).collect()
        } else {
            src.split(&sep).map(|s| s.to_string()).collect()
        };
        let min = 0i64;
        let max = parts.len() as i64 - 1;
        let rn = rand_num(min, max);
        if rn == min - 1 || rn < 0 || rn as usize >= parts.len() {
            return Ok(Value::Str(String::new()));
        }
        Ok(Value::Str(parts[rn as usize].clone()))
    }
}

/// 随机数：严格整数校验上下界，返回闭区间随机整数。
pub(crate) fn do_rand_num(d: &mut DicInputs) -> Result<Value> {
    let limit = crate::runtime::core::value::number::MAX_SAFE_INT as i64;
    let min = d.inputs.int_checked(1, -limit, limit).map_err(crate::builtins::err)?;
    let max = d.inputs.int_checked(2, -limit, limit).map_err(crate::builtins::err)?;
    if max < min {
        return Err(crate::builtins::err(
            "参数错误：随机数的最大值不能小于最小值",
        ));
    }
    Ok(Value::number(rand_num(min, max) as f64))
}

/// 随机字母：mod 决定字符集（0 大小写 / 1 大写 / 2 小写 / 3 大小写数字 / 4 小写数字 / 5 大写数字 / 6 数字）。
fn rand_letter(d: &mut DicInputs, mod_: i32) -> Result<Value> {
    let num = d
        .inputs
        .int_checked(1, 0, 1_000_000)
        .map_err(crate::builtins::err)?;
    if num <= 0 {
        return Ok(Value::Str(String::new()));
    }
    let charset = match mod_ {
        0 => "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
        1 => "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        2 => "abcdefghijklmnopqrstuvwxyz",
        3 => "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
        4 => "abcdefghijklmnopqrstuvwxyz0123456789",
        5 => "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
        6 => "0123456789",
        _ => "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
    };
    let cs: Vec<char> = charset.chars().collect();
    let mut rng = rand::thread_rng();
    let mut out = String::new();
    for _ in 0..num {
        out.push(cs[rng.gen_range(0..cs.len())]);
    }
    Ok(Value::Str(out))
}
