//! n 维数组内置函数。
//!
//! 数组以**行优先的 JSON 嵌套数组文本**承载（返回 `Value::Str`），元素一律按
//! 双精度浮点计算，输出时整数不带小数点。这样数组可以直接存进变量、写文件、
//! 作为 HTTP 参数，也能与 `$JSON*$` 系列函数互通，无需给语言新增值类型。
//!
//! 约定：
//! - 0 维数组（标量）写成 `5`，一维 / 二维数组写成 `[1,2]` / `[[1,2],[3,4]]`；
//! - 输入 `null` 读作 `NaN`，`NaN` / `±Inf` 输出为 `null`（保证输出始终是合法 JSON）；
//! - 布尔读作 `1` / `0`，非零即真；
//! - 全部函数以「数组」开头，与既有 `矩阵*` / `求和` 等内置函数互不冲突。

use serde_json::Value as J;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::util::fmt_float;
use crate::value::Value;

use super::err;

mod create;
mod linalg;
mod ops;
mod stats;

/// 注册全部数组内置函数。
pub fn register() {
    create::register();
    ops::register();
    stats::register();
    linalg::register();
}

/// 单个数组允许的最大元素个数（防止一次调用把内存吃光）。
const MAX_ELEMS: usize = 50_000_000;

/// 计算形状的元素总数；溢出的形状一律报错。
pub(super) fn shape_len(shape: &[usize]) -> Result<usize> {
    let mut n = 1usize;
    for &d in shape {
        n = n.checked_mul(d).ok_or_else(|| err("数组形状过大"))?;
        if n > MAX_ELEMS {
            return Err(err(format!(
                "数组元素过多（上限 {MAX_ELEMS}，当前至少 {n}）"
            )));
        }
    }
    Ok(n)
}

// ===================== 数组本体 =====================

/// 行优先存储的 n 维数组；`shape` 为空表示 0 维（标量）。
#[derive(Clone, Debug)]
pub(super) struct Nd {
    pub shape: Vec<usize>,
    pub data: Vec<f64>,
}

impl Nd {
    /// 由形状 + 行优先数据构造，并校验元素个数。
    pub(super) fn new(shape: Vec<usize>, data: Vec<f64>) -> Result<Self> {
        if shape_len(&shape)? != data.len() {
            return Err(err("数组形状与元素个数不匹配"));
        }
        Ok(Nd { shape, data })
    }

    /// 0 维标量。
    pub(super) fn scalar(v: f64) -> Self {
        Nd {
            shape: Vec::new(),
            data: vec![v],
        }
    }

    /// 全零数组。
    pub(super) fn zeros(shape: &[usize]) -> Result<Self> {
        let n = shape_len(shape)?;
        Ok(Nd {
            shape: shape.to_vec(),
            data: vec![0.0; n],
        })
    }

    /// 全一数组。
    pub(super) fn ones(shape: &[usize]) -> Result<Self> {
        let n = shape_len(shape)?;
        Ok(Nd {
            shape: shape.to_vec(),
            data: vec![1.0; n],
        })
    }

    /// 用同一个值填充。
    pub(super) fn full(shape: &[usize], v: f64) -> Result<Self> {
        let n = shape_len(shape)?;
        Ok(Nd {
            shape: shape.to_vec(),
            data: vec![v; n],
        })
    }

    pub(super) fn size(&self) -> usize {
        self.data.len()
    }

    pub(super) fn ndim(&self) -> usize {
        self.shape.len()
    }

    pub(super) fn is_scalar(&self) -> bool {
        self.shape.is_empty()
    }

    /// 解析数组文本：JSON 数组、标量数字 / 布尔 / `null` 均可。
    pub(super) fn parse(s: &str) -> Result<Self> {
        let t = s.trim();
        if t.is_empty() {
            return Err(err("缺少数组参数（应为 JSON 数组文本）"));
        }
        let j: J =
            serde_json::from_str(t).map_err(|_| err("无法解析数组：应为合法的 JSON 数组文本"))?;
        Self::from_json(&j, 0)
    }

