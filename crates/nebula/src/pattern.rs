//! L11 模式匹配：解析与匹配引擎（零新依赖）。
//!
//! 支持的写法（与设计稿 4.9 对齐）：
//! - 通配：`_` 或空模式；
//! - 绑定：`%名%`，匹配成功后写入分支作用域；
//! - 字面量：带引号文本、数字、`真`/`假`/`空`；
//! - 对象：`{ "状态": 200, "数据": %数据% }`，按字段子集匹配；
//! - 列表：`[%首%, ..%其余%]`，`..` 收集剩余元素/字段；
//! - 范围：`1~9`、`1~`、`~9`（闭区间）；
//! - 正则：`~= 模式`；
//! - 或：`a | b`（顶层，引号/括号内不拆）。

use std::collections::HashMap;

use serde_json::Value as Json;

/// 编译后的模式。
#[derive(Debug, Clone, PartialEq)]
pub enum Pat {
    /// `_` 或空模式。
    Wild,
    /// `%名%`。
    Bind(String),
    /// 带引号文本或裸文本。
    Lit(String),
    Number(f64),
    Bool(bool),
    Null,
    /// 列表模式，第二项是 `..%剩余%` 的绑定名。
    List(Vec<Pat>, Option<String>),
    /// 对象模式（键值对，第二项是 `..%剩余%` 的绑定名）。
    Obj(Vec<(String, Pat)>, Option<String>),
    /// 闭区间；None 表示该侧无界。
    Range(Option<f64>, Option<f64>),
    /// `~= 模式`。
    Regex(String),
    /// `a | b`。
    Or(Vec<Pat>),
}

/// 是否为需要 Op::MatchPattern 的复杂模式。
pub fn looks_complex(text: &str) -> bool {
    let t = text.trim();
    t.starts_with('{') || t.starts_with('[') || t.starts_with("~=") || t.contains('~')
}

/// 拆分分支头里的 `模式 且 守卫表达式`（只在顶层、引号/括号外识别 `且`）。
pub fn split_guard(text: &str) -> (String, Option<String>) {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth -= 1,
            '且' if depth == 0 => {
                let pattern = text[..i].trim();
                let guard = text[i + ch.len_utf8()..].trim();
                if !pattern.is_empty() && !guard.is_empty() {
                    return (pattern.to_string(), Some(guard.to_string()));
                }
            }
            _ => {}
        }
    }
    (text.trim().to_string(), None)
}

/// 解析模式文本。
pub fn parse_pattern(text: &str) -> Result<Pat, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(Pat::Wild);
    }
    if let Some(rest) = t.strip_prefix("~=") {
        let re = rest.trim();
        if re.is_empty() {
            return Err("~= 后面缺少正则模式".to_string());
        }
        return Ok(Pat::Regex(re.to_string()));
    }
    let parts = split_top_level(t, '|');
    if parts.len() > 1 {
        let mut out = Vec::with_capacity(parts.len());
        for p in parts {
            out.push(parse_one(p.trim())?);
        }
        return Ok(Pat::Or(out));
    }
    parse_one(t)
}

fn parse_one(t: &str) -> Result<Pat, String> {
    if t.is_empty() || t == "_" {
        return Ok(Pat::Wild);
    }
    if t.len() > 2 && t.starts_with('%') && t.ends_with('%') {
        let name = t[1..t.len() - 1].trim();
        if name.is_empty() {
            return Err("绑定名不能为空".to_string());
        }
        return Ok(Pat::Bind(name.to_string()));
    }
    if t.starts_with('{') && t.ends_with('}') {
        return parse_obj(&t[1..t.len() - 1]);
    }
    if t.starts_with('[') && t.ends_with(']') {
        return parse_list(&t[1..t.len() - 1]);
    }
    if t.len() >= 2 && (t.starts_with('"') || t.starts_with('\'')) {
        let q = t.chars().next().unwrap();
        if t.ends_with(q) {
            let inner = &t[1..t.len() - 1];
            return Ok(Pat::Lit(unescape(inner, q)));
        }
    }
    match t {
        "真" => return Ok(Pat::Bool(true)),
        "假" => return Ok(Pat::Bool(false)),
        "空" | "null" | "nil" => return Ok(Pat::Null),
        _ => {}
    }
    if let Ok(n) = t.parse::<f64>() {
        return Ok(Pat::Number(n));
    }
    if let Some((lo, hi)) = split_range(t) {
        return Ok(Pat::Range(lo, hi));
    }
    Ok(Pat::Lit(t.to_string()))
}

