use crate::base::error::Result;
use crate::runtime::core::value::Value;

use super::super::err;
use super::{array_arg, binary, Nd};

/// 内置函数「数组点积」实现。
pub(crate) fn array_dot(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let b = array_arg(d, 2)?;
    dot(&a, &b)
}

/// 内置函数「数组矩阵乘」实现。
pub(crate) fn array_matmul(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let b = array_arg(d, 2)?;
    if a.ndim() != 2 || b.ndim() != 2 {
        return Err(err("矩阵乘要求两个二维数组"));
    }
    Ok(matmul2(&a, &b)?.into_value())
}

/// 内置函数「数组外积」实现。
pub(crate) fn array_outer(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let b = array_arg(d, 2)?;
    let (m, n) = (a.size(), b.size());
    let total = m
        .checked_mul(n)
        .filter(|&v| v <= super::MAX_ELEMS)
        .ok_or_else(|| err("数组元素过多"))?;
    let mut data = Vec::with_capacity(total);
    for &x in &a.data {
        for &y in &b.data {
            data.push(x * y);
        }
    }
    Ok(Nd::new(vec![m, n], data)?.into_value())
}

/// 内置函数「数组行列式」实现。
pub(crate) fn array_det(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 2 || a.shape[0] != a.shape[1] {
        return Err(err("行列式要求方阵"));
    }
    Ok(Value::number(determinant(&a.data, a.shape[0])))
}

/// 内置函数「数组逆矩阵」实现。
pub(crate) fn array_inv(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 2 || a.shape[0] != a.shape[1] {
        return Err(err("逆矩阵要求方阵"));
    }
    let n = a.shape[0];
    let mut rhs = vec![0.0; n * n];
    for i in 0..n {
        rhs[i * n + i] = 1.0;
    }
    let x = solve(&a.data, n, &rhs, n)?;
    Ok(Nd::new(vec![n, n], x)?.into_value())
}

/// 内置函数「数组解方程」实现。
pub(crate) fn array_solve(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let b = array_arg(d, 2)?;
    if a.ndim() != 2 || a.shape[0] != a.shape[1] {
        return Err(err("解方程要求系数为方阵"));
    }
    let n = a.shape[0];
    let k = match b.ndim() {
        1 => {
            if b.shape[0] != n {
                return Err(err("右端项长度与方程阶数不一致"));
            }
            1
        }
        2 => {
            if b.shape[0] != n {
                return Err(err("右端项行数与方程阶数不一致"));
            }
            b.shape[1]
        }
        _ => return Err(err("右端项必须是一维或二维数组")),
    };
    let x = solve(&a.data, n, &b.data, k)?;
    if b.ndim() == 1 {
        Ok(Nd::new(vec![n], x)?.into_value())
    } else {
        Ok(Nd::new(vec![n, k], x)?.into_value())
    }
}

/// 内置函数「数组最小二乘」实现。
pub(crate) fn array_lstsq(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    let b = array_arg(d, 2)?;
    if a.ndim() != 2 {
        return Err(err("最小二乘要求系数为二维数组"));
    }
    let (m, n) = (a.shape[0], a.shape[1]);
    let k = match b.ndim() {
        1 => {
            if b.shape[0] != m {
                return Err(err("观测值长度与系数行数不一致"));
            }
            1
        }
        2 => {
            if b.shape[0] != m {
                return Err(err("观测值行数与系数行数不一致"));
            }
            b.shape[1]
        }
        _ => return Err(err("观测值必须是一维或二维数组")),
    };
    let mut ata = vec![0.0; n * n];
    for p in 0..n {
        for q in 0..n {
            let mut s = 0.0;
            for i in 0..m {
                s += a.data[i * n + p] * a.data[i * n + q];
            }
            ata[p * n + q] = s;
        }
    }
    let mut atb = vec![0.0; n * k];
    for p in 0..n {
        for c in 0..k {
            let mut s = 0.0;
            for i in 0..m {
                s += a.data[i * n + p] * b.data[i * k + c];
            }
            atb[p * k + c] = s;
        }
    }
    let x = solve(&ata, n, &atb, k)?;
    if b.ndim() == 1 {
        Ok(Nd::new(vec![n], x)?.into_value())
    } else {
        Ok(Nd::new(vec![n, k], x)?.into_value())
    }
}

/// 内置函数「数组迹」实现。
pub(crate) fn array_trace(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 2 {
        return Err(err("迹要求二维数组"));
    }
    let n = a.shape[0].min(a.shape[1]);
    let mut s = 0.0;
    for i in 0..n {
        s += a.data[i * a.shape[1] + i];
    }
    Ok(Value::number(s))
}