    fn from_json(j: &J, depth: usize) -> Result<Self> {
        if depth > 64 {
            return Err(err("数组嵌套层数过多"));
        }
        match j {
            J::Array(items) => {
                if items.is_empty() {
                    return Ok(Nd {
                        shape: vec![0],
                        data: Vec::new(),
                    });
                }
                let mut data = Vec::new();
                let mut sub: Option<Vec<usize>> = None;
                for it in items.iter() {
                    let part = Self::from_json(it, depth + 1)?;
                    match &sub {
                        None => sub = Some(part.shape.clone()),
                        Some(s) if *s != part.shape => {
                            return Err(err("数组必须为规则矩形（各层长度一致）"));
                        }
                        _ => {}
                    }
                    data.extend_from_slice(&part.data);
                }
                let mut shape = vec![items.len()];
                shape.extend(sub.unwrap_or_default());
                Self::new(shape, data)
            }
            J::Number(n) => n
                .as_f64()
                .map(Nd::scalar)
                .ok_or_else(|| err("数组元素不是有效数字")),
            J::Null => Ok(Nd::scalar(f64::NAN)),
            J::Bool(b) => Ok(Nd::scalar(if *b { 1.0 } else { 0.0 })),
            J::String(s) => s
                .trim()
                .parse::<f64>()
                .map(Nd::scalar)
                .map_err(|_| err(format!("数组元素不是数字：{s}"))),
            J::Object(_) => Err(err("数组元素不能是 JSON 对象")),
        }
    }

    /// 运行时值 → 数组（兼容字符串、列表、数字、布尔）。
    pub(super) fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Str(s) => Self::parse(s),
            Value::Int(n) => Ok(Nd::scalar(*n as f64)),
            Value::Float(f) => Ok(Nd::scalar(*f)),
            Value::Bool(b) => Ok(Nd::scalar(if *b { 1.0 } else { 0.0 })),
            Value::Null => Ok(Nd::scalar(f64::NAN)),
            Value::List(items) => {
                if items.is_empty() {
                    return Ok(Nd {
                        shape: vec![0],
                        data: Vec::new(),
                    });
                }
                let mut data = Vec::new();
                let mut sub: Option<Vec<usize>> = None;
                for it in items.iter() {
                    let part = Self::from_value(it)?;
                    match &sub {
                        None => sub = Some(part.shape.clone()),
                        Some(s) if *s != part.shape => {
                            return Err(err("数组必须为规则矩形（各层长度一致）"));
                        }
                        _ => {}
                    }
                    data.extend_from_slice(&part.data);
                }
                let mut shape = vec![items.len()];
                shape.extend(sub.unwrap_or_default());
                Self::new(shape, data)
            }
            _ => Err(err("参数不是数组")),
        }
    }

    /// 序列化为 JSON 文本。
    pub(super) fn to_json(&self) -> String {
        let mut out = String::new();
        if self.shape.is_empty() {
            out.push_str(&num_text(self.data[0]));
        } else {
            self.write_dim(0, 0, &mut out);
        }
        out
    }

    fn write_dim(&self, dim: usize, offset: usize, out: &mut String) {
        out.push('[');
        let n = self.shape[dim];
        let stride: usize = self.shape[dim + 1..].iter().product();
        for i in 0..n {
            if i > 0 {
                out.push(',');
            }
            if dim + 1 == self.shape.len() {
                out.push_str(&num_text(self.data[offset + i]));
            } else {
                self.write_dim(dim + 1, offset + i * stride, out);
            }
        }
        out.push(']');
    }

    /// 标量 → 浮点值，数组 → JSON 文本，方便直接作为函数返回值。
    pub(super) fn into_value(self) -> Value {
        if self.shape.is_empty() {
            Value::Float(self.data[0])
        } else {
            Value::Str(self.to_json())
        }
    }

    /// 四舍五入到指定小数位后序列化（非有限值仍为 `null`）。
    pub(super) fn to_text(&self, digits: usize) -> String {
        if digits == 0 {
            return self.to_json();
        }
        let factor = 10f64.powi(digits.min(15) as i32);
        let rounded = Nd {
            shape: self.shape.clone(),
            data: self
                .data
                .iter()
                .map(|v| (v * factor).round() / factor)
                .collect(),
        };
        rounded.to_json()
    }
}

/// 数字 → JSON 文本；非有限值输出 `null`（读回时还原为 `NaN`）。
pub(super) fn num_text(v: f64) -> String {
    if v.is_finite() {
        fmt_float(v)
    } else {
        "null".to_string()
    }
}

// ===================== 参数读取 =====================

/// 参数文本（字符串原样，其它值按通用规则字符串化）。
pub(super) fn arg_text(d: &DicInputs, i: usize) -> String {
    match d.inputs.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(v) => crate::util::any_to_string(v),
        None => String::new(),
    }
}