fn unescape(inner: &str, q: char) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(x) => out.push(x),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    let _ = q;
    out
}

fn split_range(t: &str) -> Option<(Option<f64>, Option<f64>)> {
    if t.starts_with("~=") {
        return None;
    }
    let idx = t.find('~')?;
    if t[idx + 1..].contains('~') {
        return None;
    }
    let left = t[..idx].trim();
    let right = t[idx + 1..].trim();
    let lo = if left.is_empty() {
        None
    } else {
        Some(left.parse::<f64>().ok()?)
    };
    let hi = if right.is_empty() {
        None
    } else {
        Some(right.parse::<f64>().ok()?)
    };
    if lo.is_none() && hi.is_none() {
        return None;
    }
    Some((lo, hi))
}

fn parse_obj(inner: &str) -> Result<Pat, String> {
    let mut fields = Vec::new();
    let mut rest = None;
    for raw in split_top_level(inner, ',') {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        if let Some(name) = parse_rest(item) {
            rest = Some(name);
            continue;
        }
        let Some(colon) = find_top_level_colon(item) else {
            return Err(format!("对象模式字段缺少冒号：{item}"));
        };
        let key_raw = item[..colon].trim();
        let val_raw = item[colon + 1..].trim();
        if key_raw.is_empty() {
            return Err("对象模式字段名不能为空".to_string());
        }
        let key = unquote(key_raw);
        let pat = parse_pattern(val_raw)?;
        fields.push((key, pat));
    }
    Ok(Pat::Obj(fields, rest))
}

fn parse_list(inner: &str) -> Result<Pat, String> {
    let mut items = Vec::new();
    let mut rest = None;
    for raw in split_top_level(inner, ',') {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        if let Some(name) = parse_rest(item) {
            rest = Some(name);
            continue;
        }
        items.push(parse_pattern(item)?);
    }
    Ok(Pat::List(items, rest))
}

/// `..%名%` / `.._` / `..` -> Some(名)（空名表示只允许剩余、不绑定）。
fn parse_rest(item: &str) -> Option<String> {
    let t = item.strip_prefix("..")?;
    let t = t.trim();
    if t.is_empty() || t == "_" {
        return Some(String::new());
    }
    if t.len() >= 2 && t.starts_with('%') && t.ends_with('%') {
        return Some(t[1..t.len() - 1].trim().to_string());
    }
    Some(String::new())
}

fn find_top_level_colon(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth -= 1,
            ':' if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 {
        let q = t.chars().next().unwrap();
        if (q == '"' || q == '\'') && t.ends_with(q) {
            return unescape(&t[1..t.len() - 1], q);
        }
    }
    t.to_string()
}

/// 按顶层分隔符拆分（引号与 `{}[]()` 内的分隔符不拆）。
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '{' | '[' | '(' => {
                depth += 1;
                cur.push(ch);
            }
            '}' | ']' | ')' => {
                depth -= 1;
                cur.push(ch);
            }
            c if c == sep && depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out
}

