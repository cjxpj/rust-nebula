use bigdecimal::{BigDecimal, RoundingMode};
use num_bigint::BigInt;
use num_traits::{Signed, Zero};

use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::number;
use crate::runtime::core::value::Value;
use serde_json::Value as J;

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
        if let Some(Value::Str(s)) = d.inputs.get(1) {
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

#[allow(clippy::type_complexity)]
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
        denom *= &base;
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
                denom *= &base;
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

/// 内置函数「计算」实现。
pub(crate) fn calc_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::runtime::num::count::do_count(d).map_err(super::err)
}

/// 内置函数「四舍五入」实现。
pub(crate) fn round_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「设置数值精度」实现。
pub(crate) fn set_precision(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「数值精度」实现。
pub(crate) fn precision_info(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let ctx = number::current_context();
    Ok(Value::Str(format!(
        "{{\"精度\":{},\"舍入\":\"{}\"}}",
        ctx.precision,
        number::rounding_name(ctx.rounding)
    )))
}

/// 内置函数「绝对值」实现。
pub(crate) fn abs_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    Ok(Value::number(n.abs()))
}

/// 内置函数「abs」实现。
pub(crate) fn abs(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    Ok(Value::number(n.abs()))
}

/// 内置函数「平方根」实现。
pub(crate) fn sqrt_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    number::sqrt(&n)
        .map(Value::number)
        .ok_or_else(|| super::err("负数不能开平方根"))
}

/// 内置函数「sqrt」实现。
pub(crate) fn sqrt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    number::sqrt(&n)
        .map(Value::number)
        .ok_or_else(|| super::err("负数不能开平方根"))
}

/// 内置函数「幂运算」实现。
pub(crate) fn pow_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = d.inputs.decimal_checked(1).map_err(super::err)?;
    let b = d.inputs.decimal_checked(2).map_err(super::err)?;
    crate::runtime::num::number_ops::pow(&a, &b)
        .map(Value::number)
        .map_err(super::err)
}

/// 内置函数「pow」实现。
pub(crate) fn pow(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = d.inputs.decimal_checked(1).map_err(super::err)?;
    let b = d.inputs.decimal_checked(2).map_err(super::err)?;
    crate::runtime::num::number_ops::pow(&a, &b)
        .map(Value::number)
        .map_err(super::err)
}

/// 内置函数「向上取整」实现。
pub(crate) fn ceil_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    Ok(Value::number(number::ceil(&n)))
}

/// 内置函数「ceil」实现。
pub(crate) fn ceil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    Ok(Value::number(number::ceil(&n)))
}

/// 内置函数「向下取整」实现。
pub(crate) fn floor_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    Ok(Value::number(number::floor(&n)))
}

/// 内置函数「floor」实现。
pub(crate) fn floor(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    Ok(Value::number(number::floor(&n)))
}

/// 内置函数「正弦」实现。
pub(crate) fn sin_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.sin())
}

/// 内置函数「sin」实现。
pub(crate) fn sin(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.sin())
}

/// 内置函数「余弦」实现。
pub(crate) fn cos_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.cos())
}

/// 内置函数「cos」实现。
pub(crate) fn cos(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.cos())
}

/// 内置函数「正切」实现。
pub(crate) fn tan_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.tan())
}

/// 内置函数「tan」实现。
pub(crate) fn tan(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.tan())
}

/// 内置函数「反正弦」实现。
pub(crate) fn asin_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.asin())
}

/// 内置函数「asin」实现。
pub(crate) fn asin(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.asin())
}

/// 内置函数「反余弦」实现。
pub(crate) fn acos_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.acos())
}

/// 内置函数「acos」实现。
pub(crate) fn acos(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.acos())
}

/// 内置函数「反正切」实现。
pub(crate) fn atan_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan())
}

/// 内置函数「atan」实现。
pub(crate) fn atan(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan())
}

/// 内置函数「反正切2」实现。
pub(crate) fn atan2_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan2(d.inputs.float_checked(2).map_err(super::err)?))
}

/// 内置函数「atan2」实现。
pub(crate) fn atan2(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.atan2(d.inputs.float_checked(2).map_err(super::err)?))
}

/// 内置函数「指数」实现。
pub(crate) fn exp_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.exp())
}

/// 内置函数「exp」实现。
pub(crate) fn exp(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.exp())
}

/// 内置函数「自然对数」实现。
pub(crate) fn ln_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.ln())
}

/// 内置函数「log」实现。
pub(crate) fn log(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.ln())
}

/// 内置函数「ln」实现。
pub(crate) fn ln(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.ln())
}

/// 内置函数「常用对数」实现。
pub(crate) fn log10_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.log10())
}