/// 参数浮点数。
pub(super) fn arg_float(d: &DicInputs, i: usize, name: &str) -> Result<f64> {
    let s = arg_text(d, i);
    let t = s.trim();
    if t.is_empty() {
        return Err(err(format!("缺少参数：{name}")));
    }
    t.parse::<f64>()
        .map_err(|_| err(format!("{name}不是数字：{s}")))
}

/// 参数整数。
pub(super) fn arg_int(d: &DicInputs, i: usize, name: &str) -> Result<i64> {
    let s = arg_text(d, i);
    let t = s.trim();
    if t.is_empty() {
        return Err(err(format!("缺少参数：{name}")));
    }
    t.parse::<i64>()
        .map_err(|_| err(format!("{name}不是整数：{s}")))
}

/// 参数布尔：`true/1/是/真` 为真，其余为假。
pub(super) fn arg_bool(d: &DicInputs, i: usize) -> bool {
    matches!(
        arg_text(d, i).trim().to_lowercase().as_str(),
        "true" | "1" | "是" | "真" | "yes"
    )
}

/// 读取数组参数。
pub(super) fn array_arg(d: &DicInputs, i: usize) -> Result<Nd> {
    match d.inputs.get(i) {
        Some(v @ Value::Str(_))
        | Some(v @ Value::List(_))
        | Some(v @ Value::Int(_))
        | Some(v @ Value::Float(_))
        | Some(v @ Value::Bool(_))
        | Some(v @ Value::Null) => Nd::from_value(v),
        _ => Err(err("参数不是数组")),
    }
}

/// 解析「形状」参数：可以逐个写维度（`2 3`），也可以写一个 JSON 数组（`[2,3]`）。
pub(super) fn shape_args(d: &DicInputs, start: usize) -> Result<Vec<usize>> {
    let mut dims = Vec::new();
    for i in start..=d.inputs.len() {
        // 原样 JSON 框存下的数组直接使用，省去「序列化 → 解析」。
        if let Some(v @ Value::List(_)) = d.inputs.get(i) {
            let nd = Nd::from_value(v)?;
            if nd.ndim() != 1 {
                return Err(err("形状必须是一维整数数组"));
            }
            for &v in &nd.data {
                dims.push(dim_of(v)?);
            }
            continue;
        }
        let s = arg_text(d, i);
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('[') {
            let nd = Nd::parse(t)?;
            if nd.ndim() != 1 {
                return Err(err("形状必须是一维整数数组"));
            }
            for &v in &nd.data {
                dims.push(dim_of(v)?);
            }
        } else {
            let v: f64 = t.parse().map_err(|_| err(format!("形状不是数字：{t}")))?;
            dims.push(dim_of(v)?);
        }
    }
    Ok(dims)
}

fn dim_of(v: f64) -> Result<usize> {
    if !v.is_finite() || v < 0.0 || v.fract() != 0.0 {
        return Err(err(format!("形状必须是非负整数：{}", num_text(v))));
    }
    if v > usize::MAX as f64 {
        return Err(err("形状过大"));
    }
    Ok(v as usize)
}

/// 解析「形状」参数（允许 `-1` 占位，用于 `数组变形`）。
pub(super) fn shape_args_signed(d: &DicInputs, start: usize) -> Result<Vec<i64>> {
    let mut dims = Vec::new();
    for i in start..=d.inputs.len() {
        // 原样 JSON 框存下的数组直接使用，省去「序列化 → 解析」。
        if let Some(v @ Value::List(_)) = d.inputs.get(i) {
            let nd = Nd::from_value(v)?;
            if nd.ndim() != 1 {
                return Err(err("形状必须是一维整数数组"));
            }
            for &v in &nd.data {
                dims.push(signed_dim(v)?);
            }
            continue;
        }
        let s = arg_text(d, i);
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('[') {
            let nd = Nd::parse(t)?;
            if nd.ndim() != 1 {
                return Err(err("形状必须是一维整数数组"));
            }
            for &v in &nd.data {
                dims.push(signed_dim(v)?);
            }
        } else {
            let v: f64 = t.parse().map_err(|_| err(format!("形状不是数字：{t}")))?;
            dims.push(signed_dim(v)?);
        }
    }
    Ok(dims)
}

fn signed_dim(v: f64) -> Result<i64> {
    if !v.is_finite() || v.fract() != 0.0 {
        return Err(err(format!("形状必须是整数：{}", num_text(v))));
    }
    Ok(v as i64)
}