fn json_text(v: &Json) -> String {
    match v {
        Json::String(s) => s.clone(),
        Json::Number(n) => n.to_string(),
        Json::Bool(b) => {
            if *b {
                "真".to_string()
            } else {
                "假".to_string()
            }
        }
        Json::Null => "空".to_string(),
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

fn as_f64(v: &Json) -> Option<f64> {
    match v {
        Json::Number(n) => n.as_f64(),
        Json::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// 匹配 `subject`；成功后把绑定写入 `binds`，失败不写入。
pub fn match_value(
    pat: &Pat,
    subject: &str,
    binds: &mut HashMap<String, String>,
) -> Result<bool, String> {
    let t = subject.trim();
    match serde_json::from_str::<Json>(t) {
        Ok(v) => match_json(pat, &v, binds),
        Err(_) => match_text(pat, subject, binds),
    }
}

fn match_json(pat: &Pat, v: &Json, binds: &mut HashMap<String, String>) -> Result<bool, String> {
    match pat {
        Pat::Wild => Ok(true),
        Pat::Bind(name) => {
            binds.insert(name.clone(), json_text(v));
            Ok(true)
        }
        Pat::Lit(s) => Ok(json_text(v) == *s || v.as_str() == Some(s.as_str())),
        Pat::Number(n) => Ok(as_f64(v).map(|x| x == *n).unwrap_or(false)),
        Pat::Bool(b) => Ok(v.as_bool() == Some(*b)),
        Pat::Null => Ok(v.is_null()),
        Pat::Range(lo, hi) => {
            let Some(x) = as_f64(v) else {
                return Ok(false);
            };
            Ok(lo.map(|l| x >= l).unwrap_or(true) && hi.map(|h| x <= h).unwrap_or(true))
        }
        Pat::Regex(re) => {
            let r = crate::regex_util::compile(re).map_err(|e| format!("正则无效：{e}"))?;
            Ok(r.is_match(&json_text(v)))
        }
        Pat::Or(alts) => {
            for alt in alts {
                let mut tmp = HashMap::new();
                if match_json(alt, v, &mut tmp)? {
                    binds.extend(tmp);
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Pat::List(items, rest) => {
            let Some(arr) = v.as_array() else {
                return Ok(false);
            };
            if arr.len() < items.len() {
                return Ok(false);
            }
            if rest.is_none() && arr.len() != items.len() {
                return Ok(false);
            }
            for (i, item) in items.iter().enumerate() {
                if !match_json(item, &arr[i], binds)? {
                    return Ok(false);
                }
            }
            if let Some(name) = rest {
                if !name.is_empty() {
                    let tail = Json::Array(arr[items.len()..].to_vec());
                    binds.insert(name.clone(), json_text(&tail));
                }
            }
            Ok(true)
        }
        Pat::Obj(fields, rest) => {
            let Some(obj) = v.as_object() else {
                return Ok(false);
            };
            for (key, p) in fields {
                let Some(field) = obj.get(key) else {
                    return Ok(false);
                };
                if !match_json(p, field, binds)? {
                    return Ok(false);
                }
            }
            if let Some(name) = rest {
                if !name.is_empty() {
                    let mut left = serde_json::Map::new();
                    for (k, val) in obj {
                        if !fields.iter().any(|(fk, _)| fk == k) {
                            left.insert(k.clone(), val.clone());
                        }
                    }
                    binds.insert(name.clone(), json_text(&Json::Object(left)));
                }
            }
            Ok(true)
        }
    }
}

fn match_text(
    pat: &Pat,
    subject: &str,
    binds: &mut HashMap<String, String>,
) -> Result<bool, String> {
    let s = subject.trim();
    match pat {
        Pat::Wild => Ok(true),
        Pat::Bind(name) => {
            binds.insert(name.clone(), subject.to_string());
            Ok(true)
        }
        Pat::Lit(lit) => Ok(s == lit),
        Pat::Number(n) => Ok(s.parse::<f64>().map(|x| x == *n).unwrap_or(false)),
        Pat::Bool(b) => Ok(if *b {
            s == "真" || s == "true"
        } else {
            s == "假" || s == "false"
        }),
        Pat::Null => Ok(s.is_empty() || s == "空" || s == "null"),
        Pat::Range(lo, hi) => {
            let Ok(x) = s.parse::<f64>() else {
                return Ok(false);
            };
            Ok(lo.map(|l| x >= l).unwrap_or(true) && hi.map(|h| x <= h).unwrap_or(true))
        }
        Pat::Regex(re) => {
            let r = crate::regex_util::compile(re).map_err(|e| format!("正则无效：{e}"))?;
            Ok(r.is_match(subject))
        }
        Pat::Or(alts) => {
            for alt in alts {
                let mut tmp = HashMap::new();
                if match_text(alt, subject, &mut tmp)? {
                    binds.extend(tmp);
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Pat::List(..) | Pat::Obj(..) => Ok(false),
    }
}
