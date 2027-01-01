use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;
use serde_json::Value as J;

/// 取整数参数（整数或可解析字符串）。
fn int_ok(d: &DicInputs, i: usize) -> Option<i64> {
    match d.inputs.get(i) {
        Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64(n),
        Some(Value::Str(s)) => s.parse::<i64>().ok(),
        _ => None,
    }
}

/// 取浮点参数（浮点/整数或可解析字符串）。
fn float_ok(d: &DicInputs, i: usize) -> Option<f64> {
    match d.inputs.get(i) {
        Some(Value::Number(n)) => Some(crate::runtime::core::value::number::to_f64(n)),
        Some(Value::Str(s)) => crate::runtime::core::value::number::parse(s)
            .map(|n| crate::runtime::core::value::number::to_f64(&n)),
        _ => None,
    }
}

/// 修正 Rust {:e} 输出的指数格式（e+06/e-07）。
fn fix_exp(s: &str, upper: bool) -> String {
    let (mant, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m.to_string(), e.to_string()),
        None => {
            return if upper {
                s.to_uppercase()
            } else {
                s.to_string()
            }
        }
    };
    let (sign, digits) = if let Some(d) = exp.strip_prefix('-') {
        ("-", d.to_string())
    } else if let Some(d) = exp.strip_prefix('+') {
        ("+", d.to_string())
    } else {
        ("+", exp.clone())
    };
    let digits = if digits.len() < 2 {
        format!("0{}", digits)
    } else {
        digits
    };
    let e = if upper { 'E' } else { 'e' };
    format!("{}{}{}{}", mant, e, sign, digits)
}

fn bin_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    if f == 0.0 {
        return "0p-1074".to_string();
    }
    let bits = f.to_bits();
    let neg = (bits >> 63) & 1 == 1;
    let exp_bits = ((bits >> 52) & 0x7FF) as i64;
    let frac = bits & 0x000F_FFFF_FFFF_FFFF;
    let (mant, exp) = if exp_bits == 0 {
        (frac, -1074i64)
    } else {
        (frac | (1u64 << 52), exp_bits - 1023 - 52)
    };
    format!("{}{}p{}", if neg { "-" } else { "" }, mant, exp)
}

/// g/G 格式的近似实现。
fn go_g(f: f64, prec: i64, upper: bool) -> String {
    if f == 0.0 {
        return if prec >= 0 {
            let after = (prec - 1).max(0);
            format!("{:.*}", after as usize, f)
        } else {
            "0".to_string()
        };
    }
    let mut p = prec;
    if p < 0 {
        let exp = f.abs().log10().floor() as i32;
        if !(-4..6).contains(&exp) {
            return go_format_float(f, if upper { 'E' } else { 'e' }, -1);
        }
        return crate::base::util::fmt_float(f);
    }
    if p == 0 {
        p = 1;
    }
    let exp = f.abs().log10().floor() as i32;
    if exp < -4 || exp >= p as i32 {
        go_format_float(f, if upper { 'E' } else { 'e' }, p - 1)
    } else {
        let after = (p as i32 - 1 - exp).max(0);
        format!("{:.*}", after as usize, f)
    }
}

/// 浮点格式化（尽力对齐各格式）。
pub(crate) fn go_format_float(f: f64, fmt: char, prec: i64) -> String {
    match fmt {
        'f' => {
            if prec < 0 {
                crate::base::util::fmt_float(f)
            } else {
                format!("{:.*}", prec as usize, f)
            }
        }
        'e' | 'E' => {
            let upper = fmt == 'E';
            let s = if prec < 0 {
                format!("{:e}", f)
            } else {
                format!("{:.*e}", prec as usize, f)
            };
            fix_exp(&s, upper)
        }
        'g' | 'G' => go_g(f, prec, fmt == 'G'),
        'b' => bin_float(f),
        _ => crate::base::util::fmt_float(f),
    }
}

/// JSON 数字输出。
fn json_number(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    match n.as_f64() {
        Some(f) => json_float(f),
        None => "null".to_string(),
    }
}

fn json_float(f: f64) -> String {
    if !f.is_finite() {
        return "null".to_string();
    }
    let abs = f.abs();
    if abs != 0.0 && (abs < 1e-6 || abs >= 1e21) {
        go_format_float(f, 'e', -1)
    } else {
        go_format_float(f, 'f', -1)
    }
}