/// 由（可能含一个 `-1` 的）形状与实际元素总数推出最终形状。
pub(super) fn resolve_shape(total: usize, dims: &[i64]) -> Result<Vec<usize>> {
    let mut known = 1usize;
    let mut unknown: Option<usize> = None;
    for (i, &d) in dims.iter().enumerate() {
        if d == -1 {
            if unknown.is_some() {
                return Err(err("形状中最多允许一个 -1"));
            }
            unknown = Some(i);
        } else if d < 0 {
            return Err(err(format!("形状不能为负数：{d}")));
        } else {
            known = known
                .checked_mul(d as usize)
                .ok_or_else(|| err("形状过大"))?;
        }
    }
    let mut out: Vec<usize> = dims
        .iter()
        .map(|&d| if d < 0 { 0 } else { d as usize })
        .collect();
    if let Some(i) = unknown {
        if total == 0 {
            out[i] = 0;
        } else {
            if known == 0 || total % known != 0 {
                return Err(err("数组元素总数与目标形状不匹配"));
            }
            out[i] = total / known;
        }
    }
    if shape_len(&out)? != total {
        return Err(err(format!(
            "数组元素总数（{total}）与目标形状 {} 不匹配",
            shape_text(&out)
        )));
    }
    Ok(out)
}

/// 形状 → `[2,3]` 文本。
pub(super) fn shape_text(shape: &[usize]) -> String {
    let items: Vec<String> = shape.iter().map(|d| d.to_string()).collect();
    format!("[{}]", items.join(","))
}

/// 读取轴参数：缺省 / 空串为 `None`，支持负数。
pub(super) fn axis_arg(d: &DicInputs, i: usize, ndim: usize) -> Result<Option<usize>> {
    if d.inputs.len() < i {
        return Ok(None);
    }
    let s = arg_text(d, i);
    let t = s.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let a: i64 = t.parse().map_err(|_| err(format!("轴不是整数：{t}")))?;
    let n = ndim as i64;
    let a = if a < 0 { a + n } else { a };
    if a < 0 || a >= n {
        return Err(err(format!("轴 {t} 超出范围（数组维度 {ndim}）")));
    }
    Ok(Some(a as usize))
}

// ===================== 形状 / 索引工具 =====================

/// 行优先步长。
pub(super) fn strides(shape: &[usize]) -> Vec<usize> {
    let mut s = vec![1usize; shape.len()];
    for i in (0..shape.len().saturating_sub(1)).rev() {
        s[i] = s[i + 1].saturating_mul(shape[i + 1]);
    }
    s
}

/// 扁平下标 → 各维坐标。
pub(super) fn unravel(mut idx: usize, shape: &[usize]) -> Vec<usize> {
    let mut c = vec![0usize; shape.len()];
    for d in (0..shape.len()).rev() {
        if shape[d] == 0 {
            c[d] = 0;
            continue;
        }
        c[d] = idx % shape[d];
        idx /= shape[d];
    }
    c
}

/// 各维坐标 → 扁平下标。
pub(super) fn ravel(c: &[usize], shape: &[usize]) -> usize {
    let mut o = 0usize;
    for d in 0..shape.len() {
        o = o * shape[d] + c[d];
    }
    o
}

/// 除 `ax` 之外的维度乘积（沿轴方向的「条数」）。
pub(super) fn lane_count(shape: &[usize], ax: usize) -> usize {
    shape
        .iter()
        .enumerate()
        .filter(|&(d, _)| d != ax)
        .map(|(_, &n)| n)
        .product()
}

/// 第 `lane` 条、轴向上第 `k` 个元素的行优先下标。
pub(super) fn lane_index(shape: &[usize], ax: usize, lane: usize, k: usize) -> usize {
    let mut c = vec![0usize; shape.len()];
    let mut rem = lane;
    for d in (0..shape.len()).rev() {
        if d == ax || shape[d] == 0 {
            continue;
        }
        c[d] = rem % shape[d];
        rem /= shape[d];
    }
    c[ax] = k;
    ravel(&c, shape)
}