/// 内置函数「log10」实现。
pub(crate) fn log10(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.log10())
}

/// 内置函数「二进制对数」实现。
pub(crate) fn log2_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.log2())
}

/// 内置函数「log2」实现。
pub(crate) fn log2(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.log2())
}

/// 内置函数「立方根」实现。
pub(crate) fn cbrt_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    let ctx = number::bigdecimal_context(number::current_context());
    Ok(Value::number(n.cbrt_with_context(&ctx)))
}

/// 内置函数「cbrt」实现。
pub(crate) fn cbrt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.decimal_checked(1).map_err(super::err)?;
    let ctx = number::bigdecimal_context(number::current_context());
    Ok(Value::number(n.cbrt_with_context(&ctx)))
}

/// 内置函数「角度转弧度」实现。
pub(crate) fn deg_to_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD)
}

/// 内置函数「deg2rad」实现。
pub(crate) fn deg2rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD)
}

/// 内置函数「弧度转角度」实现。
pub(crate) fn rad_to_deg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? / DEG_TO_RAD)
}

/// 内置函数「rad2deg」实现。
pub(crate) fn rad2deg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? / DEG_TO_RAD)
}

/// 内置函数「百分度转弧度」实现。
pub(crate) fn gon_to_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD)
}

/// 内置函数「gon2rad」实现。
pub(crate) fn gon2rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD)
}

/// 内置函数「弧度转百分度」实现。
pub(crate) fn rad_to_gon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? / GON_TO_RAD)
}

/// 内置函数「rad2gon」实现。
pub(crate) fn rad2gon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? / GON_TO_RAD)
}

/// 内置函数「密位转弧度」实现。
pub(crate) fn mil_to_rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD)
}

/// 内置函数「mil2rad」实现。
pub(crate) fn mil2rad(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD)
}

/// 内置函数「弧度转密位」实现。
pub(crate) fn rad_to_mil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? / MIL_TO_RAD)
}

/// 内置函数「rad2mil」实现。
pub(crate) fn rad2mil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)? / MIL_TO_RAD)
}

/// 内置函数「正弦度」实现。
pub(crate) fn sin_deg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).sin())
}

/// 内置函数「SinDeg」实现。
pub(crate) fn SinDeg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).sin())
}

/// 内置函数「余弦度」实现。
pub(crate) fn cos_deg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).cos())
}

/// 内置函数「CosDeg」实现。
pub(crate) fn CosDeg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).cos())
}

/// 内置函数「正切度」实现。
pub(crate) fn tan_deg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).tan())
}

/// 内置函数「TanDeg」实现。
pub(crate) fn TanDeg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * DEG_TO_RAD).tan())
}

/// 内置函数「正弦百分度」实现。
pub(crate) fn sin_gon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).sin())
}

/// 内置函数「SinGon」实现。
pub(crate) fn SinGon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).sin())
}

/// 内置函数「余弦百分度」实现。
pub(crate) fn cos_gon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).cos())
}

/// 内置函数「CosGon」实现。
pub(crate) fn CosGon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).cos())
}

/// 内置函数「正切百分度」实现。
pub(crate) fn tan_gon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).tan())
}

/// 内置函数「TanGon」实现。
pub(crate) fn TanGon(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * GON_TO_RAD).tan())
}

/// 内置函数「正弦密位」实现。
pub(crate) fn sin_mil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).sin())
}

/// 内置函数「SinMil」实现。
pub(crate) fn SinMil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).sin())
}

/// 内置函数「余弦密位」实现。
pub(crate) fn cos_mil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).cos())
}

/// 内置函数「CosMil」实现。
pub(crate) fn CosMil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).cos())
}

/// 内置函数「正切密位」实现。
pub(crate) fn tan_mil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).tan())
}

/// 内置函数「TanMil」实现。
pub(crate) fn TanMil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value((d.inputs.float_checked(1).map_err(super::err)? * MIL_TO_RAD).tan())
}

/// 内置函数「求和」实现。
pub(crate) fn sum_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let list = parse_decimal_list(d)?;
    let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
    Ok(Value::number(s))
}

/// 内置函数「sum」实现。
pub(crate) fn sum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let list = parse_decimal_list(d)?;
    let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
    Ok(Value::number(s))
}

/// 内置函数「计数」实现。
pub(crate) fn count_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(parse_decimal_list(d)?.len()))
}

/// 内置函数「count」实现。
pub(crate) fn count(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(parse_decimal_list(d)?.len()))
}

/// 内置函数「平均值」实现。
pub(crate) fn mean_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let list = parse_decimal_list(d)?;
    if list.is_empty() {
        return Err(super::err("需要有效的数值输入"));
    }
    let n = BigDecimal::from(list.len() as u64);
    let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
    number::div(&s, &n).map(Value::number).map_err(super::err)
}