/// JSON 字符串字面量。html 为 true 时转义 </>/&。
fn json_quote(s: &str, html: bool) -> String {
    let mut out = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    if html {
        out = out
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026");
    }
    out = out
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    out
}

fn marshal_j(v: &J, html: bool) -> String {
    match v {
        J::Null => "null".to_string(),
        J::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        J::Number(n) => json_number(n),
        J::String(s) => json_quote(s, html),
        J::Array(a) => {
            let mut out = String::from("[");
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&marshal_j(x, html));
            }
            out.push(']');
            out
        }
        J::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&json_quote(k, html));
                out.push(':');
                out.push_str(&marshal_j(&o[*k], html));
            }
            out.push('}');
            out
        }
    }
}

/// 序列化 serde_json::Value（HTML 转义 + 键排序）。
pub(crate) fn go_json_marshal_j(v: &J) -> String {
    marshal_j(v, true)
}

fn go_split(s: &str, sep: &str) -> Vec<String> {
    if sep.is_empty() {
        return s.chars().map(|c| c.to_string()).collect();
    }
    s.split(sep).map(|x| x.to_string()).collect()
}

/// n == 0 返回 None。
fn go_split_n(s: &str, sep: &str, n: i64) -> Option<Vec<String>> {
    if n == 0 {
        return None;
    }
    if n < 0 {
        return Some(go_split(s, sep));
    }
    let n = n as usize;
    if sep.is_empty() {
        let runes: Vec<char> = s.chars().collect();
        let l = runes.len();
        let n = n.min(l);
        let mut out = Vec::new();
        for r in runes.iter().take(n.saturating_sub(1)) {
            out.push(r.to_string());
        }
        if n > 0 {
            out.push(runes[(n - 1)..].iter().collect());
        }
        Some(out)
    } else {
        Some(s.splitn(n, sep).map(|x| x.to_string()).collect())
    }
}

/// 按字节安全切片（越界或非字符边界时返回空串）。
fn byte_slice(s: &str, start: usize, end: Option<usize>) -> String {
    let end = end.unwrap_or(s.len()).min(s.len());
    if start > end || start > s.len() {
        return String::new();
    }
    s.get(start..end).map(|x| x.to_string()).unwrap_or_default()
}

/// 第 idx 个万进单位（0 为个，1 为万…17 为无量大数）；超出后按「无量大数」乘积形式无限拼接。
fn big_unit(idx: usize) -> String {
    const UNITS: [&str; 18] = [
        "", "万", "亿", "兆", "京", "垓", "秭", "穰", "沟", "涧", "正", "载", "极", "恒河沙",
        "阿僧祇", "那由他", "不可思议", "无量大数",
    ];
    const TOP: usize = 17;
    if idx <= TOP {
        return UNITS[idx].to_string();
    }
    // 10^(4*idx) = 10^(4*TOP)^q * 10^(4*r)，小单位在前、大单位在后拼接
    let q = idx / TOP;
    let r = idx % TOP;
    let mut out = String::new();
    if r > 0 {
        out.push_str(&big_unit(r));
    }
    for _ in 0..q {
        out.push_str(UNITS[TOP]);
    }
    out
}

