use rand::Rng;

use crate::base::error::Result;
use crate::runtime::core::value::Value;

use super::super::err;
use super::{
    arg_bool, arg_float, arg_int, arg_text, array_arg, axis_arg, binary, expand_axis, lane_count,
    lane_index, reduce_fold, Nd,
};

/// 内置函数「数组中位数」实现。
pub(crate) fn array_median(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(quantile_axis(&a, ax, 0.5)?.into_value())
}

/// 内置函数「数组分位数」实现。
pub(crate) fn array_quantile(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let q = arg_float(d, 2, "分位")?;
    if !(0.0..=1.0).contains(&q) {
        return Err(err("分位必须在 0~1 之间"));
    }
    let ax = axis_arg(d, 3, a.ndim())?;
    Ok(quantile_axis(&a, ax, q)?.into_value())
}

/// 内置函数「数组方差」实现。
pub(crate) fn array_var(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    let ddof = optional_float(d, 3)?.unwrap_or(0.0);
    Ok(variance(&a, ax, ddof)?.into_value())
}

/// 内置函数「数组标准差」实现。
pub(crate) fn array_std(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    let ddof = optional_float(d, 3)?.unwrap_or(0.0);
    let v = variance(&a, ax, ddof)?;
    Ok(super::unary(&v, f64::sqrt).into_value())
}

/// 内置函数「数组协方差」实现。
pub(crate) fn array_cov(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ddof = optional_float(d, 2)?.unwrap_or(1.0);
    Ok(covariance(&a, ddof, false)?.into_value())
}

/// 内置函数「数组相关系数」实现。
pub(crate) fn array_corrcoef(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    Ok(covariance(&a, 1.0, true)?.into_value())
}

/// 内置函数「数组直方图」实现。
pub(crate) fn array_histogram(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let bins = arg_int(d, 2, "箱数")?;
    histogram(&a, bins, optional_float(d, 3)?, optional_float(d, 4)?)
}

/// 内置函数「数组随机」实现。
pub(crate) fn array_random(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let shape = super::shape_args(d, 1)?;
    Ok(random_uniform(&shape, 0.0, 1.0)?.into_value())
}

/// 内置函数「数组随机均匀」实现。
pub(crate) fn array_random_uniform(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let lo = arg_float(d, 1, "下界")?;
    let hi = arg_float(d, 2, "上界")?;
    let shape = super::shape_args(d, 3)?;
    Ok(random_uniform(&shape, lo, hi)?.into_value())
}

/// 内置函数「数组随机正态」实现。
pub(crate) fn array_random_normal(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let mean = arg_float(d, 1, "均值")?;
    let std = arg_float(d, 2, "标准差")?;
    if std < 0.0 {
        return Err(err("标准差不能为负"));
    }
    let shape = super::shape_args(d, 3)?;
    Ok(random_normal(&shape, mean, std)?.into_value())
}

/// 内置函数「数组随机整数」实现。
pub(crate) fn array_random_int(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let lo = arg_int(d, 1, "下界")?;
    let hi = arg_int(d, 2, "上界")?;
    if hi <= lo {
        return Err(err("上界必须大于下界"));
    }
    let shape = super::shape_args(d, 3)?;
    Ok(random_int(&shape, lo, hi)?.into_value())
}

/// 内置函数「数组随机选择」实现。
pub(crate) fn array_random_choice(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let count = arg_int(d, 2, "个数")?;
    let replace = if d.inputs.len() >= 3 {
        arg_bool(d, 3)
    } else {
        true
    };
    Ok(random_choice(&a, count, replace)?.into_value())
}

/// 内置函数「数组打乱」实现。
pub(crate) fn array_shuffle(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() == 0 {
        return Err(err("标量无法打乱"));
    }
    let n = a.shape[0];
    let mut idx: Vec<usize> = (0..n).collect();
    let mut rng = rand::thread_rng();
    for i in (1..n).rev() {
        let j = rng.gen_range(0..=i);
        idx.swap(i, j);
    }
    Ok(super::take_axis(&a, 0, &idx)?.into_value())
}

