use crate::base::error::Result;
use crate::runtime::core::value::Value;

use super::super::err;
use super::{
    arg_bool, arg_float, arg_int, arg_text, array_arg, axis_arg, concat_axis, flip_axis,
    lane_count, lane_index, num_text, shape_args, shape_args_signed, shape_text, slice_indices,
    take_axis, Nd,
};

/// 内置函数「数组」实现。
pub(crate) fn array_new(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let v = d
        .inputs
        .get(1)
        .ok_or_else(|| err("缺少数组参数（应为 JSON 数组文本）"))?;
    Ok(Nd::from_value(v)?.into_value())
}

/// 内置函数「数组解析」实现。
pub(crate) fn array_parse(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let v = d
        .inputs
        .get(1)
        .ok_or_else(|| err("缺少数组参数（应为 JSON 数组文本）"))?;
    Ok(Nd::from_value(v)?.into_value())
}

/// 内置函数「数组全零」实现。
pub(crate) fn array_zeros(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let shape = shape_args(d, 1)?;
    Ok(Nd::zeros(&shape)?.into_value())
}

/// 内置函数「数组全一」实现。
pub(crate) fn array_ones(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let shape = shape_args(d, 1)?;
    Ok(Nd::ones(&shape)?.into_value())
}

/// 内置函数「数组填充」实现。
pub(crate) fn array_fill(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let v = arg_float(d, 1, "填充值")?;
    let shape = shape_args(d, 2)?;
    Ok(Nd::full(&shape, v)?.into_value())
}

/// 内置函数「数组等差」实现。
pub(crate) fn array_arange(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let start = arg_float(d, 1, "起点")?;
    let end = arg_float(d, 2, "终点")?;
    let step = if d.inputs.len() >= 3 {
        arg_float(d, 3, "步长")?
    } else {
        1.0
    };
    if !step.is_finite() || step == 0.0 {
        return Err(err("步长必须是非零有限数"));
    }
    let count = ((end - start) / step).ceil();
    if !count.is_finite() || count > super::MAX_ELEMS as f64 {
        return Err(err("数组元素过多"));
    }
    let n = if count <= 0.0 { 0 } else { count as usize };
    crate::security::limits::check_array_elements(n).map_err(err)?;
    let data: Vec<f64> = (0..n).map(|i| start + step * i as f64).collect();
    Ok(Nd::new(vec![n], data)?.into_value())
}

/// 内置函数「数组等分」实现。
pub(crate) fn array_split_equal(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let start = arg_float(d, 1, "起点")?;
    let end = arg_float(d, 2, "终点")?;
    let n = arg_int(d, 3, "个数")?;
    if n <= 0 {
        return Err(err("个数必须大于 0"));
    }
    if n > super::MAX_ELEMS as i64 {
        return Err(err("数组元素过多"));
    }
    let n = n as usize;
    crate::security::limits::check_array_elements(n).map_err(err)?;
    let data: Vec<f64> = if n == 1 {
        vec![start]
    } else {
        let step = (end - start) / (n - 1) as f64;
        (0..n).map(|i| start + step * i as f64).collect()
    };
    Ok(Nd::new(vec![n], data)?.into_value())
}

/// 内置函数「数组单位阵」实现。
pub(crate) fn array_identity(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let rows = arg_int(d, 1, "行数")?;
    let cols = if d.inputs.len() >= 2 {
        arg_int(d, 2, "列数")?
    } else {
        rows
    };
    if rows < 0 || cols < 0 {
        return Err(err("行数 / 列数不能为负"));
    }
    let (r, c) = (rows as usize, cols as usize);
    let total = r
        .checked_mul(c)
        .filter(|&n| n <= super::MAX_ELEMS)
        .ok_or_else(|| err("数组元素过多"))?;
    crate::security::limits::check_array_elements(total).map_err(err)?;
    let mut data = vec![0.0; total];
    for i in 0..r.min(c) {
        data[i * c + i] = 1.0;
    }
    Ok(Nd::new(vec![r, c], data)?.into_value())
}