/// 广播后的形状；不兼容时返回错误。
pub(super) fn broadcast_shape(a: &[usize], b: &[usize]) -> Result<Vec<usize>> {
    let n = a.len().max(b.len());
    let mut out = vec![0usize; n];
    for i in 0..n {
        let da = if i + a.len() < n {
            1
        } else {
            a[i + a.len() - n]
        };
        let db = if i + b.len() < n {
            1
        } else {
            b[i + b.len() - n]
        };
        out[i] = if da == db {
            da
        } else if da == 1 {
            db
        } else if db == 1 {
            da
        } else {
            return Err(err(format!(
                "形状不一致，无法广播：{} 与 {}",
                shape_text(a),
                shape_text(b)
            )));
        };
    }
    Ok(out)
}

/// 广播到目标形状（必要时复制数据）。
pub(super) fn broadcast_to(a: &Nd, shape: &[usize]) -> Result<Nd> {
    if a.shape == shape {
        return Ok(a.clone());
    }
    if a.ndim() > shape.len() {
        return Err(err("无法广播到更低的维度"));
    }
    let n = shape.len();
    let pad = n - a.ndim();
    let st = strides(&a.shape);
    let mut src = vec![0usize; n];
    for d in 0..a.ndim() {
        let td = d + pad;
        if a.shape[d] == shape[td] {
            src[td] = st[d];
        } else if a.shape[d] == 1 {
            src[td] = 0;
        } else {
            return Err(err(format!(
                "形状不一致，无法广播：{} 到 {}",
                shape_text(&a.shape),
                shape_text(shape)
            )));
        }
    }
    let total = shape_len(shape)?;
    let mut data = Vec::with_capacity(total);
    fill_bcast(a, &src, shape, 0, 0, &mut data);
    Nd::new(shape.to_vec(), data)
}

fn fill_bcast(a: &Nd, src: &[usize], shape: &[usize], dim: usize, off: usize, out: &mut Vec<f64>) {
    if dim == shape.len() {
        out.push(a.data[off]);
        return;
    }
    for i in 0..shape[dim] {
        fill_bcast(a, src, shape, dim + 1, off + i * src[dim], out);
    }
}

/// 逐元素二元运算（自动广播）。
pub(super) fn binary(a: &Nd, b: &Nd, f: impl Fn(f64, f64) -> f64) -> Result<Nd> {
    let shape = broadcast_shape(&a.shape, &b.shape)?;
    let a = broadcast_to(a, &shape)?;
    let b = broadcast_to(b, &shape)?;
    let data: Vec<f64> = a
        .data
        .iter()
        .zip(b.data.iter())
        .map(|(x, y)| f(*x, *y))
        .collect();
    Nd::new(shape, data)
}

/// 逐元素一元运算。
pub(super) fn unary(a: &Nd, f: impl Fn(f64) -> f64) -> Nd {
    Nd {
        shape: a.shape.clone(),
        data: a.data.iter().map(|&v| f(v)).collect(),
    }
}

/// 沿轴归约：`None` 归约全部（返回 0 维），`Some(ax)` 去掉该轴。
pub(super) fn reduce_fold(
    a: &Nd,
    axis: Option<usize>,
    init: f64,
    f: impl Fn(f64, f64) -> f64,
) -> Nd {
    match axis {
        None => {
            let mut acc = init;
            for &v in &a.data {
                acc = f(acc, v);
            }
            Nd::scalar(acc)
        }
        Some(ax) => {
            let mut out_shape = a.shape.clone();
            out_shape.remove(ax);
            let out_len = out_shape.iter().product::<usize>();
            let mut data = vec![init; out_len];
            for (idx, &v) in a.data.iter().enumerate() {
                let c = unravel(idx, &a.shape);
                let mut o = 0usize;
                for d in 0..a.shape.len() {
                    if d == ax {
                        continue;
                    }
                    o = o * a.shape[d] + c[d];
                }
                data[o] = f(data[o], v);
            }
            Nd {
                shape: out_shape,
                data,
            }
        }
    }
}

/// 把「去掉某轴后的结果」重新扩展回原形状，便于与原数组逐元素运算。
pub(super) fn expand_axis(v: &Nd, ax: usize, target: &[usize]) -> Result<Nd> {
    let mut shape = v.shape.clone();
    shape.insert(ax, 1);
    let view = Nd {
        shape,
        data: v.data.clone(),
    };
    broadcast_to(&view, target)
}

