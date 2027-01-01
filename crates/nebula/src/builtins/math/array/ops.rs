use crate::base::error::Result;
use crate::runtime::core::value::Value;

use super::super::err;
use super::{arg_float, arg_text, array_arg, axis_arg, binary, reduce_fold, unary, Nd};

/// 内置函数「数组加」实现。
pub(crate) fn array_add(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| x + y)?.into_value())
}

/// 内置函数「数组减」实现。
pub(crate) fn array_sub(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| x - y)?.into_value())
}

/// 内置函数「数组乘」实现。
pub(crate) fn array_mul(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| x * y)?.into_value())
}

/// 内置函数「数组除」实现。
pub(crate) fn array_div(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| x / y)?.into_value())
}

/// 内置函数「数组整除」实现。
pub(crate) fn array_floor_div(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| (x / y).floor())?.into_value())
}

/// 内置函数「数组取余」实现。
pub(crate) fn array_rem(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        x - y * (x / y).floor()
    })?
    .into_value())
}

/// 内置函数「数组幂」实现。
pub(crate) fn array_pow(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| x.powf(y))?.into_value())
}

/// 内置函数「数组取负」实现。
pub(crate) fn array_neg(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, |x| -x).into_value())
}

/// 内置函数「数组绝对值」实现。
pub(crate) fn array_abs(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::abs).into_value())
}

/// 内置函数「数组平方根」实现。
pub(crate) fn array_sqrt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::sqrt).into_value())
}

/// 内置函数「数组平方」实现。
pub(crate) fn array_square(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, |x| x * x).into_value())
}

/// 内置函数「数组指数」实现。
pub(crate) fn array_exp(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::exp).into_value())
}

/// 内置函数「数组自然对数」实现。
pub(crate) fn array_ln(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::ln).into_value())
}

/// 内置函数「数组对数」实现。
pub(crate) fn array_log(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if d.inputs.len() >= 2 {
        let base = arg_float(d, 2, "底数")?;
        Ok(unary(&a, |x| x.log(base)).into_value())
    } else {
        Ok(unary(&a, f64::ln).into_value())
    }
}

/// 内置函数「数组正弦」实现。
pub(crate) fn array_sin(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::sin).into_value())
}

/// 内置函数「数组余弦」实现。
pub(crate) fn array_cos(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::cos).into_value())
}

/// 内置函数「数组正切」实现。
pub(crate) fn array_tan(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::tan).into_value())
}

/// 内置函数「数组反正弦」实现。
pub(crate) fn array_arcsin(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::asin).into_value())
}

/// 内置函数「数组反余弦」实现。
pub(crate) fn array_arccos(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::acos).into_value())
}

/// 内置函数「数组反正切」实现。
pub(crate) fn array_arctan(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::atan).into_value())
}

/// 内置函数「数组双曲正弦」实现。
pub(crate) fn array_sinh(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::sinh).into_value())
}

/// 内置函数「数组双曲余弦」实现。
pub(crate) fn array_cosh(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::cosh).into_value())
}

/// 内置函数「数组双曲正切」实现。
pub(crate) fn array_tanh(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::tanh).into_value())
}

/// 内置函数「数组向下取整」实现。
pub(crate) fn array_floor(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::floor).into_value())
}

/// 内置函数「数组向上取整」实现。
pub(crate) fn array_ceil(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::ceil).into_value())
}

/// 内置函数「数组四舍五入」实现。
pub(crate) fn array_round(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::round).into_value())
}

/// 内置函数「数组取整」实现。
pub(crate) fn array_trunc(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, f64::trunc).into_value())
}

/// 内置函数「数组符号」实现。
pub(crate) fn array_sign(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, |x| {
        if x > 0.0 {
            1.0
        } else if x < 0.0 {
            -1.0
        } else {
            x
        }
    })
    .into_value())
}

/// 内置函数「数组裁剪」实现。
pub(crate) fn array_clip(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let lo = arg_float(d, 2, "最小值")?;
    let hi = arg_float(d, 3, "最大值")?;
    Ok(unary(&a, |x| x.max(lo).min(hi)).into_value())
}

/// 内置函数「数组大于」实现。
pub(crate) fn array_gt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| bool_num(x > y))?.into_value())
}

/// 内置函数「数组小于」实现。
pub(crate) fn array_lt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| bool_num(x < y))?.into_value())
}

/// 内置函数「数组大于等于」实现。
pub(crate) fn array_ge(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num(x >= y)
    })?
    .into_value())
}

/// 内置函数「数组小于等于」实现。
pub(crate) fn array_le(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num(x <= y)
    })?
    .into_value())
}

/// 内置函数「数组等于」实现。
pub(crate) fn array_eq(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num(x == y)
    })?
    .into_value())
}

/// 内置函数「数组不等于」实现。
pub(crate) fn array_ne(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num(x != y)
    })?
    .into_value())
}