/// 内置函数「数组对角」实现。
pub(crate) fn array_diag(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    match a.ndim() {
        1 => {
            let n = a.shape[0];
            let total = n
                .checked_mul(n)
                .filter(|&v| v <= super::MAX_ELEMS)
                .ok_or_else(|| err("数组元素过多"))?;
            crate::security::limits::check_array_elements(total).map_err(err)?;
            let mut data = vec![0.0; total];
            for i in 0..n {
                data[i * n + i] = a.data[i];
            }
            Ok(Nd::new(vec![n, n], data)?.into_value())
        }
        2 => {
            let n = a.shape[0].min(a.shape[1]);
            let mut data = Vec::with_capacity(n);
            for i in 0..n {
                data.push(a.data[i * a.shape[1] + i]);
            }
            Ok(Nd::new(vec![n], data)?.into_value())
        }
        _ => Err(err("对角仅支持一维或二维数组")),
    }
}

/// 内置函数「数组形状」实现。
pub(crate) fn array_shape(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(shape_text(&array_arg(d, 1)?.shape)))
}

/// 内置函数「数组维度」实现。
pub(crate) fn array_ndim(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number((array_arg(d, 1)?.ndim() as i64) as f64))
}

/// 内置函数「数组元素数」实现。
pub(crate) fn array_size(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number((array_arg(d, 1)?.size() as i64) as f64))
}

/// 内置函数「数组变形」实现。
pub(crate) fn array_reshape(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let dims = shape_args_signed(d, 2)?;
    if dims.is_empty() {
        return Err(err("缺少目标形状"));
    }
    let shape = super::resolve_shape(a.size(), &dims)?;
    Ok(Nd::new(shape, a.data)?.into_value())
}

/// 内置函数「数组展平」实现。
pub(crate) fn array_flatten(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let n = a.size();
    Ok(Nd::new(vec![n], a.data)?.into_value())
}

/// 内置函数「数组转置」实现。
pub(crate) fn array_transpose(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ndim = a.ndim();
    if ndim == 0 {
        return Ok(a.into_value());
    }
    let mut axes = Vec::new();
    for i in 2..=d.inputs.len() {
        let s = arg_text(d, i);
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        let raw: i64 = t.parse().map_err(|_| err(format!("轴不是整数：{t}")))?;
        let v = if raw < 0 { raw + ndim as i64 } else { raw };
        if v < 0 || v >= ndim as i64 {
            return Err(err(format!("轴 {raw} 超出范围（数组维度 {ndim}）")));
        }
        if axes.contains(&(v as usize)) {
            return Err(err("轴重复"));
        }
        axes.push(v as usize);
    }
    if axes.is_empty() {
        axes = (0..ndim).rev().collect();
    } else if axes.len() != ndim {
        return Err(err(format!("需要 {ndim} 个轴，实际 {}", axes.len())));
    }
    Ok(super::transpose(&a, &axes).into_value())
}

/// 内置函数「数组拼接」实现。
pub(crate) fn array_concat(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let mut arrs = Vec::new();
    for i in 1..=d.inputs.len() {
        arrs.push(array_arg(d, i)?);
    }
    Ok(concat_axis(&arrs, 0)?.into_value())
}

/// 内置函数「数组按轴拼接」实现。
pub(crate) fn array_concat_axis(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let arrs_all: Vec<Nd> = (2..=d.inputs.len())
        .map(|i| array_arg(d, i))
        .collect::<Result<Vec<_>>>()?;
    let Some(first) = arrs_all.first() else {
        return Err(err("缺少数组参数"));
    };
    let axis = axis_arg(d, 1, first.ndim())?.ok_or_else(|| err("缺少轴参数"))?;
    Ok(concat_axis(&arrs_all, axis)?.into_value())
}

/// 内置函数「数组堆叠」实现。
pub(crate) fn array_stack(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let arrs: Vec<Nd> = (1..=d.inputs.len())
        .map(|i| array_arg(d, i))
        .collect::<Result<Vec<_>>>()?;
    let Some(first) = arrs.first() else {
        return Err(err("缺少数组参数"));
    };
    for a in &arrs {
        if a.shape != first.shape {
            return Err(err("堆叠要求所有数组形状一致"));
        }
    }
    let mut shape = vec![arrs.len()];
    shape.extend(first.shape.clone());
    let mut data = Vec::new();
    for a in &arrs {
        data.extend_from_slice(&a.data);
    }
    Ok(Nd::new(shape, data)?.into_value())
}