/// 内置函数「数组特征值」实现。
pub(crate) fn array_eigvals(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 2 || a.shape[0] != a.shape[1] {
        return Err(err("特征值要求方阵"));
    }
    let n = a.shape[0];
    let (mut vals, _) = jacobi(&a.data, n);
    vals.sort_by(f64::total_cmp);
    Ok(Nd::new(vec![n], vals)?.into_value())
}

/// 内置函数「数组特征分解」实现。
pub(crate) fn array_eig(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 2 || a.shape[0] != a.shape[1] {
        return Err(err("特征分解要求方阵"));
    }
    let n = a.shape[0];
    let (vals, vecs) = jacobi(&a.data, n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| vals[i].total_cmp(&vals[j]));
    let mut ev = Vec::with_capacity(n);
    let mut vv = vec![0.0; n * n];
    for (col, &src) in order.iter().enumerate() {
        ev.push(vals[src]);
        for row in 0..n {
            vv[row * n + col] = vecs[row * n + src];
        }
    }
    let ev_json = Nd::new(vec![n], ev)?.to_json();
    let vv_json = Nd::new(vec![n, n], vv)?.to_json();
    Ok(Value::Str(format!(
        "{{\"特征值\":{},\"特征向量\":{}}}",
        ev_json, vv_json
    )))
}

/// 内置函数「数组秩」实现。
pub(crate) fn array_rank(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let a = array_arg(d, 1)?;
    if a.ndim() != 2 {
        return Err(err("秩要求二维数组"));
    }
    Ok(Value::number((rank(&a.data, a.shape[0], a.shape[1]) as i64) as f64))
}

/// 点积：标量 / 一维 / 二维按矩阵乘法规则。
fn dot(a: &Nd, b: &Nd) -> Result<Value> {
    match (a.ndim(), b.ndim()) {
        (0, _) | (_, 0) => Ok(binary(a, b, |x, y| x * y)?.into_value()),
        (1, 1) => {
            if a.shape[0] != b.shape[0] {
                return Err(err("向量长度不一致"));
            }
            let mut s = 0.0;
            for i in 0..a.shape[0] {
                s += a.data[i] * b.data[i];
            }
            Ok(Value::number(s))
        }
        (2, 1) => {
            let (m, k) = (a.shape[0], a.shape[1]);
            if k != b.shape[0] {
                return Err(err("矩阵列数与向量长度不一致"));
            }
            let mut out = vec![0.0; m];
            for i in 0..m {
                let mut s = 0.0;
                for p in 0..k {
                    s += a.data[i * k + p] * b.data[p];
                }
                out[i] = s;
            }
            Ok(Nd::new(vec![m], out)?.into_value())
        }
        (1, 2) => {
            let k = a.shape[0];
            let (rows, cols) = (b.shape[0], b.shape[1]);
            if k != rows {
                return Err(err("向量长度与矩阵行数不一致"));
            }
            let mut out = vec![0.0; cols];
            for j in 0..cols {
                let mut s = 0.0;
                for p in 0..k {
                    s += a.data[p] * b.data[p * cols + j];
                }
                out[j] = s;
            }
            Ok(Nd::new(vec![cols], out)?.into_value())
        }
        (2, 2) => Ok(matmul2(a, b)?.into_value()),
        _ => Err(err("点积仅支持 0 / 1 / 2 维数组")),
    }
}

/// 二维矩阵乘。
fn matmul2(a: &Nd, b: &Nd) -> Result<Nd> {
    let (m, k) = (a.shape[0], a.shape[1]);
    let (k2, n) = (b.shape[0], b.shape[1]);
    if k != k2 {
        return Err(err(format!("矩阵维度不匹配：{} × {}", k, k2)));
    }
    let mut out = vec![0.0; m * n];
    for i in 0..m {
        for p in 0..k {
            let av = a.data[i * k + p];
            if av == 0.0 {
                continue;
            }
            for j in 0..n {
                out[i * n + j] += av * b.data[p * n + j];
            }
        }
    }
    Nd::new(vec![m, n], out)
}

/// LU 分解（部分主元）。返回 (合并的 LU, 行置换, 置换符号)。
fn lu(a: &[f64], n: usize) -> Result<(Vec<f64>, Vec<usize>, f64)> {
    let mut m = a.to_vec();
    let mut perm: Vec<usize> = (0..n).collect();
    let mut sign = 1.0;
    for k in 0..n {
        let mut p = k;
        let mut best = m[k * n + k].abs();
        for i in k + 1..n {
            let v = m[i * n + k].abs();
            if v > best {
                best = v;
                p = i;
            }
        }
        if best < 1e-14 {
            return Err(err("矩阵奇异（不可解）"));
        }
        if p != k {
            for j in 0..n {
                m.swap(k * n + j, p * n + j);
            }
            perm.swap(k, p);
            sign = -sign;
        }
        let pivot = m[k * n + k];
        for i in k + 1..n {
            let f = m[i * n + k] / pivot;
            m[i * n + k] = f;
            for j in k + 1..n {
                m[i * n + j] -= f * m[k * n + j];
            }
        }
    }
    Ok((m, perm, sign))
}