/// 数字转中文单位（保留阿拉伯数字）：按万进单位保留 3 位有效数字，如 123456 → 12.3万。
fn number_to_unit(s0: &str) -> String {
    let t = s0.trim();
    let (neg, body) = match t.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, t),
    };
    let (int_part, frac_part) = match body.split_once('.') {
        Some((a, b)) => (a, b),
        None => (body, ""),
    };
    if int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return s0.to_string();
    }
    let int_digits = int_part.trim_start_matches('0');
    if int_digits.len() <= 4 {
        return t.to_string();
    }
    let int_len = int_digits.len() - 4 * ((int_digits.len() - 1) / 4);
    let mut g = (int_digits.len() - 1) / 4;
    let mut all: Vec<u8> = int_digits
        .bytes()
        .chain(frac_part.bytes())
        .map(|b| b - b'0')
        .collect();
    let mut kept: Vec<u8> = all.drain(..3.min(all.len())).collect();
    if all.first().is_some_and(|&d| d >= 5) {
        let mut i = kept.len();
        let mut carry = true;
        while i > 0 && carry {
            i -= 1;
            if kept[i] == 9 {
                kept[i] = 0;
            } else {
                kept[i] += 1;
                carry = false;
            }
        }
        if carry {
            kept.insert(0, 1);
        }
    }
    let k_str: String = kept.iter().map(|d| (b'0' + d) as char).collect();
    let shift = int_len as isize - 3;
    let mantissa = if shift >= 0 {
        format!("{}{}", k_str, "0".repeat(shift as usize))
    } else {
        let dec = (-shift) as usize;
        if k_str.len() <= dec {
            format!("0.{}{}", "0".repeat(dec - k_str.len()), k_str)
        } else {
            format!(
                "{}.{}",
                &k_str[..k_str.len() - dec],
                &k_str[k_str.len() - dec..]
            )
        }
    };
    let mantissa = match mantissa.split_once('.') {
        Some((i, f)) => {
            let f = f.trim_end_matches('0');
            if f.is_empty() {
                i.to_string()
            } else {
                format!("{}.{}", i, f)
            }
        }
        None => mantissa,
    };
    let result = if mantissa.len() > 4 {
        g += 1;
        format!("1{}", big_unit(g))
    } else {
        format!("{}{}", mantissa, big_unit(g))
    };
    if neg {
        format!("-{}", result)
    } else {
        result
    }
}

/// 取第 1 个参数并规范成完整十进制文本（支持数值、文本与科学计数法）。
fn plain_number_arg(d: &DicInputs) -> String {
    match d.inputs.get(1) {
        Some(Value::Number(n)) => n.normalized().to_plain_string(),
        Some(Value::Str(s)) => match crate::runtime::core::value::number::parse(s) {
            Some(n) => n.normalized().to_plain_string(),
            None => s.clone(),
        },
        Some(v) => crate::runtime::core::value::convert::any_to_string(v),
        None => String::new(),
    }
}

fn num_to_string(s0: &str) -> String {
    let num_map = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let unit_small = ["", "十", "百", "千"];

    let mut str_num = s0.to_string();
    let mut is_negative = false;
    if str_num.starts_with('-') {
        is_negative = true;
        str_num = str_num[1..].to_string();
    }

    let (integer_part, decimal_part) = match str_num.find('.') {
        Some(i) => (str_num[..i].to_string(), str_num[i + 1..].to_string()),
        None => (str_num.clone(), String::new()),
    };
    if integer_part.is_empty() {
        return String::new();
    }

    let bytes = integer_part.as_bytes();
    let len = bytes.len();
    let group_count = len.div_ceil(4);
    let mut parts: Vec<String> = vec![String::new(); group_count];

    for g in 0..group_count {
        let start = len.saturating_sub((g + 1) * 4);
        let end = len - g * 4;
        let group = &bytes[start..end];

        let mut group_str = String::new();
        let mut zero_flag = false;
        for (i, c) in group.iter().enumerate() {
            let num = (*c).wrapping_sub(b'0') as usize;
            let unit_idx = group.len() - i - 1;
            if num == 0 {
                zero_flag = true;
            } else {
                if zero_flag {
                    group_str.push('零');
                    zero_flag = false;
                }
                group_str.push_str(num_map.get(num).copied().unwrap_or(""));
                group_str.push_str(unit_small[unit_idx]);
            }
        }
        if !group_str.is_empty() {
            group_str.push_str(&big_unit(g));
        }
        parts[group_count - g - 1] = group_str;
    }

    let mut final_str = String::new();
    if is_negative {
        final_str.push('负');
    }
    let mut emitted = false;
    let mut need_zero = false;
    for part in parts.iter() {
        if part.is_empty() {
            if emitted {
                need_zero = true;
            }
            continue;
        }
        if need_zero && !part.starts_with('零') {
            final_str.push('零');
        }
        need_zero = false;
        emitted = true;
        final_str.push_str(part);
    }
    if !emitted {
        final_str.push('零');
    }
    if final_str.starts_with("一十") {
        final_str = final_str[3..].to_string();
    }
    if final_str.starts_with("负一十") {
        final_str = format!("负{}", &final_str[6..]);
    }
    if !decimal_part.is_empty() {
        final_str.push('点');
        for c in decimal_part.bytes() {
            let num = c.wrapping_sub(b'0') as usize;
            final_str.push_str(num_map.get(num).copied().unwrap_or(""));
        }
    }
    final_str
}