/// 内置函数「数组拆分」实现。
pub(crate) fn array_split(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let parts = arg_int(d, 2, "份数")?;
    if parts <= 0 {
        return Err(err("份数必须大于 0"));
    }
    let axis = axis_arg(d, 3, a.ndim())?.unwrap_or(0);
    if a.ndim() == 0 {
        return Err(err("标量无法拆分"));
    }
    let dim = a.shape[axis];
    let parts = parts as usize;
    if parts == 0 || dim % parts != 0 {
        return Err(err(format!(
            "无法等分：轴长度 {dim} 不能被份数 {parts} 整除"
        )));
    }
    let chunk = dim / parts;
    let mut chunks = Vec::with_capacity(parts);
    for p in 0..parts {
        let idx: Vec<usize> = (p * chunk..(p + 1) * chunk).collect();
        chunks.push(take_axis(&a, axis, &idx)?);
    }
    let mut shape = vec![parts];
    shape.extend(chunks[0].shape.clone());
    let mut data = Vec::new();
    for c in &chunks {
        data.extend_from_slice(&c.data);
    }
    Ok(Nd::new(shape, data)?.into_value())
}

/// 内置函数「数组重复」实现。
pub(crate) fn array_repeat(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let times = arg_int(d, 2, "次数")?;
    if times < 0 {
        return Err(err("次数不能为负"));
    }
    let times = times as usize;
    let axis = axis_arg(d, 3, a.ndim())?;
    match axis {
        None => {
            let total = a
                .size()
                .checked_mul(times)
                .filter(|&n| n <= super::MAX_ELEMS)
                .ok_or_else(|| err("数组元素过多"))?;
            crate::security::limits::check_array_elements(total).map_err(err)?;
            let data: Vec<f64> = a
                .data
                .iter()
                .flat_map(|&v| std::iter::repeat_n(v, times))
                .collect();
            Ok(Nd::new(vec![total], data)?.into_value())
        }
        Some(ax) => {
            if a.ndim() == 0 {
                return Err(err("标量无法按轴重复"));
            }
            let mut out_shape = a.shape.clone();
            out_shape[ax] = out_shape[ax]
                .checked_mul(times)
                .filter(|&v| v <= super::MAX_ELEMS)
                .ok_or_else(|| err("数组元素过多"))?;
            let total = super::shape_len(&out_shape)?;
            let mut data = vec![0.0; total];
            for (oidx, slot) in data.iter_mut().enumerate() {
                let mut oc = super::unravel(oidx, &out_shape);
                oc[ax] /= times.max(1);
                *slot = a.data[super::ravel(&oc, &a.shape)];
            }
            Ok(Nd::new(out_shape, data)?.into_value())
        }
    }
}

/// 内置函数「数组追加」实现。
pub(crate) fn array_append(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let mut v = array_arg(d, 2)?;
    if v.is_scalar() {
        if a.ndim() != 1 {
            return Err(err("多维数组只能追加整行数据"));
        }
        v = Nd::new(vec![1], v.data)?;
    } else if v.ndim() + 1 == a.ndim() {
        let mut shape = vec![1usize];
        shape.extend(v.shape.clone());
        if shape[1..] != a.shape[1..] {
            return Err(err("追加数据的形状与目标不匹配"));
        }
        v = Nd::new(shape, v.data)?;
    } else if v.ndim() != a.ndim() {
        return Err(err("追加数据的维度不匹配"));
    }
    Ok(concat_axis(&[a, v], 0)?.into_value())
}