/// 读取可选浮点参数（缺省 / 空串 → None）。
fn optional_float(d: &crate::runtime::core::inputs::DicInputs, i: usize) -> Result<Option<f64>> {
    if d.inputs.len() < i {
        return Ok(None);
    }
    let s = arg_text(d, i);
    let t = s.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<f64>()
        .map(Some)
        .map_err(|_| err(format!("参数不是数字：{s}")))
}

/// 分位数（线性插值）：ax=None 归约全部，否则沿轴。
fn quantile_axis(a: &Nd, ax: Option<usize>, q: f64) -> Result<Nd> {
    match ax {
        None => {
            let mut v = a.data.clone();
            v.sort_by(f64::total_cmp);
            Ok(Nd::scalar(quantile_sorted(&v, q)))
        }
        Some(ax) => {
            if a.ndim() == 0 {
                return Err(err("标量没有轴"));
            }
            let dim = a.shape[ax];
            let lanes = lane_count(&a.shape, ax);
            let mut out = vec![0.0; lanes];
            let mut buf = Vec::with_capacity(dim);
            for lane in 0..lanes {
                buf.clear();
                for k in 0..dim {
                    buf.push(a.data[lane_index(&a.shape, ax, lane, k)]);
                }
                buf.sort_by(f64::total_cmp);
                out[lane] = quantile_sorted(&buf, q);
            }
            let mut shape = a.shape.clone();
            shape.remove(ax);
            Nd::new(shape, out)
        }
    }
}

fn quantile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn nan_result(a: &Nd, ax: Option<usize>) -> Nd {
    match ax {
        None => Nd::scalar(f64::NAN),
        Some(ax) => {
            let mut shape = a.shape.clone();
            shape.remove(ax);
            let len = shape.iter().product::<usize>();
            Nd {
                shape,
                data: vec![f64::NAN; len],
            }
        }
    }
}

/// 方差：ddof 为自由度修正（总体 0 / 样本 1）。
fn variance(a: &Nd, ax: Option<usize>, ddof: f64) -> Result<Nd> {
    let n = match ax {
        None => a.size(),
        Some(x) => a.shape[x],
    };
    let denom = n as f64 - ddof;
    if n == 0 || denom <= 0.0 {
        return Ok(nan_result(a, ax));
    }
    let mut mean = reduce_fold(a, ax, 0.0, |x, y| x + y);
    for v in &mut mean.data {
        *v /= n as f64;
    }
    let dev = match ax {
        None => binary(a, &mean, |x, m| (x - m) * (x - m))?,
        Some(ax) => {
            let m = expand_axis(&mean, ax, &a.shape)?;
            binary(a, &m, |x, m| (x - m) * (x - m))?
        }
    };
    let mut ss = reduce_fold(&dev, ax, 0.0, |x, y| x + y);
    for v in &mut ss.data {
        *v /= denom;
    }
    Ok(ss)
}

/// 协方差 / 相关系数：二维输入按行观测，一维输入按单变量处理。
fn covariance(a: &Nd, ddof: f64, corr: bool) -> Result<Nd> {
    let (m, n) = match a.ndim() {
        1 => (a.shape[0], 1),
        2 => (a.shape[0], a.shape[1]),
        _ => return Err(err("协方差仅支持一维或二维数组")),
    };
    let denom = m as f64 - ddof;
    if m == 0 || denom <= 0.0 {
        return Ok(Nd::scalar(f64::NAN));
    }
    let mut means = vec![0.0; n];
    for i in 0..m {
        for j in 0..n {
            means[j] += a.data[i * n + j];
        }
    }
    for v in &mut means {
        *v /= m as f64;
    }
    let mut cov = vec![0.0; n * n];
    for i in 0..m {
        for p in 0..n {
            let xp = a.data[i * n + p] - means[p];
            for q in 0..n {
                let xq = a.data[i * n + q] - means[q];
                cov[p * n + q] += xp * xq;
            }
        }
    }
    for v in &mut cov {
        *v /= denom;
    }
    if corr {
        let mut sd = vec![0.0; n];
        for j in 0..n {
            sd[j] = cov[j * n + j].max(0.0).sqrt();
        }
        for p in 0..n {
            for q in 0..n {
                let d = sd[p] * sd[q];
                cov[p * n + q] = if d == 0.0 {
                    f64::NAN
                } else {
                    cov[p * n + q] / d
                };
            }
        }
    }
    Nd::new(vec![n, n], cov)
}