/// 交换 / 重排轴。
pub(super) fn transpose(a: &Nd, axes: &[usize]) -> Nd {
    let out_shape: Vec<usize> = axes.iter().map(|&x| a.shape[x]).collect();
    let mut data = vec![0.0; a.size()];
    for (oidx, slot) in data.iter_mut().enumerate() {
        let oc = unravel(oidx, &out_shape);
        let mut sc = vec![0usize; a.ndim()];
        for (od, &ad) in axes.iter().enumerate() {
            sc[ad] = oc[od];
        }
        *slot = a.data[ravel(&sc, &a.shape)];
    }
    Nd {
        shape: out_shape,
        data,
    }
}

/// 沿轴拼接。
pub(super) fn concat_axis(arrs: &[Nd], ax: usize) -> Result<Nd> {
    let Some(first) = arrs.first() else {
        return Err(err("没有可拼接的数组"));
    };
    let ndim = first.ndim();
    if ax >= ndim {
        return Err(err(format!("轴 {ax} 超出范围（数组维度 {ndim}）")));
    }
    let mut out_shape = first.shape.clone();
    out_shape[ax] = 0;
    for a in arrs {
        if a.ndim() != ndim {
            return Err(err("拼接的数组维度必须一致"));
        }
        for d in 0..ndim {
            if d != ax && a.shape[d] != first.shape[d] {
                return Err(err("除拼接轴外，其余维度必须一致"));
            }
        }
        out_shape[ax] = out_shape[ax]
            .checked_add(a.shape[ax])
            .filter(|&v| v <= MAX_ELEMS)
            .ok_or_else(|| err("数组元素过多"))?;
    }
    let total = shape_len(&out_shape)?;
    let mut data = Vec::with_capacity(total);
    for oidx in 0..total {
        let oc = unravel(oidx, &out_shape);
        let mut k = oc[ax];
        let mut which = 0usize;
        while which + 1 < arrs.len() && k >= arrs[which].shape[ax] {
            k -= arrs[which].shape[ax];
            which += 1;
        }
        let mut sc = oc;
        sc[ax] = k;
        data.push(arrs[which].data[ravel(&sc, &arrs[which].shape)]);
    }
    Nd::new(out_shape, data)
}

/// 沿轴取若干个下标（用于删除 / 重排）。
pub(super) fn take_axis(a: &Nd, ax: usize, indices: &[usize]) -> Result<Nd> {
    let mut out_shape = a.shape.clone();
    out_shape[ax] = indices.len();
    let total = shape_len(&out_shape)?;
    let mut data = Vec::with_capacity(total);
    for oidx in 0..total {
        let oc = unravel(oidx, &out_shape);
        let mut sc = oc.clone();
        sc[ax] = indices[oc[ax]];
        data.push(a.data[ravel(&sc, &a.shape)]);
    }
    Nd::new(out_shape, data)
}

/// 沿轴翻转。
pub(super) fn flip_axis(a: &Nd, ax: usize) -> Nd {
    let mut out_shape = a.shape.clone();
    let total = a.size();
    let mut data = vec![0.0; total];
    for (oidx, slot) in data.iter_mut().enumerate() {
        let mut oc = unravel(oidx, &out_shape);
        oc[ax] = a.shape[ax] - 1 - oc[ax];
        *slot = a.data[ravel(&oc, &a.shape)];
    }
    out_shape[ax] = a.shape[ax];
    Nd {
        shape: out_shape,
        data,
    }
}

/// Python 风格的一维切片下标。
pub(super) fn slice_indices(
    len: usize,
    start: Option<i64>,
    stop: Option<i64>,
    step: i64,
) -> Result<Vec<usize>> {
    if step == 0 {
        return Err(err("切片步长不能为 0"));
    }
    let len_i = len as i64;
    let mut out = Vec::new();
    if step > 0 {
        let mut s = start.unwrap_or(0);
        if s < 0 {
            s += len_i;
        }
        s = s.clamp(0, len_i);
        let mut e = stop.unwrap_or(len_i);
        if e < 0 {
            e += len_i;
        }
        e = e.clamp(0, len_i);
        let mut i = s;
        while i < e {
            out.push(i as usize);
            i += step;
        }
    } else {
        let mut s = match start {
            Some(v) => v,
            None => len_i - 1,
        };
        if s < 0 {
            s += len_i;
        }
        s = s.clamp(-1, len_i - 1);
        let mut e = match stop {
            Some(v) => v,
            None => -1,
        };
        if e < 0 && stop.is_some() {
            e += len_i;
        }
        e = e.clamp(-1, len_i - 1);
        let mut i = s;
        while i > e {
            out.push(i as usize);
            i += step;
        }
    }
    Ok(out)
}