/// 内置函数「数组近似相等」实现。
pub(crate) fn array_isclose(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let atol = if d.inputs.len() >= 3 {
        arg_float(d, 3, "绝对容差")?
    } else {
        1e-8
    };
    let rtol = if d.inputs.len() >= 4 {
        arg_float(d, 4, "相对容差")?
    } else {
        1e-5
    };
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num((x - y).abs() <= atol + rtol * y.abs())
    })?
    .into_value())
}

/// 内置函数「数组逻辑与」实现。
pub(crate) fn array_logical_and(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num(x != 0.0 && y != 0.0)
    })?
    .into_value())
}

/// 内置函数「数组逻辑或」实现。
pub(crate) fn array_logical_or(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num(x != 0.0 || y != 0.0)
    })?
    .into_value())
}

/// 内置函数「数组逻辑异或」实现。
pub(crate) fn array_logical_xor(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        bool_num((x != 0.0) != (y != 0.0))
    })?
    .into_value())
}

/// 内置函数「数组逻辑非」实现。
pub(crate) fn array_logical_not(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(unary(&array_arg(d, 1)?, |x| bool_num(x == 0.0)).into_value())
}

/// 内置函数「数组逐元素最大」实现。
pub(crate) fn array_maximum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        if x.is_nan() || y.is_nan() {
            f64::NAN
        } else if x > y {
            x
        } else {
            y
        }
    })?
    .into_value())
}

/// 内置函数「数组逐元素最小」实现。
pub(crate) fn array_minimum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(binary(&array_arg(d, 1)?, &array_arg(d, 2)?, |x, y| {
        if x.is_nan() || y.is_nan() {
            f64::NAN
        } else if x < y {
            x
        } else {
            y
        }
    })?
    .into_value())
}

/// 内置函数「数组求和」实现。
pub(crate) fn array_sum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(reduce_fold(&a, ax, 0.0, |x, y| x + y).into_value())
}

/// 内置函数「数组乘积」实现。
pub(crate) fn array_prod(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(reduce_fold(&a, ax, 1.0, |x, y| x * y).into_value())
}

/// 内置函数「数组平均值」实现。
pub(crate) fn array_mean(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    let n = match ax {
        None => a.size(),
        Some(x) => a.shape[x],
    };
    let mut s = reduce_fold(&a, ax, 0.0, |x, y| x + y);
    if n == 0 {
        s.data.fill(f64::NAN);
    } else {
        for v in &mut s.data {
            *v /= n as f64;
        }
    }
    Ok(s.into_value())
}

/// 内置函数「数组最大值」实现。
pub(crate) fn array_max(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(reduce_extreme(&a, ax, true).into_value())
}

/// 内置函数「数组最小值」实现。
pub(crate) fn array_min(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(reduce_extreme(&a, ax, false).into_value())
}

/// 内置函数「数组最大值下标」实现。
pub(crate) fn array_argmax(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    arg_extreme(&a, ax, true)
}

/// 内置函数「数组最小值下标」实现。
pub(crate) fn array_argmin(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    arg_extreme(&a, ax, false)
}

/// 内置函数「数组极差」实现。
pub(crate) fn array_ptp(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    let hi = reduce_extreme(&a, ax, true);
    let lo = reduce_extreme(&a, ax, false);
    Ok(binary(&hi, &lo, |x, y| x - y)?.into_value())
}

/// 内置函数「数组全部」实现。
pub(crate) fn array_all(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    let r = reduce_fold(
        &a,
        ax,
        1.0,
        |acc, x| {
            if acc != 0.0 && x != 0.0 {
                1.0
            } else {
                0.0
            }
        },
    );
    Ok(reduce_bool_value(r))
}

/// 内置函数「数组任意」实现。
pub(crate) fn array_any(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    let r = reduce_fold(
        &a,
        ax,
        0.0,
        |acc, x| {
            if acc != 0.0 || x != 0.0 {
                1.0
            } else {
                0.0
            }
        },
    );
    Ok(reduce_bool_value(r))
}

/// 内置函数「数组累计和」实现。
pub(crate) fn array_cumsum(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(cumulative(&a, ax, false)?.into_value())
}

/// 内置函数「数组累计乘积」实现。
pub(crate) fn array_cumprod(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(cumulative(&a, ax, true)?.into_value())
}

