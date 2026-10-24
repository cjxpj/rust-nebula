//! 字符串类内置函数。

use super::reg;
use crate::inputs::DicInputs;
use crate::value::Value;
use serde_json::Value as J;

// ============================ 参数辅助 ============================

/// 取整数参数（整数或可解析字符串）。
fn int_ok(d: &DicInputs, i: usize) -> Option<i64> {
    match d.inputs.get(i) {
        Some(Value::Int(n)) => Some(*n),
        Some(Value::Float(f)) => Some(*f as i64),
        Some(Value::Str(s)) => s.parse::<i64>().ok(),
        _ => None,
    }
}

/// 取浮点参数（浮点/整数或可解析字符串）。
fn float_ok(d: &DicInputs, i: usize) -> Option<f64> {
    match d.inputs.get(i) {
        Some(Value::Float(f)) => Some(*f),
        Some(Value::Int(n)) => Some(*n as f64),
        Some(Value::Str(s)) => s.parse::<f64>().ok(),
        _ => None,
    }
}

// ============================ JSON / 数值格式化 ============================

/// 修正 Rust `{:e}` 输出的指数格式（`e+06`/`e-07`）。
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

/// `g`/`G` 格式的近似实现。
fn go_g(f: f64, prec: i64, upper: bool) -> String {
    if f == 0.0 {
        return if prec >= 0 {
            // 'f' 路径，保留 prec 位有效小数
            let after = (prec - 1).max(0);
            format!("{:.*}", after as usize, f)
        } else {
            "0".to_string()
        };
    }
    let mut p = prec;
    if p < 0 {
        // 最短表示：以 6 位有效数字决定用 e 还是 f
        let exp = f.abs().log10().floor() as i32;
        if exp < -4 || exp >= 6 {
            return go_format_float(f, if upper { 'E' } else { 'e' }, -1);
        }
        return crate::util::fmt_float(f);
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
                crate::util::fmt_float(f)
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
        _ => crate::util::fmt_float(f),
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

/// JSON 字符串字面量。`html` 为 true 时转义 `<`/`>`/`&`。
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
            // map 的键按字典序排序输出。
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

/// 序列化 `serde_json::Value`（HTML 转义 + 键排序）。
pub(crate) fn go_json_marshal_j(v: &J) -> String {
    marshal_j(v, true)
}

// ============================ 字符串分割 ============================

fn go_split(s: &str, sep: &str) -> Vec<String> {
    if sep.is_empty() {
        return s.chars().map(|c| c.to_string()).collect();
    }
    s.split(sep).map(|x| x.to_string()).collect()
}

/// `n == 0` 返回 `None`。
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

// ============================ 数字转中文 ============================

fn num_to_string(s0: &str) -> String {
    let num_map = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let unit_small = ["", "十", "百", "千"];
    let unit_big = [
        "", "万", "亿", "兆", "京", "垓", "秭", "穰", "沟", "涧", "正", "载",
    ];
    let get_big_unit = |idx: usize| -> String {
        if idx < unit_big.len() {
            unit_big[idx].to_string()
        } else {
            format!("万^{}", idx)
        }
    };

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

    let mut result = String::new();
    if is_negative {
        result.push('负');
    }

    let bytes = integer_part.as_bytes();
    let len = bytes.len();
    let group_count = (len + 3) / 4;
    let mut parts: Vec<String> = vec![String::new(); group_count];

    for g in 0..group_count {
        let start = if len >= (g + 1) * 4 {
            len - (g + 1) * 4
        } else {
            0
        };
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
            group_str.push_str(&get_big_unit(g));
        }
        parts[group_count - g - 1] = group_str;
    }

    let mut final_str: String = parts.concat();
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

// ============================ 注册 ============================

pub fn register() {
    // ---------- 长度 ----------
    // 文本长度（rune 数）
    reg("文本长度", 1, false, |d| {
        Ok(Value::Str(d.inputs.string(1).chars().count().to_string()))
    });
    // 长度（字节数）
    reg("长度", 1, false, |d| {
        Ok(Value::Str(d.inputs.string(1).len().to_string()))
    });

    // ---------- 复读 ----------
    // `复读` 已迁移为词库库实现（引擎自带库 `lib/字符串工具.n`，自动引入），此处不再注册。

    // ---------- 去除左右/左/右 ----------
    reg("去除左右", 2, false, |d| {
        let s = d.inputs.string(1);
        if d.inputs.len_ok(&["2"]) {
            let cut = d.inputs.string(2);
            Ok(Value::Str(s.trim_matches(|c| cut.contains(c)).to_string()))
        } else {
            Ok(Value::Str(s.trim().to_string()))
        }
    });
    reg("去除左", 2, false, |d| {
        let s = d.inputs.string(1);
        let cut = d.inputs.string_default(2, " ");
        Ok(Value::Str(
            s.trim_start_matches(|c| cut.contains(c)).to_string(),
        ))
    });
    reg("去除右", 2, false, |d| {
        let s = d.inputs.string(1);
        let cut = d.inputs.string_default(2, " ");
        Ok(Value::Str(
            s.trim_end_matches(|c| cut.contains(c)).to_string(),
        ))
    });

    // ---------- 字符拼接 ----------
    reg("字符拼接", 2, false, |d| {
        let sep = d.inputs.string(1);
        // 原样 JSON 框存下的字符串数组直接使用，省去「序列化 → 解析」。
        let arr: Vec<String> = match d.inputs.get(2) {
            Some(Value::List(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for v in items.iter() {
                    match v {
                        Value::Str(s) => out.push(s.clone()),
                        // 与 JSON 文本解析一致：元素不是字符串时整体视为失败。
                        _ => return Ok(Value::Str(String::new())),
                    }
                }
                out
            }
            _ => match serde_json::from_str(&d.inputs.string(2)) {
                Ok(a) => a,
                Err(_) => return Ok(Value::Str(String::new())),
            },
        };
        Ok(Value::Str(arr.join(&sep)))
    });

    // ---------- 查找字 ----------
    reg("查找字", 2, false, |d| {
        let s = d.inputs.string(1);
        let sub = d.inputs.string(2);
        let idx = s.find(&sub).map(|i| i as i64).unwrap_or(-1);
        Ok(Value::Str(idx.to_string()))
    });

    // ---------- 取中间 ----------
    reg("取中间", 3, false, |d| {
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
    });

    // ---------- 首末之间 ----------
    // 首末之间 <文本> <起> <止>：取「首个起字符串」到「末个止字符串」之间（含两端）。
    // 用于从含前后缀字节的明文里截出内嵌 JSON（如飞书事件解密）。
    reg("首末之间", 3, false, |d| {
        let s = d.inputs.string(1);
        let start = d.inputs.string(2);
        let end = d.inputs.string(3);
        match (s.find(&start), s.rfind(&end)) {
            (Some(a), Some(b)) if !end.is_empty() && b + end.len() >= a + start.len() => {
                Ok(Value::Str(s[a..b + end.len()].to_string()))
            }
            _ => Ok(Value::Str(String::new())),
        }
    });

    // ---------- 截取 ----------
    reg("截取", 3, false, |d| {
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
            let length = int_ok(d, 3).unwrap_or((str_len - start) as i64);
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
    });

    // ---------- 取前字符 / 取后字符 ----------
    reg("取前字符", 2, false, |d| {
        let n = int_ok(d, 1).unwrap_or(1);
        let s = d.inputs.string(2);
        if n <= 0 {
            return Ok(Value::Str(String::new()));
        }
        let runes: Vec<char> = s.chars().collect();
        let n = (n as usize).min(runes.len());
        Ok(Value::Str(runes[..n].iter().collect()))
    });
    reg("取后字符", 2, false, |d| {
        let n = int_ok(d, 1).unwrap_or(1);
        let s = d.inputs.string(2);
        if n <= 0 {
            return Ok(Value::Str(String::new()));
        }
        let runes: Vec<char> = s.chars().collect();
        let l = runes.len();
        let n = (n as usize).min(l);
        Ok(Value::Str(runes[l - n..].iter().collect()))
    });

    // ---------- 替换 ----------
    reg("替换", 4, false, |d| {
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
    });

    // ---------- 分割 ----------
    reg("分割", 3, false, |d| {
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
    });

    // ---------- 分割匹配 ----------
    reg("分割匹配", 3, false, |d| {
        let parts = go_split(&d.inputs.string(2), &d.inputs.string(1));
        let is_str = d.inputs.string(3);
        if parts.iter().any(|p| p == &is_str) {
            Ok(Value::Str("true".to_string()))
        } else {
            Ok(Value::Str("false".to_string()))
        }
    });

    // ---------- 字符切片 ----------
    reg("字符切片", 1, false, |d| {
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
    });

    // ---------- 大写 / 小写 ----------
    reg("大写字母", 1, false, |d| {
        Ok(Value::Str(d.inputs.string(1).to_uppercase()))
    });
    reg("小写字母", 1, false, |d| {
        Ok(Value::Str(d.inputs.string(1).to_lowercase()))
    });

    // ---------- 中文转拼音 / 炫酷文字 ----------
    // 由 builtins/extra.rs 实现并注册（同名覆盖）；此处不再注册占位。

    // ---------- 数字格式化 ----------
    reg("数字格式化", 3, false, |d| {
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
    });

    // ---------- 数字转中文 ----------
    reg("数字转中文", 1, false, |d| {
        Ok(Value::Str(num_to_string(&d.inputs.string(1))))
    });

    // ---------- 范围 ----------
    // `范围` 已迁移为词库库实现（引擎自带库 `lib/字符串工具.n`，自动引入），此处不再注册。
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
        // `复读` 已迁移为词库库（引擎自带库 `lib/字符串工具.n`），含缺省/非数字/非正数边界。
        let rep = |a: &str| run(&format!("\n[f]main\n$复读 {}$\n", a));
        assert_eq!(rep("ab 3"), "ababab");
        assert_eq!(rep("ab"), "abab"); // 缺省次数 → 2
        assert_eq!(rep("ab 0"), "");
        assert_eq!(rep("ab -5"), "");
        assert_eq!(rep("ab xyz"), "abab"); // 非数字 → 2
        assert_eq!(rep("阿"), "阿阿");
        assert_eq!(rep("ab +2"), "abab");
        assert_eq!(rep("ab 2.5"), "abab");
        assert_eq!(rep("ab 007"), "ababababababab");
        // 超出 i64 / 非 ASCII 数字：对齐原生「解析失败→默认 2」。
        assert_eq!(rep("ab 99999999999999999999"), "abab");
        assert_eq!(rep("ab ٣"), "abab");
    }

    #[test]
    fn range_matches_native_golden() {
        // `范围` 已迁移为词库库（引擎自带库 `lib/字符串工具.n`），含非法/逆序/单点边界。
        let rng = |a: &str| run(&format!("\n[f]main\n$范围 {}$\n", a));
        assert_eq!(rng("1 5"), "[1,2,3,4,5]");
        assert_eq!(rng("5 1"), ""); // 逆序 → 空
        assert_eq!(rng("3 3"), "[3]");
        assert_eq!(rng("0 0"), "[0]");
        assert_eq!(rng("a 5"), ""); // 非法 → 空
        assert_eq!(rng("1 b"), "");
        assert_eq!(rng("-2 1"), "[-2,-1,0,1]");
        assert_eq!(rng("1 1.0"), "");
        // 超出 i64：对齐原生「解析失败→空」。
        assert_eq!(rng("1 99999999999999999999"), "");
        assert_eq!(rng("99999999999999999999 1"), "");
    }
}