/// 内置函数「数组删除」实现。
pub(crate) fn array_delete(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let raw = arg_int(d, 2, "索引")?;
    let axis = axis_arg(d, 3, a.ndim())?.unwrap_or(0);
    if a.ndim() == 0 {
        return Err(err("标量没有可删除的元素"));
    }
    let dim = a.shape[axis] as i64;
    let idx = if raw < 0 { raw + dim } else { raw };
    if idx < 0 || idx >= dim {
        return Err(err(format!("索引越界：{raw}（轴长度 {dim}）")));
    }
    let keep: Vec<usize> = (0..dim as usize).filter(|&i| i != idx as usize).collect();
    Ok(take_axis(&a, axis, &keep)?.into_value())
}

/// 内置函数「数组取」实现。
pub(crate) fn array_get(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if d.inputs.len() < 2 {
        return Err(err("缺少索引参数"));
    }
    let st = super::strides(&a.shape);
    let mut off = 0usize;
    let mut consumed = 0usize;
    for i in 2..=d.inputs.len() {
        if consumed >= a.ndim() {
            return Err(err("索引个数超过数组维度"));
        }
        let dim = a.shape[consumed] as i64;
        let raw = arg_int(d, i, "索引")?;
        let idx = if raw < 0 { raw + dim } else { raw };
        if idx < 0 || idx >= dim {
            return Err(err(format!("索引越界：{raw}（该维长度 {dim}）")));
        }
        off += idx as usize * st[consumed];
        consumed += 1;
    }
    let rest = &a.shape[consumed..];
    if rest.is_empty() {
        Ok(super::scalar_value(a.data[off]))
    } else {
        let len: usize = rest.iter().product();
        let data = a.data[off..off + len].to_vec();
        Ok(Nd::new(rest.to_vec(), data)?.into_value())
    }
}

/// 内置函数「数组切片」实现。
pub(crate) fn array_slice(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 1 {
        return Err(err("切片仅支持一维数组"));
    }
    let opt = |i: usize| -> Result<Option<i64>> {
        if d.inputs.len() < i {
            return Ok(None);
        }
        let s = arg_text(d, i);
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        t.parse::<i64>()
            .map(Some)
            .map_err(|_| err(format!("切片参数不是整数：{t}")))
    };
    let step = opt(4)?.unwrap_or(1);
    let idx = slice_indices(a.size(), opt(2)?, opt(3)?, step)?;
    let data: Vec<f64> = idx.iter().map(|&i| a.data[i]).collect();
    let n = data.len();
    Ok(Nd::new(vec![n], data)?.into_value())
}

/// 内置函数「数组反转」实现。
pub(crate) fn array_reverse(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    match axis_arg(d, 2, a.ndim())? {
        None => {
            let mut b = a;
            b.data.reverse();
            Ok(b.into_value())
        }
        Some(ax) => Ok(flip_axis(&a, ax).into_value()),
    }
}

/// 内置函数「数组掩码」实现。
pub(crate) fn array_mask(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let c = array_arg(d, 2)?;
    let c = super::broadcast_to(&c, &a.shape)?;
    let data: Vec<f64> = a
        .data
        .iter()
        .zip(c.data.iter())
        .filter(|(_, &m)| m != 0.0)
        .map(|(&v, _)| v)
        .collect();
    let n = data.len();
    Ok(Nd::new(vec![n], data)?.into_value())
}

/// 内置函数「数组条件选择」实现。
pub(crate) fn array_where(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let c = array_arg(d, 1)?;
    let x = array_arg(d, 2)?;
    let y = array_arg(d, 3)?;
    let shape = super::broadcast_shape(&super::broadcast_shape(&c.shape, &x.shape)?, &y.shape)?;
    let c = super::broadcast_to(&c, &shape)?;
    let x = super::broadcast_to(&x, &shape)?;
    let y = super::broadcast_to(&y, &shape)?;
    let data: Vec<f64> = (0..c.size())
        .map(|i| {
            if c.data[i] != 0.0 {
                x.data[i]
            } else {
                y.data[i]
            }
        })
        .collect();
    Ok(Nd::new(shape, data)?.into_value())
}

/// 内置函数「数组非零」实现。
pub(crate) fn array_nonzero(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let data: Vec<f64> = a
        .data
        .iter()
        .enumerate()
        .filter(|(_, &v)| v != 0.0)
        .map(|(i, _)| i as f64)
        .collect();
    let n = data.len();
    Ok(Nd::new(vec![n], data)?.into_value())
}