/// 内置函数「文本长度」实现。
pub(crate) fn text_len(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(d.inputs.string(1).chars().count() as f64))
}

/// 内置函数「长度」实现。
pub(crate) fn length(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(d.inputs.string(1).len() as f64))
}

/// 内置函数「去除左右」实现。
pub(crate) fn trim_chars(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    if d.inputs.len_ok(&["2"]) {
        let cut = d.inputs.string(2);
        Ok(Value::Str(s.trim_matches(|c| cut.contains(c)).to_string()))
    } else {
        Ok(Value::Str(s.trim().to_string()))
    }
}

/// 内置函数「去除左」实现。
pub(crate) fn trim_left_chars(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let cut = d.inputs.string_default(2, " ");
    Ok(Value::Str(
        s.trim_start_matches(|c| cut.contains(c)).to_string(),
    ))
}

/// 内置函数「去除右」实现。
pub(crate) fn trim_right_chars(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let cut = d.inputs.string_default(2, " ");
    Ok(Value::Str(
        s.trim_end_matches(|c| cut.contains(c)).to_string(),
    ))
}

/// 内置函数「字符拼接」实现。
pub(crate) fn join_chars(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let sep = d.inputs.string(1);
    let items: Option<Vec<Value>> = match d.inputs.get(2) {
        Some(Value::List(items)) => Some(items.snapshot()),
        Some(Value::Tuple(items)) => Some((**items).clone()),
        _ => None,
    };
    let arr: Vec<String> = match items {
        Some(items) => {
            let mut out = Vec::with_capacity(items.len());
            for v in items.iter() {
                match v {
                    Value::Str(s) => out.push(s.clone()),
                    _ => return Ok(Value::Str(String::new())),
                }
            }
            out
        }
        None => match serde_json::from_str(&d.inputs.string(2)) {
            Ok(a) => a,
            Err(_) => return Ok(Value::Str(String::new())),
        },
    };
    Ok(Value::Str(arr.join(&sep)))
}

/// 内置函数「查找字」实现。
pub(crate) fn find_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let sub = d.inputs.string(2);
    let idx = s.find(&sub).map(|i| i as f64).unwrap_or(-1.0);
    Ok(Value::number(idx))
}

/// 内置函数「取中间」实现。
pub(crate) fn substring_between(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let start_str = d.inputs.string(2);
    let start_index = match s.find(&start_str) {
        Some(i) => i,
        None => return Ok(Value::Str(String::new())),
    };
    let start_index = start_index + start_str.len();
    let mut res = &s[start_index..];
    if d.inputs.len_ok(&["3"]) {
        let end_str = d.inputs.string(3);
        match res.find(&end_str) {
            Some(i) => res = &res[..i],
            None => return Ok(Value::Str(String::new())),
        }
    }
    Ok(Value::Str(res.to_string()))
}

/// 内置函数「首末之间」实现。
pub(crate) fn between_marks(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let start = d.inputs.string(2);
    let end = d.inputs.string(3);
    match (s.find(&start), s.rfind(&end)) {
        (Some(a), Some(b)) if !end.is_empty() && b + end.len() >= a + start.len() => {
            Ok(Value::Str(s[a..b + end.len()].to_string()))
        }
        _ => Ok(Value::Str(String::new())),
    }
}

/// 内置函数「截取」实现。
pub(crate) fn substring_range(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let str_len = s.len();
    let start = match int_ok(d, 2) {
        Some(v) => v,
        None => return Err(super::err("参数2所需为数字")),
    };
    if start < 0 || start >= str_len as i64 {
        return Ok(Value::Str(String::new()));
    }
    let start = start as usize;
    if d.inputs.len_ok(&["3"]) {
        let length = int_ok(d, 3).ok_or_else(|| super::err("参数3所需为整数"))?;
        if length < 0 || start as i64 + length > str_len as i64 {
            return Ok(Value::Str(byte_slice(&s, start, None)));
        }
        return Ok(Value::Str(byte_slice(
            &s,
            start,
            Some(start + length as usize),
        )));
    }
    Ok(Value::Str(byte_slice(&s, start, None)))
}