/// 内置函数「数组范数」实现。
pub(crate) fn array_norm(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let p = if d.inputs.len() >= 2 {
        let s = arg_text(d, 2);
        let t = s.trim().to_lowercase();
        if t.is_empty() {
            2.0
        } else if t == "inf" || t == "∞" || t == "无穷" {
            f64::INFINITY
        } else if t == "-inf" || t == "-∞" || t == "负无穷" {
            f64::NEG_INFINITY
        } else {
            t.parse::<f64>()
                .map_err(|_| err(format!("阶不是数字：{s}")))?
        }
    } else {
        2.0
    };
    let ax = axis_arg(d, 3, a.ndim())?;
    if p < 0.0 && p != f64::NEG_INFINITY {
        return Err(err("范数阶不能为负数"));
    }
    let r = if p == f64::INFINITY {
        reduce_fold(&unary(&a, f64::abs), ax, f64::NEG_INFINITY, |acc, x| {
            if x > acc {
                x
            } else {
                acc
            }
        })
    } else if p == f64::NEG_INFINITY {
        reduce_fold(&unary(&a, f64::abs), ax, f64::INFINITY, |acc, x| {
            if x < acc {
                x
            } else {
                acc
            }
        })
    } else if p == 0.0 {
        reduce_fold(&a, ax, 0.0, |acc, x| if x != 0.0 { acc + 1.0 } else { acc })
    } else if p == 1.0 {
        reduce_fold(&unary(&a, f64::abs), ax, 0.0, |acc, x| acc + x)
    } else {
        let s = reduce_fold(&unary(&a, |x| x.abs().powf(p)), ax, 0.0, |acc, x| acc + x);
        unary(&s, |x| x.powf(1.0 / p))
    };
    Ok(r.into_value())
}

fn bool_num(b: bool) -> f64 {
    if b {
        1.0
    } else {
        0.0
    }
}

fn reduce_bool_value(r: Nd) -> Value {
    if r.is_scalar() {
        Value::Bool(r.data[0] != 0.0)
    } else {
        r.into_value()
    }
}

/// 极值归约：空轴结果为 NaN，NaN 传播。
fn reduce_extreme(a: &Nd, ax: Option<usize>, want_max: bool) -> Nd {
    let n = match ax {
        None => a.size(),
        Some(x) => a.shape[x],
    };
    let init = if want_max {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    };
    let mut r = reduce_fold(a, ax, init, |acc, x| {
        if acc.is_nan() || x.is_nan() {
            f64::NAN
        } else if (want_max && x > acc) || (!want_max && x < acc) {
            x
        } else {
            acc
        }
    });
    if n == 0 {
        r.data.fill(f64::NAN);
    }
    r
}

/// 极值下标：无轴返回扁平下标，有轴返回去掉该轴的结果数组。
fn arg_extreme(a: &Nd, ax: Option<usize>, want_max: bool) -> Result<Value> {
    match ax {
        None => {
            if a.size() == 0 {
                return Ok(Value::number((-1) as f64));
            }
            let mut best = 0usize;
            for i in 1..a.size() {
                let v = a.data[i];
                let b = a.data[best];
                if !b.is_nan() && (v.is_nan() || (want_max && v > b) || (!want_max && v < b)) {
                    best = i;
                }
            }
            Ok(Value::number((best as i64) as f64))
        }
        Some(ax) => {
            if a.ndim() == 0 {
                return Err(err("标量没有轴"));
            }
            let lanes = super::lane_count(&a.shape, ax);
            let dim = a.shape[ax];
            let mut idx = vec![0usize; lanes];
            let mut best = vec![f64::NAN; lanes];
            let mut found = vec![false; lanes];
            for lane in 0..lanes {
                for k in 0..dim {
                    let v = a.data[super::lane_index(&a.shape, ax, lane, k)];
                    if !found[lane] {
                        found[lane] = true;
                        best[lane] = v;
                        idx[lane] = k;
                        continue;
                    }
                    if !best[lane].is_nan()
                        && (v.is_nan()
                            || (want_max && v > best[lane])
                            || (!want_max && v < best[lane]))
                    {
                        best[lane] = v;
                        idx[lane] = k;
                    }
                }
                if !found[lane] {
                    idx[lane] = 0;
                }
            }
            let mut shape = a.shape.clone();
            shape.remove(ax);
            let data: Vec<f64> = idx.iter().map(|&i| i as f64).collect();
            Ok(Nd::new(shape, data)?.into_value())
        }
    }
}

/// 累计和 / 累计乘积：无轴时按扁平顺序，有轴时沿轴。
fn cumulative(a: &Nd, ax: Option<usize>, prod: bool) -> Result<Nd> {
    match ax {
        None => {
            let mut data = Vec::with_capacity(a.size());
            let mut acc = if prod { 1.0 } else { 0.0 };
            for &v in &a.data {
                acc = if prod { acc * v } else { acc + v };
                data.push(acc);
            }
            let n = data.len();
            Ok(Nd::new(vec![n], data)?)
        }
        Some(ax) => {
            if a.ndim() == 0 {
                return Err(err("标量没有轴"));
            }
            let mut data = vec![0.0; a.size()];
            let lanes = super::lane_count(&a.shape, ax);
            for lane in 0..lanes {
                let mut acc = if prod { 1.0 } else { 0.0 };
                for k in 0..a.shape[ax] {
                    let i = super::lane_index(&a.shape, ax, lane, k);
                    acc = if prod {
                        acc * a.data[i]
                    } else {
                        acc + a.data[i]
                    };
                    data[i] = acc;
                }
            }
            Ok(Nd::new(a.shape.clone(), data)?)
        }
    }
}