/// 直方图：返回 {"计数":[...],"边界":[...]}。
fn histogram(a: &Nd, bins: i64, lo: Option<f64>, hi: Option<f64>) -> Result<Value> {
    if bins <= 0 {
        return Err(err("箱数必须大于 0"));
    }
    let bins = bins as usize;
    let mut vals: Vec<f64> = a.data.iter().copied().filter(|v| v.is_finite()).collect();
    if vals.is_empty() {
        return Err(err("数组中没有可用数值"));
    }
    let mut lo = lo.unwrap_or_else(|| vals.iter().copied().fold(f64::INFINITY, f64::min));
    let mut hi = hi.unwrap_or_else(|| vals.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    if lo > hi {
        std::mem::swap(&mut lo, &mut hi);
    }
    if lo == hi {
        lo -= 0.5;
        hi += 0.5;
    }
    let width = hi - lo;
    let mut counts = vec![0.0; bins];
    for v in vals.drain(..) {
        if v < lo || v > hi {
            continue;
        }
        let raw = (v - lo) / width * bins as f64;
        let mut idx = if raw.is_finite() {
            raw.floor() as i64
        } else {
            0
        };
        if idx < 0 {
            idx = 0;
        }
        if idx as usize >= bins {
            idx = bins as i64 - 1;
        }
        counts[idx as usize] += 1.0;
    }
    let edges: Vec<f64> = (0..=bins)
        .map(|i| lo + width * i as f64 / bins as f64)
        .collect();
    let counts_json = Nd::new(vec![bins], counts)?.to_json();
    let edges_json = Nd::new(vec![bins + 1], edges)?.to_json();
    Ok(Value::Str(format!(
        "{{\"计数\":{},\"边界\":{}}}",
        counts_json, edges_json
    )))
}

fn random_uniform(shape: &[usize], lo: f64, hi: f64) -> Result<Nd> {
    let n = super::shape_len(shape)?;
    let mut rng = rand::thread_rng();
    let mut data = Vec::with_capacity(n);
    for _ in 0..n {
        data.push(lo + (hi - lo) * rng.gen::<f64>());
    }
    Nd::new(shape.to_vec(), data)
}

fn random_normal(shape: &[usize], mean: f64, std: f64) -> Result<Nd> {
    let n = super::shape_len(shape)?;
    let mut rng = rand::thread_rng();
    let mut data = Vec::with_capacity(n);
    let mut spare: Option<f64> = None;
    for _ in 0..n {
        let z = match spare.take() {
            Some(z) => z,
            None => {
                let u1 = rng.gen::<f64>().max(f64::MIN_POSITIVE);
                let u2 = rng.gen::<f64>();
                let r = (-2.0 * u1.ln()).sqrt();
                let a = 2.0 * std::f64::consts::PI * u2;
                spare = Some(r * a.sin());
                r * a.cos()
            }
        };
        data.push(mean + std * z);
    }
    Nd::new(shape.to_vec(), data)
}

fn random_int(shape: &[usize], lo: i64, hi: i64) -> Result<Nd> {
    let n = super::shape_len(shape)?;
    let mut rng = rand::thread_rng();
    let mut data = Vec::with_capacity(n);
    for _ in 0..n {
        data.push(rng.gen_range(lo..hi) as f64);
    }
    Nd::new(shape.to_vec(), data)
}

fn random_choice(a: &Nd, count: i64, replace: bool) -> Result<Nd> {
    if count < 0 {
        return Err(err("个数不能为负"));
    }
    let count = count as usize;
    if a.size() == 0 {
        return Err(err("源数组为空"));
    }
    let mut rng = rand::thread_rng();
    let mut data = Vec::with_capacity(count);
    if replace {
        for _ in 0..count {
            let i = rng.gen_range(0..a.size());
            data.push(a.data[i]);
        }
    } else {
        if count > a.size() {
            return Err(err("不放回抽样时，个数不能超过数组元素数"));
        }
        let mut idx: Vec<usize> = (0..a.size()).collect();
        for i in 0..count {
            let j = rng.gen_range(i..idx.len());
            idx.swap(i, j);
            data.push(a.data[idx[i]]);
        }
    }
    Nd::new(vec![count], data)
}