/// 内置函数「取前字符」实现。
pub(crate) fn take_prefix_chars(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = int_ok(d, 1).ok_or_else(|| super::err("参数1所需为整数"))?;
    let s = d.inputs.string(2);
    if n <= 0 {
        return Ok(Value::Str(String::new()));
    }
    let runes: Vec<char> = s.chars().collect();
    let n = (n as usize).min(runes.len());
    Ok(Value::Str(runes[..n].iter().collect()))
}

/// 内置函数「取后字符」实现。
pub(crate) fn take_suffix_chars(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = int_ok(d, 1).ok_or_else(|| super::err("参数1所需为整数"))?;
    let s = d.inputs.string(2);
    if n <= 0 {
        return Ok(Value::Str(String::new()));
    }
    let runes: Vec<char> = s.chars().collect();
    let l = runes.len();
    let n = (n as usize).min(l);
    Ok(Value::Str(runes[l - n..].iter().collect()))
}

/// 内置函数「截取前」实现。
pub(crate) fn take_prefix_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let n = int_ok(d, 2)
        .ok_or_else(|| super::err("参数2所需为整数"))?
        .max(0) as usize;
    Ok(Value::Str(byte_slice(&s, n, None)))
}

/// 内置函数「截取后」实现。
pub(crate) fn take_suffix_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let n = int_ok(d, 2)
        .ok_or_else(|| super::err("参数2所需为整数"))?
        .max(0) as usize;
    Ok(Value::Str(byte_slice(
        &s,
        0,
        Some(s.len().saturating_sub(n)),
    )))
}

/// 内置函数「替换」实现。
pub(crate) fn replace_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let s = d.inputs.string(1);
    let from = d.inputs.string(2);
    let to = d.inputs.string(3);
    if d.inputs.len_ok(&["4"]) {
        let num = match d.inputs.string(4).parse::<i64>() {
            Ok(v) => v,
            Err(_) => return Err(super::err("非数字")),
        };
        let res = if num < 0 {
            s.replace(&from, &to)
        } else {
            s.replacen(&from, &to, num as usize)
        };
        return Ok(Value::Str(res));
    }
    Ok(Value::Str(s.replace(&from, &to)))
}

/// 内置函数「分割」实现。
pub(crate) fn split_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let sep = d.inputs.string(1);
    let s = d.inputs.string(2);
    let parts = if d.inputs.len_ok(&["3"]) {
        let z = int_ok(d, 3).unwrap_or(0);
        go_split_n(&s, &sep, z)
    } else {
        Some(go_split(&s, &sep))
    };
    let v = match parts {
        Some(p) => J::Array(p.into_iter().map(J::String).collect()),
        None => J::Null,
    };
    Ok(Value::Str(go_json_marshal_j(&v)))
}

/// 内置函数「分割匹配」实现。
pub(crate) fn split_contains(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let parts = go_split(&d.inputs.string(2), &d.inputs.string(1));
    let is_str = d.inputs.string(3);
    Ok(Value::Bool(parts.iter().any(|p| p == &is_str)))
}

/// 内置函数「字符切片」实现。
pub(crate) fn char_slice(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let arr: Vec<J> = d
        .inputs
        .string(1)
        .chars()
        .map(|c| J::String(c.to_string()))
        .collect();
    Ok(Value::Str(format!(
        "{}\n",
        marshal_j(&J::Array(arr), false)
    )))
}

/// 内置函数「大写字母」实现。
pub(crate) fn to_upper(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(d.inputs.string(1).to_uppercase()))
}

/// 内置函数「小写字母」实现。
pub(crate) fn to_lower(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(d.inputs.string(1).to_lowercase()))
}

/// 内置函数「数字格式化」实现。
pub(crate) fn format_number(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let mut ftype = 'f';
    if d.inputs.len_ok(&["3"]) {
        let s = d.inputs.string(3);
        match s.as_str() {
            "b" | "e" | "E" | "f" | "g" | "G" => {
                ftype = s.chars().next().unwrap_or('f');
            }
            _ => return Err(super::err("参数3未知格式")),
        }
    }
    let ff = match float_ok(d, 1) {
        Some(v) => v,
        None => return Err(super::err("参数1非数字")),
    };
    let fff = match int_ok(d, 2) {
        Some(v) => v,
        None => return Err(super::err("参数2非数字")),
    };
    Ok(Value::Str(go_format_float(ff, ftype, fff)))
}

