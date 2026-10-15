//! 随机类内置函数。

use rand::Rng;

use super::reg;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::util::rand_num;
use crate::value::Value;

pub fn register() {
    // 设置随机种子 <种子>：Rust 无全局种子语义，等价为无操作。
    reg("设置随机种子", 1, false, rand_seed);
    reg("随机种子", 1, false, rand_seed);
    reg("seed", 1, false, rand_seed);

    // 随机小数 [min] [max]
    reg("随机小数", 2, false, rand_float);
    reg("randfloat", 2, false, rand_float);

    // 正态分布 [均值] [标准差]
    reg("正态分布", 2, false, rand_normal);
    reg("normal", 2, false, rand_normal);

    // 指数分布 [λ]
    reg("指数分布", 1, false, rand_exp_dist);
    reg("expdist", 1, false, rand_exp_dist);

    // 随机文本 <文本> [分割符]
    reg("随机文本", 2, false, rand_string);

    // 随机数 <最小值> <最大值>
    reg("随机数", 2, false, do_rand_num);

    // 随机字母（多种字符集）
    reg("随机大小字母", 1, false, |d| rand_letter(d, 0));
    reg("随机大写字母", 1, false, |d| rand_letter(d, 1));
    reg("随机小写字母", 1, false, |d| rand_letter(d, 2));
    reg("随机大小字母数字", 1, false, |d| rand_letter(d, 3));
    reg("随机小写字母数字", 1, false, |d| rand_letter(d, 4));
    reg("随机大写字母数字", 1, false, |d| rand_letter(d, 5));
    reg("随机数字", 1, false, |d| rand_letter(d, 6));
}

/// 设置随机种子：Rust 用线程 RNG，此处为无操作。
fn rand_seed(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(String::new()))
}

/// 随机小数：无参返回 `[0,1)`；两参返回 `[min,max)`。
fn rand_float(d: &mut DicInputs) -> Result<Value> {
    let mut rng = rand::thread_rng();
    if d.inputs.len() >= 2 {
        let mut min = d.inputs.float(1);
        let mut max = d.inputs.float(2);
        if min > max {
            std::mem::swap(&mut min, &mut max);
        }
        let r: f64 = rng.gen();
        Ok(Value::Float(min + r * (max - min)))
    } else {
        Ok(Value::Float(rng.gen()))
    }
}

/// 正态分布：无参返回标准正态，两参返回 `N(均值, 标准差)`。采用 Box-Muller 变换。
fn rand_normal(d: &mut DicInputs) -> Result<Value> {
    let (mean, std) = if d.inputs.len() >= 2 {
        (d.inputs.float(1), d.inputs.float(2))
    } else {
        (0.0, 1.0)
    };
    let mut rng = rand::thread_rng();
    let u1: f64 = rng.gen::<f64>().max(f64::MIN_POSITIVE);
    let u2: f64 = rng.gen();
    let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
    Ok(Value::Float(z * std + mean))
}

/// 指数分布：参数 λ（率参数），均值 `1/λ`。
fn rand_exp_dist(d: &mut DicInputs) -> Result<Value> {
    let mut lambda = 1.0f64;
    if d.inputs.len() >= 1 {
        let v = d.inputs.float(1);
        if v > 0.0 {
            lambda = v;
        }
    }
    let mut rng = rand::thread_rng();
    let u: f64 = rng.gen::<f64>().max(f64::MIN_POSITIVE);
    Ok(Value::Float(-u.ln() / lambda))
}

/// 随机文本：单参时从字符串随机取一个字符；双参时按分隔符切分后随机取一段。
fn rand_string(d: &mut DicInputs) -> Result<Value> {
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

/// 随机数：解析两参为整数，返回闭区间随机整数。
fn do_rand_num(d: &mut DicInputs) -> Result<Value> {
    if let (Ok(min), Ok(max)) = (
        d.inputs.string(1).parse::<i64>(),
        d.inputs.string(2).parse::<i64>(),
    ) {
        let rn = rand_num(min, max);
        if rn == min - 1 {
            return Ok(Value::Str(String::new()));
        }
        return Ok(Value::Str(rn.to_string()));
    }
    Ok(Value::Str(String::new()))
}

/// 随机字母：`mod` 决定字符集（0 大小写 / 1 大写 / 2 小写 / 3 大小写数字 / 4 小写数字 / 5 大写数字 / 6 数字）。
fn rand_letter(d: &mut DicInputs, mod_: i32) -> Result<Value> {
    let num = d.inputs.int(1);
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
