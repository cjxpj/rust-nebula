use super::reg;
use bigdecimal::{BigDecimal, RoundingMode};

use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::number;
use crate::runtime::core::value::Value;
use serde_json::Value as J;

/// 十进制迁移桩统一错误文案。
const DECIMAL_REMOVED: &str =
    "十进制已并入 number：请改用 `$四舍五入$` 控制位数，金额建议用最小单位整数";

const DEG_TO_RAD: f64 = std::f64::consts::PI / 180.0;
const GON_TO_RAD: f64 = std::f64::consts::PI / 200.0;
const MIL_TO_RAD: f64 = std::f64::consts::PI / 3200.0;

/// 单参数且为 JSON 数组（或原样 JSON 框存下的列表）时解析数组，否则逐参数严格取数值。
fn parse_float_list(d: &DicInputs) -> Result<Vec<f64>, crate::base::error::EngineError> {
    if d.inputs.len() == 1 {
        match d.inputs.get(1) {
            Some(Value::List(items)) | Some(Value::Tuple(items)) => {
                return Ok(value_floats(items));
            }
            Some(Value::Str(s)) => {
                let s = s.trim();
                if s.starts_with('[') {
                    if let Ok(arr) = serde_json::from_str::<Vec<f64>>(s) {
                        return Ok(arr);
                    }
                    if let Ok(arr) = serde_json::from_str::<Vec<J>>(s) {
                        let mut out = Vec::with_capacity(arr.len());
                        for v in arr {
                            match v {
                                J::Number(n) => out.push(n.as_f64().unwrap_or(0.0)),
                                J::String(st) => {
                                    if let Ok(f) = st.parse::<f64>() {
                                        out.push(f);
                                    }
                                }
                                _ => {}
                            }
                        }
                        return Ok(out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(d.inputs.len());
    for i in 1..=d.inputs.len() {
        out.push(d.inputs.float_checked(i).map_err(super::err)?);
    }
    Ok(out)
}

/// 列表值 → 浮点序列（数字、数字字符串；其余跳过）。
fn value_floats(items: &[Value]) -> Vec<f64> {
    let mut out = Vec::with_capacity(items.len());
    for v in items {
        match v {
            Value::Number(f) => out.push(crate::runtime::core::value::number::to_f64(f)),
            Value::Str(s) => {
                if let Ok(f) = s.trim().parse::<f64>() {
                    out.push(f);
                }
            }
            _ => {}
        }
    }
    out
}

/// f64 结果转数值；非有限值报错，避免静默降级为 0。
fn finite_value(f: f64) -> Result<Value, crate::base::error::EngineError> {
    number::from_f64(f)
        .map(Value::number)
        .ok_or_else(|| super::err("数值结果超出范围"))
}

/// 单参数且为 JSON 数组（或原样 JSON 框存下的列表）时解析数组，否则逐参数严格取数值。
fn parse_decimal_list(d: &DicInputs) -> Result<Vec<BigDecimal>, crate::base::error::EngineError> {
    if d.inputs.len() == 1 {
        match d.inputs.get(1) {
            Some(Value::List(items)) | Some(Value::Tuple(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for v in items.iter() {
                    match v {
                        Value::Number(n) => out.push(n.clone()),
                        Value::Str(s) => {
                            if let Some(n) = number::parse(s) {
                                out.push(n);
                            }
                        }
                        _ => {}
                    }
                }
                return Ok(out);
            }
            Some(Value::Str(s)) => {
                let s = s.trim();
                if s.starts_with('[') {
                    if let Ok(arr) = serde_json::from_str::<Vec<J>>(s) {
                        let mut out = Vec::with_capacity(arr.len());
                        for v in arr {
                            match v {
                                J::Number(n) => {
                                    if let Some(d) = number::parse(&n.to_string()) {
                                        out.push(d);
                                    }
                                }
                                J::String(st) => {
                                    if let Some(d) = number::parse(&st) {
                                        out.push(d);
                                    }
                                }
                                _ => {}
                            }
                        }
                        return Ok(out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(d.inputs.len());
    for i in 1..=d.inputs.len() {
        out.push(d.inputs.decimal_checked(i).map_err(super::err)?);
    }
    Ok(out)
}

fn format_float(f: f64) -> String {
    crate::base::util::fmt_float(f)
}

/// 将复数的实部、虚部格式化为 a+bi 文本。
fn format_complex(re: f64, im: f64) -> String {
    if im == 0.0 {
        return format_float(re);
    }
    let mut im_str = format_float(im.abs());
    if im_str == "1" {
        im_str = String::new();
    }
    let im_part = format!("{}i", im_str);
    if re == 0.0 {
        if im < 0.0 {
            return format!("-{}", im_part);
        }
        return im_part;
    }
    if im < 0.0 {
        format!("{}-{}", format_float(re), im_part)
    } else {
        format!("{}+{}", format_float(re), im_part)
    }
}

fn complex_args(
    d: &DicInputs,
) -> Result<((f64, f64), (f64, f64)), crate::base::error::EngineError> {
    Ok((
        (
            d.inputs.float_checked(1).map_err(super::err)?,
            d.inputs.float_checked(2).map_err(super::err)?,
        ),
        (
            d.inputs.float_checked(3).map_err(super::err)?,
            d.inputs.float_checked(4).map_err(super::err)?,
        ),
    ))
}

/// 矩阵参数：原样 JSON 框存下的二维数组直接使用，字符串按 JSON 文本解析。
fn matrix_arg(d: &DicInputs, i: usize) -> Option<Vec<Vec<f64>>> {
    match d.inputs.get(i)? {
        Value::List(rows) | Value::Tuple(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows.iter() {
                let (Value::List(cells) | Value::Tuple(cells)) = row else {
                    return None;
                };
                let mut r = Vec::with_capacity(cells.len());
                for c in cells.iter() {
                    match c {
                        Value::Number(f) => {
                            r.push(crate::runtime::core::value::number::to_f64(f))
                        }
                        _ => return None,
                    }
                }
                out.push(r);
            }
            Some(out)
        }
        Value::Str(s) => serde_json::from_str::<Vec<Vec<f64>>>(s).ok(),
        _ => None,
    }
}

fn m_rows(m: &[Vec<f64>]) -> usize {
    m.len()
}

fn m_cols(m: &[Vec<f64>]) -> usize {
    if m.is_empty() {
        0
    } else {
        m[0].len()
    }
}

/// 四舍五入到 12 位小数后按浮点风格序列化。
fn matrix_json(m: &[Vec<f64>]) -> String {
    let mut out = String::from("[");
    for (i, row) in m.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        for (j, v) in row.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            let r = (v * 1e12).round() / 1e12;
            out.push_str(&crate::base::util::fmt_float(r));
        }
        out.push(']');
    }
    out.push(']');
    out
}

pub fn register() {
    reg("计算", 2, true, |d| {
        crate::runtime::num::count::do_count(d).map_err(super::err)
    });

    reg("四舍五入", 2, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        let digits = if d.inputs.len_ok(&["2"]) {
            d.inputs.int_checked(2, -15, 15).map_err(super::err)?
        } else {
            0
        };
        Ok(Value::number(n.with_scale_round(digits, RoundingMode::HalfUp)))
    });

    reg("绝对值", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(n.abs()))
    });
    reg("abs", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(n.abs()))
    });

    reg("平方根", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        n.sqrt()
            .map(Value::number)
            .ok_or_else(|| super::err("负数不能开平方根"))
    });
    reg("sqrt", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        n.sqrt()
            .map(Value::number)
            .ok_or_else(|| super::err("负数不能开平方根"))
    });

    reg("幂运算", 2, false, |d| {
        let a = d.inputs.decimal_checked(1).map_err(super::err)?;
        let b = d.inputs.decimal_checked(2).map_err(super::err)?;
        crate::runtime::num::number_ops::pow(&a, &b)
            .map(Value::number)
            .map_err(super::err)
    });
    reg("pow", 2, false, |d| {
        let a = d.inputs.decimal_checked(1).map_err(super::err)?;
        let b = d.inputs.decimal_checked(2).map_err(super::err)?;
        crate::runtime::num::number_ops::pow(&a, &b)
            .map(Value::number)
            .map_err(super::err)
    });

    reg("向上取整", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(number::ceil(&n)))
    });
    reg("ceil", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(number::ceil(&n)))
    });
    reg("向下取整", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(number::floor(&n)))
    });
    reg("floor", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(number::floor(&n)))
    });

    reg("正弦", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.sin())
    });
    reg("sin", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.sin())
    });
    reg("余弦", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.cos())
    });
    reg("cos", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.cos())
    });
    reg("正切", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.tan())
    });
    reg("tan", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.tan())
    });

    reg("反正弦", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.asin())
    });
    reg("asin", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.asin())
    });
    reg("反余弦", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.acos())
    });
    reg("acos", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.acos())
    });
    reg("反正切", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan())
    });
    reg("atan", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan())
    });
    reg("反正切2", 2, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan2(d.inputs.float_checked(2).map_err(super::err)?))
    });
    reg("atan2", 2, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan2(d.inputs.float_checked(2).map_err(super::err)?))
    });

    reg("指数", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.exp())
    });
    reg("exp", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.exp())
    });
    reg("自然对数", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.ln())
    });
    reg("log", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.ln())
    });
    reg("ln", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.ln())
    });
    reg("常用对数", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.log10())
    });
    reg("log10", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.log10())
    });
    reg("二进制对数", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.log2())
    });
    reg("log2", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.log2())
    });

    reg("立方根", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(n.cbrt()))
    });
    reg("cbrt", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        Ok(Value::number(n.cbrt()))
    });

    reg("角度转弧度", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD)
    });
    reg("deg2rad", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD)
    });
    reg("弧度转角度", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? / DEG_TO_RAD)
    });
    reg("rad2deg", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? / DEG_TO_RAD)
    });
    reg("百分度转弧度", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD)
    });
    reg("gon2rad", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD)
    });
    reg("弧度转百分度", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? / GON_TO_RAD)
    });
    reg("rad2gon", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? / GON_TO_RAD)
    });
    reg("密位转弧度", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD)
    });
    reg("mil2rad", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD)
    });
    reg("弧度转密位", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? / MIL_TO_RAD)
    });
    reg("rad2mil", 1, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)? / MIL_TO_RAD)
    });

    reg("正弦度", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).sin())
    });
    reg("SinDeg", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).sin())
    });
    reg("余弦度", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).cos())
    });
    reg("CosDeg", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).cos())
    });
    reg("正切度", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).tan())
    });
    reg("TanDeg", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).tan())
    });

    reg("正弦百分度", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).sin())
    });
    reg("SinGon", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).sin())
    });
    reg("余弦百分度", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).cos())
    });
    reg("CosGon", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).cos())
    });
    reg("正切百分度", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).tan())
    });
    reg("TanGon", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).tan())
    });

    reg("正弦密位", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).sin())
    });
    reg("SinMil", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).sin())
    });
    reg("余弦密位", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).cos())
    });
    reg("CosMil", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).cos())
    });
    reg("正切密位", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).tan())
    });
    reg("TanMil", 1, false, |d| {
        finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).tan())
    });

    reg("求和", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        Ok(Value::number(s))
    });
    reg("sum", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        Ok(Value::number(s))
    });

    reg("计数", 1, true, |d| {
        Ok(Value::number(parse_decimal_list(d)?.len()))
    });
    reg("count", 1, true, |d| {
        Ok(Value::number(parse_decimal_list(d)?.len()))
    });

    reg("平均值", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        if list.is_empty() {
            return Err(super::err("需要有效的数值输入"));
        }
        let n = BigDecimal::from(list.len() as u64);
        let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        Ok(Value::number(s / n))
    });
    reg("mean", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        if list.is_empty() {
            return Err(super::err("需要有效的数值输入"));
        }
        let n = BigDecimal::from(list.len() as u64);
        let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        Ok(Value::number(s / n))
    });

    reg("中位数", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        if list.is_empty() {
            return Err(super::err("需要有效的数值输入"));
        }
        let mut sorted = list;
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        if n % 2 == 1 {
            Ok(Value::number(sorted[n / 2].clone()))
        } else {
            let sum = &sorted[n / 2 - 1] + &sorted[n / 2];
            Ok(Value::number(sum / BigDecimal::from(2)))
        }
    });
    reg("median", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        if list.is_empty() {
            return Err(super::err("需要有效的数值输入"));
        }
        let mut sorted = list;
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        if n % 2 == 1 {
            Ok(Value::number(sorted[n / 2].clone()))
        } else {
            let sum = &sorted[n / 2 - 1] + &sorted[n / 2];
            Ok(Value::number(sum / BigDecimal::from(2)))
        }
    });

    reg("方差", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let n = list.len();
        if n == 0 {
            return Err(super::err("需要有效的数值输入"));
        }
        let n_dec = BigDecimal::from(n as u64);
        let s = list.iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        let mean = s / &n_dec;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        Ok(Value::number(ss / n_dec))
    });
    reg("variance", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let n = list.len();
        if n == 0 {
            return Err(super::err("需要有效的数值输入"));
        }
        let n_dec = BigDecimal::from(n as u64);
        let s = list.iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        let mean = s / &n_dec;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        Ok(Value::number(ss / n_dec))
    });

    reg("标准差", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let n = list.len();
        if n == 0 {
            return Err(super::err("需要有效的数值输入"));
        }
        let n_dec = BigDecimal::from(n as u64);
        let s = list.iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        let mean = s / &n_dec;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        (ss / n_dec)
            .sqrt()
            .map(Value::number)
            .ok_or_else(|| super::err("需要有效的数值输入"))
    });
    reg("stddev", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let n = list.len();
        if n == 0 {
            return Err(super::err("需要有效的数值输入"));
        }
        let n_dec = BigDecimal::from(n as u64);
        let s = list.iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        let mean = s / &n_dec;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        (ss / n_dec)
            .sqrt()
            .map(Value::number)
            .ok_or_else(|| super::err("需要有效的数值输入"))
    });

    reg("净现值", 2, true, |d| {
        let rate = d.inputs.float_checked(1).map_err(super::err)?;
        let mut npv = 0.0;
        for i in 2..=d.inputs.len() {
            npv += d.inputs.float_checked(i as usize).map_err(super::err)? / (1.0 + rate).powf((i - 1) as f64);
        }
        Ok(Value::number(npv))
    });
    reg("NPV", 2, true, |d| {
        let rate = d.inputs.float_checked(1).map_err(super::err)?;
        let mut npv = 0.0;
        for i in 2..=d.inputs.len() {
            npv += d.inputs.float_checked(i as usize).map_err(super::err)? / (1.0 + rate).powf((i - 1) as f64);
        }
        Ok(Value::number(npv))
    });

    reg("内部收益率", 1, true, |d| {
        let cashflows = parse_float_list(d)?;
        if cashflows.len() < 2 {
            return Err(super::err("需要有效的数值输入"));
        }
        let npv = |r: f64| -> f64 {
            let mut s = 0.0;
            for (t, cf) in cashflows.iter().enumerate() {
                s += cf / (1.0 + r).powf(t as f64);
            }
            s
        };

        let mut lo = -0.9999;
        let mut hi = 10.0;
        let mut flo = npv(lo);
        let mut fhi = npv(hi);
        if flo == 0.0 {
            return Ok(Value::number(lo));
        }
        if fhi == 0.0 {
            return Ok(Value::number(hi));
        }
        if flo * fhi > 0.0 {
            for r in [100.0, 1000.0, -0.5] {
                let f = npv(r);
                if f == 0.0 {
                    return Ok(Value::number(r));
                } else if f * flo < 0.0 {
                    hi = r;
                    fhi = f;
                    break;
                }
            }
            if flo * fhi > 0.0 {
                return Err(super::err("需要有效的数值输入"));
            }
        }

        for _ in 0..200 {
            let mid = (lo + hi) / 2.0;
            let fm = npv(mid);
            if fm.abs() < 1e-12 {
                return Ok(Value::number(mid));
            }
            if flo * fm < 0.0 {
                hi = mid;
                fhi = fm;
            } else {
                lo = mid;
                flo = fm;
            }
        }
        let _ = fhi;
        Ok(Value::number((lo + hi) / 2.0))
    });
    reg("IRR", 1, true, |d| {
        let cashflows = parse_float_list(d)?;
        if cashflows.len() < 2 {
            return Err(super::err("需要有效的数值输入"));
        }
        let npv = |r: f64| -> f64 {
            let mut s = 0.0;
            for (t, cf) in cashflows.iter().enumerate() {
                s += cf / (1.0 + r).powf(t as f64);
            }
            s
        };

        let mut lo = -0.9999;
        let mut hi = 10.0;
        let mut flo = npv(lo);
        let mut fhi = npv(hi);
        if flo == 0.0 {
            return Ok(Value::number(lo));
        }
        if fhi == 0.0 {
            return Ok(Value::number(hi));
        }
        if flo * fhi > 0.0 {
            for r in [100.0, 1000.0, -0.5] {
                let f = npv(r);
                if f == 0.0 {
                    return Ok(Value::number(r));
                } else if f * flo < 0.0 {
                    hi = r;
                    fhi = f;
                    break;
                }
            }
            if flo * fhi > 0.0 {
                return Err(super::err("需要有效的数值输入"));
            }
        }

        for _ in 0..200 {
            let mid = (lo + hi) / 2.0;
            let fm = npv(mid);
            if fm.abs() < 1e-12 {
                return Ok(Value::number(mid));
            }
            if flo * fm < 0.0 {
                hi = mid;
                fhi = fm;
            } else {
                lo = mid;
                flo = fm;
            }
        }
        let _ = fhi;
        Ok(Value::number((lo + hi) / 2.0))
    });

    reg("复数加", 4, false, |d| {
        let (a, b) = complex_args(d)?;
        Ok(Value::Str(format_complex(a.0 + b.0, a.1 + b.1)))
    });
    reg("复数减", 4, false, |d| {
        let (a, b) = complex_args(d)?;
        Ok(Value::Str(format_complex(a.0 - b.0, a.1 - b.1)))
    });
    reg("复数乘", 4, false, |d| {
        let (a, b) = complex_args(d)?;
        Ok(Value::Str(format_complex(
            a.0 * b.0 - a.1 * b.1,
            a.0 * b.1 + a.1 * b.0,
        )))
    });
    reg("复数除", 4, false, |d| {
        let (a, b) = complex_args(d)?;
        let den = b.0 * b.0 + b.1 * b.1;
        Ok(Value::Str(format_complex(
            (a.0 * b.0 + a.1 * b.1) / den,
            (a.1 * b.0 - a.0 * b.1) / den,
        )))
    });
    reg("复数模", 2, false, |d| {
        finite_value(d.inputs.float_checked(1).map_err(super::err)?.hypot(d.inputs.float_checked(2).map_err(super::err)?))
    });
    reg("复数共轭", 2, false, |d| {
        Ok(Value::Str(format_complex(
            d.inputs.float_checked(1).map_err(super::err)?,
            -d.inputs.float_checked(2).map_err(super::err)?,
        )))
    });

    reg("矩阵加", 2, false, |d| {
        let a = match matrix_arg(d, 1) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        let b = match matrix_arg(d, 2) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        if m_rows(&a) != m_rows(&b)
            || m_cols(&a) != m_cols(&b)
            || m_rows(&a) == 0
            || m_cols(&a) == 0
        {
            return Err(super::err("矩阵维度不匹配"));
        }
        let mut out = vec![vec![0.0f64; m_cols(&a)]; m_rows(&a)];
        for i in 0..m_rows(&a) {
            for j in 0..m_cols(&a) {
                out[i][j] = a[i][j] + b[i][j];
            }
        }
        Ok(Value::Str(matrix_json(&out)))
    });

    reg("矩阵减", 2, false, |d| {
        let a = match matrix_arg(d, 1) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        let b = match matrix_arg(d, 2) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        if m_rows(&a) != m_rows(&b)
            || m_cols(&a) != m_cols(&b)
            || m_rows(&a) == 0
            || m_cols(&a) == 0
        {
            return Err(super::err("矩阵维度不匹配"));
        }
        let mut out = vec![vec![0.0f64; m_cols(&a)]; m_rows(&a)];
        for i in 0..m_rows(&a) {
            for j in 0..m_cols(&a) {
                out[i][j] = a[i][j] - b[i][j];
            }
        }
        Ok(Value::Str(matrix_json(&out)))
    });

    reg("矩阵乘", 2, false, |d| {
        let a = match matrix_arg(d, 1) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        let b = match matrix_arg(d, 2) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        if m_cols(&a) != m_rows(&b) || m_rows(&a) == 0 || m_cols(&b) == 0 {
            return Err(super::err("矩阵维度不匹配"));
        }
        let (m, n, p) = (m_rows(&a), m_cols(&a), m_cols(&b));
        let mut out = vec![vec![0.0f64; p]; m];
        for i in 0..m {
            for j in 0..p {
                let mut s = 0.0;
                for k in 0..n {
                    s += a[i][k] * b[k][j];
                }
                out[i][j] = s;
            }
        }
        Ok(Value::Str(matrix_json(&out)))
    });

    reg("矩阵转置", 1, false, |d| {
        let a = match matrix_arg(d, 1) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        if m_rows(&a) == 0 {
            return Err(super::err("矩阵维度不匹配"));
        }
        let (r, c) = (m_rows(&a), m_cols(&a));
        let mut out = vec![vec![0.0f64; r]; c];
        for i in 0..c {
            for j in 0..r {
                out[i][j] = a[j][i];
            }
        }
        Ok(Value::Str(matrix_json(&out)))
    });

    reg("矩阵行列式", 1, false, |d| {
        let a = match matrix_arg(d, 1) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        let n = m_rows(&a);
        if n == 0 || m_cols(&a) != n {
            return Err(super::err("需要有效的数值输入"));
        }
        let mut m = a.clone();
        let mut det = 1.0;
        for i in 0..n {
            let mut piv = i;
            for j in (i + 1)..n {
                if m[j][i].abs() > m[piv][i].abs() {
                    piv = j;
                }
            }
            if m[piv][i] == 0.0 {
                return Ok(Value::number(0.0));
            }
            if piv != i {
                m.swap(i, piv);
                det = -det;
            }
            det *= m[i][i];
            for j in (i + 1)..n {
                let f = m[j][i] / m[i][i];
                for k in i..n {
                    m[j][k] -= f * m[i][k];
                }
            }
        }
        Ok(Value::number(det))
    });

    reg("矩阵逆", 1, false, |d| {
        let a = match matrix_arg(d, 1) {
            Some(m) => m,
            None => return Err(super::err("矩阵参数无效")),
        };
        let n = m_rows(&a);
        if n == 0 || m_cols(&a) != n {
            return Err(super::err("需要有效的数值输入"));
        }
        let mut aug = vec![vec![0.0f64; 2 * n]; n];
        for i in 0..n {
            for j in 0..n {
                aug[i][j] = a[i][j];
            }
            aug[i][n + i] = 1.0;
        }
        for i in 0..n {
            let mut piv = i;
            for j in (i + 1)..n {
                if aug[j][i].abs() > aug[piv][i].abs() {
                    piv = j;
                }
            }
            if aug[piv][i] == 0.0 {
                return Err(super::err("需要有效的数值输入"));
            }
            if piv != i {
                aug.swap(i, piv);
            }
            let div = aug[i][i];
            for k in 0..(2 * n) {
                aug[i][k] /= div;
            }
            for j in 0..n {
                if j == i {
                    continue;
                }
                let f = aug[j][i];
                for k in 0..(2 * n) {
                    aug[j][k] -= f * aug[i][k];
                }
            }
        }
        let mut inv = vec![vec![0.0f64; n]; n];
        for i in 0..n {
            for j in 0..n {
                inv[i][j] = aug[i][n + j];
            }
        }
        Ok(Value::Str(matrix_json(&inv)))
    });

    // 十进制子系统已并入 number：保留同名迁移桩，调用时给出明确替代方案。
    reg("十进制", 1, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("decimal", 1, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("十进制加", 2, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("十进制减", 2, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("十进制乘", 2, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("十进制除", 2, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("十进制比较", 2, false, |_| Err(super::err(DECIMAL_REMOVED)));
    reg("十进制转文本", 1, false, |_| Err(super::err(DECIMAL_REMOVED)));
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(e: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", &format!("\n[f]main\n{}\n", e));
        dic_run(&d, "main")
    }

    /// $计算（参数序列顺序求值，无优先级）。
    #[test]
    fn calc_matches_go_do_count() {
        assert_eq!(run("$计算 1 加 1$"), "2");
        assert_eq!(run("$计算 1 减 1$"), "0");
        assert_eq!(run("$计算 1 乘 1$"), "1");
        assert_eq!(run("$计算 1 除 1$"), "1");
        assert_eq!(run("$计算 10 除 2 加 3 乘 4$"), "32");
        assert_eq!(run("$计算 1 + 2 + 3$"), "6");
        // 符号表达式有优先级与嵌套 [] 分组；中文运算符仍走旧顺序求值。
        assert_eq!(run("$计算 1 + 2 * 3$"), "7");
        assert_eq!(run("$计算 [1 + 2] * 3$"), "9");
        // `()` 不再是表达式语法，带回退到参数序列求值并报错。
        assert!(run("$计算 (1 + 2) * 3$").contains("Error"));
        assert!(run("$计算 1 + 2 3$").contains("多余字符"));

        assert_eq!(run("$计算 5 整除 2$"), "2");
        assert_eq!(run("$计算 -7 整除 2$"), "-4");
        assert_eq!(run("$计算 -7 除余 2$"), "1");
        assert_eq!(run("$计算 1 除余 1$"), "0");

        assert_eq!(run("$计算 1 按位或 1$"), "1");
        assert_eq!(run("$计算 1 按位与 1$"), "1");
        assert_eq!(run("$计算 1 左移 1$"), "2");
        assert_eq!(run("$计算 1 右移 1$"), "0");

        assert_eq!(run("$计算 2 幂 3$"), "8");
        assert_eq!(run("$计算 2 ^ 3$"), "8");
        assert_eq!(run("$计算 2 幂 0$"), "1");
        assert_eq!(run("$计算 2 幂 -2$"), "0.25");

        assert_eq!(run("$计算 4 根号$"), "2");
        assert_eq!(run("$计算 1.234 四舍五入 2$"), "1.23");
        assert_eq!(run("$计算 1 四舍五入 1$"), "1");

        assert!(run("$计算 1 除 0$").contains("除零"));
        assert!(run("$计算 1 未知 2$").contains("未知算法"));
        assert!(run("$计算 abc 加 1$").contains("Error"));
        assert!(run("$计算 1 加$").contains("Error"));
        // 单个实参按整段符号表达式求值，与 `[...]` 一致。
        assert_eq!(run("$计算 1$"), "1");
        assert_eq!(run("$计算 5+2$"), "7");
        assert_eq!(run("$计算 5%2$"), "1");
        assert_eq!(run("$计算 6&3$"), "2");
        assert_eq!(run("$计算 2^10$"), "1024");
        // 逻辑判断与比较结果为 1 / 0。
        assert_eq!(run("$计算 1 + 2 * 3 == 7 && 2 > 1$"), "1");
        assert_eq!(run("$计算 1 > 2 || 0$"), "0");
        assert_eq!(run("$计算 !0$"), "1");
    }

    /// 十进制系列保留迁移桩，调用时抛出明确迁移错误。
    #[test]
    fn decimal_builtins_are_removal_stubs() {
        for expr in [
            "$十进制 0.1$",
            "$十进制加 0.1 0.2$",
            "$十进制减 1 0.9$",
            "$十进制乘 1.5 2$",
            "$十进制除 1 0.25$",
            "$十进制比较 0.1 0.2$",
            "$十进制转文本 1.2300$",
        ] {
            let out = run(expr);
            assert!(out.contains("十进制已并入 number"), "{expr} => {out}");
        }
    }
}