/// 内置函数「数字转中文」实现。
pub(crate) fn number_to_chinese(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(num_to_string(&plain_number_arg(d))))
}

/// 内置函数「数字转中文单位」实现。
pub(crate) fn number_to_chinese_unit(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(number_to_unit(&plain_number_arg(d))))
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[test]
    fn repeat_matches_native_golden() {
        let rep = |a: &str| run(&format!("\n[f]main\n$复读 {}$\n", a));
        assert_eq!(rep("ab 3"), "ababab");
        assert_eq!(rep("ab"), "abab");
        assert_eq!(rep("ab 0"), "");
        assert_eq!(rep("ab -5"), "");
        assert_eq!(rep("ab xyz"), "abab");
        assert_eq!(rep("阿"), "阿阿");
        assert_eq!(rep("ab +2"), "abab");
        assert_eq!(rep("ab 2.5"), "abab");
        assert_eq!(rep("ab 007"), "ababababababab");
        assert_eq!(rep("ab 99999999999999999999"), "abab");
        assert_eq!(rep("ab ٣"), "abab");
    }

    #[test]
    fn number_to_chinese_unlimited() {
        let cn = |a: &str| run(&format!("\n[f]main\n$数字转中文 {}$\n", a));
        assert_eq!(cn("0"), "零");
        assert_eq!(cn("0.5"), "零点五");
        assert_eq!(cn("-0.5"), "负零点五");
        assert_eq!(cn("1024"), "一千零二十四");
        assert_eq!(cn("10000"), "一万");
        assert_eq!(cn("123456"), "十二万三千四百五十六");
        assert_eq!(cn("100001234"), "一亿零一千二百三十四");
        assert_eq!(cn("-100001234"), "负一亿零一千二百三十四");
        assert_eq!(cn("1e48"), "一极");
        assert_eq!(cn("1e68"), "一无量大数");
        assert_eq!(cn("1e72"), "一万无量大数");
        assert_eq!(cn("1e136"), "一无量大数无量大数");
        assert_eq!(
            cn("1e1000"),
            format!("一极{}", "无量大数".repeat(14))
        );
    }

    #[test]
    fn number_to_chinese_unit_keeps_digits() {
        let cn = |a: &str| run(&format!("\n[f]main\n$数字转中文单位 {}$\n", a));
        assert_eq!(cn("0"), "0");
        assert_eq!(cn("999"), "999");
        assert_eq!(cn("12345"), "1.23万");
        assert_eq!(cn("123456"), "12.3万");
        assert_eq!(cn("1234567"), "123万");
        assert_eq!(cn("120000"), "12万");
        assert_eq!(cn("12345678"), "1230万");
        assert_eq!(cn("123456789"), "1.23亿");
        assert_eq!(cn("99999999"), "1亿");
        assert_eq!(cn("-123456"), "-12.3万");
        assert_eq!(cn("1e72"), "1万无量大数");
    }

    #[test]
    fn cut_before_and_after_bytes() {
        let before = |a: &str| run(&format!("\n[f]main\n$截取前 {}$\n", a));
        assert_eq!(before("stripped_oak 9"), "oak");
        assert_eq!(before("oak_log 4"), "log");
        assert_eq!(before("oak 0"), "oak");

        let after = |a: &str| run(&format!("\n[f]main\n$截取后 {}$\n", a));
        assert_eq!(after("oak_log 4"), "oak");
        assert_eq!(after("crimson_hyphae 7"), "crimson");
        assert_eq!(after("oak 4"), "");
        assert_eq!(after("oak 0"), "oak");
    }

    #[test]
    fn range_matches_native_golden() {
        let rng = |a: &str| run(&format!("\n[f]main\n$范围 {}$\n", a));
        assert_eq!(rng("1 5"), "[1,2,3,4,5]");
        assert_eq!(rng("3 3"), "[3]");
        assert_eq!(rng("0 0"), "[0]");
        assert_eq!(rng("-2 1"), "[-2,-1,0,1]");
        assert!(rng("5 1").contains("范围最小值不能大于最大值"));
        for bad in [
            "a 5",
            "1 b",
            "1 1.0",
            "1 99999999999999999999",
            "99999999999999999999 1",
        ] {
            let out = rng(bad);
            assert!(
                out.contains("范围参数须为整数"),
                "{bad} 应报错，实际 {out:?}"
            );
        }
    }
}