/// 内置函数「数组查找」实现。
pub(crate) fn array_find(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let target = arg_float(d, 2, "目标值")?;
    let found = a.data.iter().position(|&v| v == target);
    Ok(Value::number((found.map(|i| i as i64).unwrap_or(-1)) as f64))
}

/// 内置函数「数组排序」实现。
pub(crate) fn array_sort(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(sort_axis(&a, ax, arg_bool(d, 3))?.into_value())
}

/// 内置函数「数组排序索引」实现。
pub(crate) fn array_argsort(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let ax = axis_arg(d, 2, a.ndim())?;
    Ok(argsort_axis(&a, ax, arg_bool(d, 3))?.into_value())
}

/// 内置函数「数组唯一值」实现。
pub(crate) fn array_unique_values(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let mut v = a.data.clone();
    v.sort_by(f64::total_cmp);
    v.dedup_by(|x, y| x.total_cmp(y).is_eq());
    let n = v.len();
    Ok(Nd::new(vec![n], v)?.into_value())
}

/// 内置函数「数组去重」实现。
pub(crate) fn array_unique(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let mut out: Vec<f64> = Vec::new();
    for &v in &a.data {
        if !out.iter().any(|&x| x == v || (x.is_nan() && v.is_nan())) {
            out.push(v);
        }
    }
    let n = out.len();
    Ok(Nd::new(vec![n], out)?.into_value())
}

/// 内置函数「数组文本」实现。
pub(crate) fn array_to_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let digits = if d.inputs.len() >= 2 {
        arg_int(d, 2, "小数位")?.clamp(0, 15) as usize
    } else {
        0
    };
    if a.is_scalar() {
        Ok(Value::Str(num_text(a.data[0])))
    } else {
        Ok(Value::Str(a.to_text(digits)))
    }
}

/// 默认轴：一维 / 二维取最后一维。
fn default_axis(a: &Nd, axis: Option<usize>) -> Result<usize> {
    match axis {
        Some(ax) => Ok(ax),
        None => {
            if a.ndim() == 0 {
                Err(err("标量没有可排序的轴"))
            } else {
                Ok(a.ndim() - 1)
            }
        }
    }
}

fn sort_axis(a: &Nd, axis: Option<usize>, desc: bool) -> Result<Nd> {
    let ax = default_axis(a, axis)?;
    let lanes = lane_count(&a.shape, ax);
    let dim = a.shape[ax];
    let mut data = vec![0.0; a.size()];
    let mut buf = Vec::with_capacity(dim);
    for lane in 0..lanes {
        buf.clear();
        for k in 0..dim {
            buf.push(a.data[lane_index(&a.shape, ax, lane, k)]);
        }
        if desc {
            buf.sort_by(|x, y| y.total_cmp(x));
        } else {
            buf.sort_by(f64::total_cmp);
        }
        for (k, &v) in buf.iter().enumerate() {
            data[lane_index(&a.shape, ax, lane, k)] = v;
        }
    }
    Ok(Nd {
        shape: a.shape.clone(),
        data,
    })
}

fn argsort_axis(a: &Nd, axis: Option<usize>, desc: bool) -> Result<Nd> {
    let ax = default_axis(a, axis)?;
    let lanes = lane_count(&a.shape, ax);
    let dim = a.shape[ax];
    let mut data = vec![0.0; a.size()];
    let mut idx: Vec<usize> = Vec::with_capacity(dim);
    for lane in 0..lanes {
        idx.clear();
        idx.extend(0..dim);
        let vals: Vec<f64> = (0..dim)
            .map(|k| a.data[lane_index(&a.shape, ax, lane, k)])
            .collect();
        idx.sort_by(|&i, &j| {
            if desc {
                vals[j].total_cmp(&vals[i])
            } else {
                vals[i].total_cmp(&vals[j])
            }
        });
        for (k, &i) in idx.iter().enumerate() {
            data[lane_index(&a.shape, ax, lane, k)] = i as f64;
        }
    }
    Ok(Nd {
        shape: a.shape.clone(),
        data,
    })
}