/// 内置函数「mean」实现。
pub(crate) fn mean(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let list = parse_decimal_list(d)?;
    if list.is_empty() {
        return Err(super::err("需要有效的数值输入"));
    }
    let n = BigDecimal::from(list.len() as u64);
    let s = list.into_iter().fold(BigDecimal::from(0), |acc, v| acc + v);
    number::div(&s, &n).map(Value::number).map_err(super::err)
}

/// 内置函数「中位数」实现。
pub(crate) fn median_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「median」实现。
pub(crate) fn median(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「方差」实现。
pub(crate) fn variance_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「variance」实现。
pub(crate) fn variance(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「标准差」实现。
pub(crate) fn stddev_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「stddev」实现。
pub(crate) fn stddev(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「净现值」实现。
pub(crate) fn npv_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let rate = d.inputs.decimal_checked(1).map_err(super::err)?;
    let flows = parse_flow_list(d, 2)?;
    npv_at(&rate, &flows)
        .map(Value::number)
        .map_err(super::err)
}

/// 内置函数「NPV」实现。
pub(crate) fn NPV(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let rate = d.inputs.decimal_checked(1).map_err(super::err)?;
    let flows = parse_flow_list(d, 2)?;
    npv_at(&rate, &flows)
        .map(Value::number)
        .map_err(super::err)
}

/// 内置函数「内部收益率」实现。
pub(crate) fn irr_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let cashflows = parse_decimal_list(d)?;
    irr_at(&cashflows).map(Value::number).map_err(super::err)
}

/// 内置函数「IRR」实现。
pub(crate) fn IRR(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let cashflows = parse_decimal_list(d)?;
    irr_at(&cashflows).map(Value::number).map_err(super::err)
}

/// 内置函数「复数加」实现。
pub(crate) fn complex_add(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let (a, b) = complex_args(d)?;
    Ok(Value::Str(format_complex(a.0 + b.0, a.1 + b.1)))
}

/// 内置函数「复数减」实现。
pub(crate) fn complex_sub(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let (a, b) = complex_args(d)?;
    Ok(Value::Str(format_complex(a.0 - b.0, a.1 - b.1)))
}

/// 内置函数「复数乘」实现。
pub(crate) fn complex_mul(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let (a, b) = complex_args(d)?;
    Ok(Value::Str(format_complex(
        a.0 * b.0 - a.1 * b.1,
        a.0 * b.1 + a.1 * b.0,
    )))
}

/// 内置函数「复数除」实现。
pub(crate) fn complex_div(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let (a, b) = complex_args(d)?;
    let den = b.0 * b.0 + b.1 * b.1;
    Ok(Value::Str(format_complex(
        (a.0 * b.0 + a.1 * b.1) / den,
        (a.1 * b.0 - a.0 * b.1) / den,
    )))
}

/// 内置函数「复数模」实现。
pub(crate) fn complex_abs(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    finite_value(d.inputs.float_checked(1).map_err(super::err)?.hypot(d.inputs.float_checked(2).map_err(super::err)?))
}

/// 内置函数「复数共轭」实现。
pub(crate) fn complex_conj(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(format_complex(
        d.inputs.float_checked(1).map_err(super::err)?,
        -d.inputs.float_checked(2).map_err(super::err)?,
    )))
}

/// 内置函数「矩阵加」实现。
pub(crate) fn matrix_add(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「矩阵减」实现。
pub(crate) fn matrix_sub(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「矩阵乘」实现。
pub(crate) fn matrix_mul(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「矩阵转置」实现。
pub(crate) fn matrix_transpose(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「矩阵行列式」实现。
pub(crate) fn matrix_det(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = match matrix_arg(d, 1) {
        Some(m) => m,
        None => return Err(super::err("矩阵参数无效")),
    };
    let n = m_rows(&a);
    if n == 0 || m_cols(&a) != n {
        return Err(super::err("需要有效的数值输入"));
    }
    Ok(Value::number(determinant(&a)))
}

/// 内置函数「矩阵逆」实现。
pub(crate) fn matrix_inv(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
        for slot in &mut aug[i] {
            *slot = number::div(slot, &div).map_err(super::err)?;
        }
        let row_i = aug[i].clone();
        for (j, row_j) in aug.iter_mut().enumerate() {
            if j == i {
                continue;
            }
            let f = row_j[i].clone();
            if f.is_zero() {
                continue;
            }
            for k in 0..(2 * n) {
                row_j[k] = &row_j[k] - &f * &row_i[k];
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
}