/// 解 A X = B；b 为 n×k 行优先，返回 n×k。
fn solve(a: &[f64], n: usize, b: &[f64], k: usize) -> Result<Vec<f64>> {
    let (lu_m, perm, _) = lu(a, n)?;
    let mut x = vec![0.0; n * k];
    for i in 0..n {
        for c in 0..k {
            x[i * k + c] = b[perm[i] * k + c];
        }
    }
    for i in 0..n {
        for p in 0..i {
            let f = lu_m[i * n + p];
            if f == 0.0 {
                continue;
            }
            for c in 0..k {
                x[i * k + c] -= f * x[p * k + c];
            }
        }
    }
    for i in (0..n).rev() {
        for p in i + 1..n {
            let f = lu_m[i * n + p];
            if f == 0.0 {
                continue;
            }
            for c in 0..k {
                x[i * k + c] -= f * x[p * k + c];
            }
        }
        let d = lu_m[i * n + i];
        for c in 0..k {
            x[i * k + c] /= d;
        }
    }
    Ok(x)
}

fn determinant(a: &[f64], n: usize) -> f64 {
    if n == 0 {
        return 1.0;
    }
    match lu(a, n) {
        Ok((m, _, sign)) => {
            let mut d = sign;
            for i in 0..n {
                d *= m[i * n + i];
            }
            d
        }
        Err(_) => 0.0,
    }
}

/// 对称矩阵特征分解（循环雅可比法）。
fn jacobi(a: &[f64], n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut m = a.to_vec();
    let mut v = vec![0.0; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    let mut iter = 100 * n * n + 1;
    while iter > 0 {
        iter -= 1;
        let mut p = 0usize;
        let mut q = 0usize;
        let mut mx = 0.0;
        for i in 0..n {
            for j in i + 1..n {
                let x = m[i * n + j].abs();
                if x > mx {
                    mx = x;
                    p = i;
                    q = j;
                }
            }
        }
        if mx < 1e-12 {
            break;
        }
        let app = m[p * n + p];
        let aqq = m[q * n + q];
        let apq = m[p * n + q];
        let theta = 0.5 * (aqq - app) / apq;
        let t = if theta >= 0.0 {
            1.0 / (theta + (1.0 + theta * theta).sqrt())
        } else {
            -1.0 / (-theta + (1.0 + theta * theta).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;
        for k in 0..n {
            let mkp = m[k * n + p];
            let mkq = m[k * n + q];
            m[k * n + p] = c * mkp - s * mkq;
            m[k * n + q] = s * mkp + c * mkq;
        }
        for k in 0..n {
            let mpk = m[p * n + k];
            let mqk = m[q * n + k];
            m[p * n + k] = c * mpk - s * mqk;
            m[q * n + k] = s * mpk + c * mqk;
        }
        m[p * n + q] = 0.0;
        m[q * n + p] = 0.0;
        for k in 0..n {
            let vkp = v[k * n + p];
            let vkq = v[k * n + q];
            v[k * n + p] = c * vkp - s * vkq;
            v[k * n + q] = s * vkp + c * vkq;
        }
    }
    let vals: Vec<f64> = (0..n).map(|i| m[i * n + i]).collect();
    (vals, v)
}

/// 矩阵秩：行阶梯形非零行数。
fn rank(a: &[f64], rows: usize, cols: usize) -> usize {
    let mut m = a.to_vec();
    let mut r = 0usize;
    for c in 0..cols {
        if r >= rows {
            break;
        }
        let mut p = r;
        for i in r + 1..rows {
            if m[i * cols + c].abs() > m[p * cols + c].abs() {
                p = i;
            }
        }
        if m[p * cols + c].abs() < 1e-12 {
            continue;
        }
        if p != r {
            for j in 0..cols {
                m.swap(r * cols + j, p * cols + j);
            }
        }
        let pivot = m[r * cols + c];
        for j in 0..cols {
            m[r * cols + j] /= pivot;
        }
        for i in 0..rows {
            if i == r {
                continue;
            }
            let f = m[i * cols + c];
            if f == 0.0 {
                continue;
            }
            for j in 0..cols {
                m[i * cols + j] -= f * m[r * cols + j];
            }
        }
        r += 1;
    }
    r
}
