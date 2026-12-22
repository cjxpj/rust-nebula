use super::reg;
use bigdecimal::{BigDecimal, RoundingMode};
use num_bigint::BigInt;
use num_traits::{Signed, Zero};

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

/// f64 结果转数值；非有限值报错，避免静默降级为 0。
fn finite_value(f: f64) -> Result<Value, crate::base::error::EngineError> {
    number::from_f64(f)
        .map(Value::number)
        .ok_or_else(|| super::err("数值结果超出范围"))
}

/// 单参数且为 JSON 数组（或原样 JSON 框存下的列表）时解析数组，否则逐参数严格取数值。
fn parse_decimal_list(d: &DicInputs) -> Result<Vec<BigDecimal>, crate::base::error::EngineError> {
    if d.inputs.len() == 1 {
        let list: Option<Vec<Value>> = match d.inputs.get(1) {
            Some(Value::List(items)) => Some(items.snapshot()),
            Some(Value::Tuple(items)) => Some((**items).clone()),
            _ => None,
        };
        if let Some(items) = list {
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
        match d.inputs.get(1) {
            Some(Value::Str(s)) => {
                let s = s.trim();
                if s.starts_with('[') {
                    if let Ok(arr) = serde_json::from_str::<Vec<J>>(s) {
                        let mut out = Vec::with_capacity(arr.len());
                        for v in arr {
                            match v {
                                J::Number(n) => {
                                    if let Some(d) = number::from_json(&n) {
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

/// 解析金融现金流列表：支持单个 JSON 数组 / 列表，或从 start 起逐个数值参数。
fn parse_flow_list(
    d: &DicInputs,
    start: usize,
) -> Result<Vec<BigDecimal>, crate::base::error::EngineError> {
    if d.inputs.len() == start {
        let list: Option<Vec<Value>> = match d.inputs.get(start) {
            Some(Value::List(items)) => Some(items.snapshot()),
            Some(Value::Tuple(items)) => Some((**items).clone()),
            _ => None,
        };
        if let Some(items) = list {
            let mut out = Vec::with_capacity(items.len());
            for it in items.iter() {
                match it {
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
        if let Some(v) = d.inputs.get(start) {
            match v {
                Value::Str(s) if s.trim().starts_with('[') => {
                    let arr: Vec<J> = serde_json::from_str(s.trim()).map_err(|_| {
                        super::err("现金流数组不是合法 JSON")
                    })?;
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        match item {
                            J::Number(n) => {
                                if let Some(d) = number::from_json(&n) {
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
                _ => {}
            }
        }
    }
    let mut out = Vec::with_capacity(d.inputs.len());
    for i in start..=d.inputs.len() {
        out.push(d.inputs.decimal_checked(i).map_err(super::err)?);
    }
    Ok(out)
}

/// 按当前精度上下文计算净现值：现金流依次折现 1..N 期。
fn npv_at(rate: &BigDecimal, flows: &[BigDecimal]) -> Result<BigDecimal, String> {
    let base = BigDecimal::from(1) + rate;
    if base.is_zero() {
        return Err("净现值：折现率不能为 -1".to_string());
    }
    let mut denom = BigDecimal::from(1);
    let mut sum = BigDecimal::zero();
    for cf in flows {
        denom = denom * &base;
        sum += number::div(cf, &denom)?;
    }
    Ok(sum)
}

/// 按当前精度上下文用二分法求解内部收益率；收敛条件由精度上下文决定。
fn irr_at(flows: &[BigDecimal]) -> Result<BigDecimal, String> {
    if flows.len() < 2 {
        return Err("需要有效的数值输入".to_string());
    }
    let npv = |r: &BigDecimal| -> Result<BigDecimal, String> {
        let base = BigDecimal::from(1) + r;
        if base.is_zero() {
            return Err("内部收益率：折现率不能为 -1".to_string());
        }
        let mut denom = BigDecimal::from(1);
        let mut sum = BigDecimal::zero();
        for (t, cf) in flows.iter().enumerate() {
            if t > 0 {
                denom = denom * &base;
            }
            sum += number::div(cf, &denom)?;
        }
        Ok(sum)
    };
    let point = |s: &str| number::parse(s).unwrap_or_else(BigDecimal::zero);
    let mut lo = point("-0.9999");
    let mut hi = point("10");
    let mut flo = npv(&lo)?;
    let mut fhi = npv(&hi)?;
    if flo.is_zero() {
        return Ok(lo);
    }
    if fhi.is_zero() {
        return Ok(hi);
    }
    if flo.is_positive() == fhi.is_positive() {
        for rstr in ["100", "1000", "-0.5"] {
            let r = point(rstr);
            let f = npv(&r)?;
            if f.is_zero() {
                return Ok(r);
            }
            if f.is_positive() != flo.is_positive() {
                hi = r;
                fhi = f;
                break;
            }
        }
        if flo.is_positive() == fhi.is_positive() {
            return Err("需要有效的数值输入".to_string());
        }
    }
    let precision = number::current_context().precision;
    let tol_scale = precision.saturating_sub(2).min(80) as i64;
    let tol = number::parse(&format!("1e-{}", tol_scale)).unwrap_or_else(BigDecimal::zero);
    let max_iter = (precision as usize * 4).clamp(128, 2000);
    let two = BigDecimal::from(2);
    for _ in 0..max_iter {
        let mid = number::div(&(&lo + &hi), &two)?;
        let fm = npv(&mid)?;
        if fm.is_zero() {
            return Ok(mid);
        }
        if (&hi - &lo).abs() <= tol {
            return Ok(mid);
        }
        if fm.is_positive() != flo.is_positive() {
            hi = mid;
            fhi = fm;
        } else {
            lo = mid;
            flo = fm;
        }
    }
    let _ = fhi;
    number::div(&(&lo + &hi), &two)
}

/// 矩阵参数：原样 JSON 框存下的二维数组直接使用，字符串按 JSON 文本解析。
fn matrix_arg(d: &DicInputs, i: usize) -> Option<Vec<Vec<BigDecimal>>> {
    match d.inputs.get(i)? {
        Value::List(rows) => {
            let rows = rows.snapshot();
            let mut out = Vec::with_capacity(rows.len());
            for row in rows.iter() {
                let cells: Vec<Value> = match row {
                    Value::List(cells) => cells.snapshot(),
                    Value::Tuple(cells) => (**cells).clone(),
                    _ => return None,
                };
                let mut r = Vec::with_capacity(cells.len());
                for c in cells.iter() {
                    match c {
                        Value::Number(n) => r.push(n.clone()),
                        _ => return None,
                    }
                }
                out.push(r);
            }
            Some(out)
        }
        Value::Tuple(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows.iter() {
                let cells: Vec<Value> = match row {
                    Value::List(cells) => cells.snapshot(),
                    Value::Tuple(cells) => (**cells).clone(),
                    _ => return None,
                };
                let mut r = Vec::with_capacity(cells.len());
                for c in cells.iter() {
                    match c {
                        Value::Number(n) => r.push(n.clone()),
                        _ => return None,
                    }
                }
                out.push(r);
            }
            Some(out)
        }
        Value::Str(s) => {
            let rows: Vec<Vec<J>> = serde_json::from_str(s).ok()?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let mut r = Vec::with_capacity(row.len());
                for c in row {
                    match c {
                        J::Number(n) => r.push(number::from_json(&n)?),
                        _ => return None,
                    }
                }
                out.push(r);
            }
            Some(out)
        }
        _ => None,
    }
}

fn m_rows(m: &[Vec<BigDecimal>]) -> usize {
    m.len()
}

fn m_cols(m: &[Vec<BigDecimal>]) -> usize {
    if m.is_empty() {
        0
    } else {
        m[0].len()
    }
}

fn zero_matrix(rows: usize, cols: usize) -> Vec<Vec<BigDecimal>> {
    vec![vec![BigDecimal::zero(); cols]; rows]
}

/// 矩阵按十进制精确序列化为 JSON（保留当前精度上下文产生的完整数字）。
fn matrix_json(m: &[Vec<BigDecimal>]) -> String {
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
            out.push_str(&number::fmt_json(v));
        }
        out.push(']');
    }
    out.push(']');
    out
}

/// 精确行列式：统一缩放到整数矩阵后用 Bareiss 分数消元，全程无舍入。
fn determinant(a: &[Vec<BigDecimal>]) -> BigDecimal {
    let n = a.len();
    let mut max_scale = 0i64;
    for row in a {
        for v in row {
            let (_, s) = v.as_bigint_and_exponent();
            max_scale = max_scale.max(s);
        }
    }
    let mut m: Vec<Vec<BigInt>> = a
        .iter()
        .map(|row| {
            row.iter()
                .map(|v| {
                    let (bi, s) = v.as_bigint_and_exponent();
                    bi * number::pow10_dec((max_scale - s) as u64)
                })
                .collect()
        })
        .collect();
    let mut sign = 1i32;
    let mut prev = BigInt::from(1);
    for k in 0..n.saturating_sub(1) {
        let mut piv = k;
        while piv < n && m[piv][k].is_zero() {
            piv += 1;
        }
        if piv == n {
            return BigDecimal::zero();
        }
        if piv != k {
            m.swap(k, piv);
            sign = -sign;
        }
        for i in (k + 1)..n {
            for j in (k + 1)..n {
                let num = &m[i][j] * &m[k][k] - &m[i][k] * &m[k][j];
                m[i][j] = num / &prev;
            }
        }
        prev = m[k][k].clone();
    }
    let mut det = m[n - 1][n - 1].clone();
    if sign < 0 {
        det = -det;
    }
    BigDecimal::new(det, max_scale * n as i64)
}

pub fn register() {
    reg("计算", 2, true, |d| {
        crate::runtime::num::count::do_count(d).map_err(super::err)
    });

    reg("四舍五入", 3, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        let digits = if d.inputs.len_ok(&["2", "3"]) {
            d.inputs.int_checked(2, -1000, 1000).map_err(super::err)?
        } else {
            0
        };
        let mode = if d.inputs.len() >= 3 {
            let raw = d.inputs.string(3);
            let t = raw.trim();
            if t.is_empty() {
                RoundingMode::HalfUp
            } else {
                number::parse_rounding_mode(t)
                    .ok_or_else(|| super::err(format!("未知舍入模式：{t}")))?
            }
        } else {
            RoundingMode::HalfUp
        };
        Ok(Value::number(n.with_scale_round(digits, mode)))
    });

    reg("设置数值精度", 2, false, |d| {
        let precision = d
            .inputs
            .int_checked(1, 1, number::MAX_PRECISION as i64)
            .map_err(super::err)? as u64;
        let mode = if d.inputs.len() >= 2 {
            let raw = d.inputs.string(2);
            let t = raw.trim();
            if t.is_empty() {
                None
            } else {
                Some(
                    number::parse_rounding_mode(t)
                        .ok_or_else(|| super::err(format!("未知舍入模式：{t}")))?,
                )
            }
        } else {
            None
        };
        number::set_context(precision, mode).map_err(super::err)?;
        Ok(Value::Str(String::new()))
    });

    reg("数值精度", 0, false, |_d| {
        let ctx = number::current_context();
        Ok(Value::Str(format!(
            "{{\"精度\":{},\"舍入\":\"{}\"}}",
            ctx.precision,
            number::rounding_name(ctx.rounding)
        )))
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
        number::sqrt(&n)
            .map(Value::number)
            .ok_or_else(|| super::err("负数不能开平方根"))
    });
    reg("sqrt", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        number::sqrt(&n)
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
        let ctx = number::bigdecimal_context(number::current_context());
        Ok(Value::number(n.cbrt_with_context(&ctx)))
    });
    reg("cbrt", 1, false, |d| {
        let n = d.inputs.decimal_checked(1).map_err(super::err)?;
        let ctx = number::bigdecimal_context(number::current_context());
        Ok(Value::number(n.cbrt_with_context(&ctx)))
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
        number::div(&s, &n).map(Value::number).map_err(super::err)
    });
    reg("mean", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        if list.is_empty() {
            return Err(super::err("需要有效的数值输入"));
        }
        let n = BigDecimal::from(list.len() as u64);
        let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        number::div(&s, &n).map(Value::number).map_err(super::err)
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
            number::div(&sum, &BigDecimal::from(2))
                .map(Value::number)
                .map_err(super::err)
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
            number::div(&sum, &BigDecimal::from(2))
                .map(Value::number)
                .map_err(super::err)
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
        let mean = number::div(&s, &n_dec).map_err(super::err)?;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        number::div(&ss, &n_dec).map(Value::number).map_err(super::err)
    });
    reg("variance", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let n = list.len();
        if n == 0 {
            return Err(super::err("需要有效的数值输入"));
        }
        let n_dec = BigDecimal::from(n as u64);
        let s = list.iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        let mean = number::div(&s, &n_dec).map_err(super::err)?;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        number::div(&ss, &n_dec).map(Value::number).map_err(super::err)
    });

    reg("标准差", 1, true, |d| {
        let list = parse_decimal_list(d)?;
        let n = list.len();
        if n == 0 {
            return Err(super::err("需要有效的数值输入"));
        }
        let n_dec = BigDecimal::from(n as u64);
        let s = list.iter().fold(BigDecimal::from(0), |acc, v| acc + v);
        let mean = number::div(&s, &n_dec).map_err(super::err)?;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        let var = number::div(&ss, &n_dec).map_err(super::err)?;
        number::sqrt(&var)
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
        let mean = number::div(&s, &n_dec).map_err(super::err)?;
        let ss = list.iter().fold(BigDecimal::from(0), |acc, v| {
            let d = v - &mean;
            acc + &d * &d
        });
        let var = number::div(&ss, &n_dec).map_err(super::err)?;
        number::sqrt(&var)
            .map(Value::number)
            .ok_or_else(|| super::err("需要有效的数值输入"))
    });

    reg("净现值", 2, true, |d| {
        let rate = d.inputs.decimal_checked(1).map_err(super::err)?;
        let flows = parse_flow_list(d, 2)?;
        npv_at(&rate, &flows)
            .map(Value::number)
            .map_err(super::err)
    });
    reg("NPV", 2, true, |d| {
        let rate = d.inputs.decimal_checked(1).map_err(super::err)?;
        let flows = parse_flow_list(d, 2)?;
        npv_at(&rate, &flows)
            .map(Value::number)
            .map_err(super::err)
    });

    reg("内部收益率", 1, true, |d| {
        let cashflows = parse_decimal_list(d)?;
        irr_at(&cashflows).map(Value::number).map_err(super::err)
    });
    reg("IRR", 1, true, |d| {
        let cashflows = parse_decimal_list(d)?;
        irr_at(&cashflows).map(Value::number).map_err(super::err)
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
        let mut out = zero_matrix(m_rows(&a), m_cols(&a));
        for i in 0..m_rows(&a) {
            for j in 0..m_cols(&a) {
                out[i][j] = &a[i][j] + &b[i][j];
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
        let mut out = zero_matrix(m_rows(&a), m_cols(&a));
        for i in 0..m_rows(&a) {
            for j in 0..m_cols(&a) {
                out[i][j] = &a[i][j] - &b[i][j];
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
        let mut out = zero_matrix(m, p);
        for i in 0..m {
            for j in 0..p {
                let mut s = BigDecimal::zero();
                for k in 0..n {
                    s += &a[i][k] * &b[k][j];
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
        let mut out = zero_matrix(c, r);
        for i in 0..c {
            for j in 0..r {
                out[i][j] = a[j][i].clone();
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
        Ok(Value::number(determinant(&a)))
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
        let mut aug = zero_matrix(n, 2 * n);
        for i in 0..n {
            for j in 0..n {
                aug[i][j] = a[i][j].clone();
            }
            aug[i][n + i] = BigDecimal::from(1);
        }
        for i in 0..n {
            let mut piv = i;
            for j in (i + 1)..n {
                if aug[j][i].abs() > aug[piv][i].abs() {
                    piv = j;
                }
            }
            if aug[piv][i].is_zero() {
                return Err(super::err("需要有效的数值输入"));
            }
            if piv != i {
                aug.swap(i, piv);
            }
            let div = aug[i][i].clone();
            for k in 0..(2 * n) {
                aug[i][k] = number::div(&aug[i][k], &div).map_err(super::err)?;
            }
            let row_i = aug[i].clone();
            for j in 0..n {
                if j == i {
                    continue;
                }
                let f = aug[j][i].clone();
                if f.is_zero() {
                    continue;
                }
                for k in 0..(2 * n) {
                    let sub = &f * &row_i[k];
                    aug[j][k] = &aug[j][k] - sub;
                }
            }
        }
        let mut inv = zero_matrix(n, n);
        for i in 0..n {
            for j in 0..n {
                inv[i][j] = aug[i][n + j].clone();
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
    fn rounding_modes_and_precision_context() {
        assert_eq!(run("$四舍五入 2.5 0 银行家$"), "2");
        assert_eq!(run("$四舍五入 3.5 0 banker$"), "4");
        assert_eq!(run("$四舍五入 2.5 0 half_up$"), "3");
        assert!(run("$数值精度$").contains("\"精度\":100"));
        assert!(run("$数值精度$").contains("\"舍入\":\"half_even\""));
        assert_eq!(
            run("$四舍五入 1.23456789012345678901234567890123456789 36 half_even$"),
            "1.234567890123456789012345678901234568"
        );
    }

    #[test]
    fn financial_and_matrix_use_bigdecimal() {
        assert_eq!(
            run("a:$净现值 0.1 100 100 100$\n$四舍五入 %a% 2$"),
            "248.69"
        );
        assert_eq!(
            run("a:$内部收益率 -1000 300 300 300 300$\n$四舍五入 %a% 4$"),
            "0.0771"
        );
        assert_eq!(run("$矩阵逆 [[4,7],[2,6]]$"), "[[0.6,-0.7],[-0.2,0.4]]");
        assert_eq!(run("$矩阵行列式 [[1,2],[3,4]]$"), "-2");
        assert_eq!(run("$矩阵行列式 [[0.1,0.2],[0.3,0.4]]$"), "-0.02");
        assert_eq!(
            run("$矩阵乘 [[1,2],[3,4]] [[5,6],[7,8]]$"),
            "[[19,22],[43,50]]"
        );
    }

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
