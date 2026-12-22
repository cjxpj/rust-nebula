use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;

pub struct IfExpr {
    pub a: String,
    pub b: String,
    pub c: String,
    pub text: String,
}

/// 条件解析缓存：同一条件串（循环中每轮重复求值）只 lex 一次。
fn parse_cache() -> &'static Mutex<HashMap<String, Arc<Vec<IfExpr>>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Vec<IfExpr>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 缓存上限：动态拼接的条件串不能无限占内存，超限时整体清空（只是重新解析）。
const PARSE_CACHE_LIMIT: usize = 4096;

/// 解析条件表达式（带进程级缓存）。解析失败不缓存。
pub fn parse_cached(condition: &str) -> Result<Arc<Vec<IfExpr>>, String> {
    if let Some(v) = parse_cache().lock().unwrap().get(condition) {
        return Ok(v.clone());
    }
    let items = Arc::new(parse(condition)?);
    let mut cache = parse_cache().lock().unwrap();
    if cache.len() >= PARSE_CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(condition.to_string(), items.clone());
    Ok(items)
}

/// 以已解析的条件求值。resolve 把操作数解析为字符串值。
///
/// `&&` / `||` 短路：左侧已能决定结果时，右侧不再 resolve（不触发函数调用等副作用）。
/// 单字符 `&` / `|` 保持旧行为，两侧都要求值。
pub fn eval_parsed(parsed: &[IfExpr], resolve: &dyn Fn(&str) -> String) -> bool {
    let mut ev = CondEval {
        items: parsed,
        idx: 0,
        resolve,
    };
    ev.parse_or(false)
}

/// 条件求值器。`skip` 为真时只推进 token 而不 resolve，用于短路掉右侧子树。
struct CondEval<'a> {
    items: &'a [IfExpr],
    idx: usize,
    resolve: &'a dyn Fn(&str) -> String,
}

impl<'a> CondEval<'a> {
    fn peek_text(&self) -> Option<&str> {
        self.items
            .get(self.idx)
            .map(|e| e.text.as_str())
            .filter(|s| !s.is_empty())
    }

    fn parse_or(&mut self, skip: bool) -> bool {
        let mut left = self.parse_and(skip);
        while let Some(op) = self.peek_text() {
            if op != "||" && op != "|" {
                break;
            }
            let short = op == "||";
            self.idx += 1;
            let skip_right = skip || (short && left);
            let right = self.parse_and(skip_right);
            left = left || right;
        }
        left
    }

    fn parse_and(&mut self, skip: bool) -> bool {
        let mut left = self.parse_not(skip);
        while let Some(op) = self.peek_text() {
            if op != "&&" && op != "&" {
                break;
            }
            let short = op == "&&";
            self.idx += 1;
            let skip_right = skip || (short && !left);
            let right = self.parse_not(skip_right);
            left = left && right;
        }
        left
    }

    fn parse_not(&mut self, skip: bool) -> bool {
        if self.peek_text() == Some("!") {
            self.idx += 1;
            return !self.parse_not(skip);
        }
        self.parse_primary(skip)
    }

    fn parse_primary(&mut self, skip: bool) -> bool {
        if self.peek_text() == Some("(") {
            self.idx += 1;
            let v = self.parse_or(skip);
            if self.peek_text() == Some(")") {
                self.idx += 1;
            }
            return v;
        }
        let Some(e) = self.items.get(self.idx) else {
            return false;
        };
        self.idx += 1;
        if skip {
            return false;
        }
        let a = (self.resolve)(&e.a);
        if e.b.is_empty() {
            matches!(a.as_str(), "true" | "1")
        } else {
            let c = (self.resolve)(&e.c);
            eval_cmp(&a, &c, &e.b)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum TokType {
    Operand,
    Op,
    Jump,
}

struct Token {
    typ: TokType,
    value: String,
}

fn parse(input: &str) -> Result<Vec<IfExpr>, String> {
    let input = input.trim();
    let bytes = input.as_bytes();
    let input_len = bytes.len();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0usize;
    let mut last_was_operand = false;

    while i < input_len {
        let c = bytes[i];
        if c == b'(' || c == b')' || c == b'&' || c == b'|' {
            // `&&` / `||` 短路，单个 `&` / `|` 不短路，必须以不同 token 保留。
            // 三个及以上连续同符号按双符号处理（等价于短路逻辑符）。
            let mut end = i + 1;
            while c != b'(' && c != b')' && end < input_len && bytes[end] == c {
                end += 1;
            }
            let value = if (c == b'&' || c == b'|') && end - i >= 2 {
                format!("{}{}", c as char, c as char)
            } else {
                (c as char).to_string()
            };
            tokens.push(Token {
                typ: TokType::Jump,
                value,
            });
            last_was_operand = c == b')';
            i = end;
        } else if c == b'=' || c == b'!' || c == b'>' || c == b'<' || c == b'~' {
            if i + 1 < input_len && bytes[i + 1] == b'=' {
                tokens.push(Token {
                    typ: TokType::Op,
                    value: input[i..i + 2].to_string(),
                });
                i += 2;
            } else if c == b'!' && !last_was_operand {
                tokens.push(Token {
                    typ: TokType::Jump,
                    value: "!".to_string(),
                });
                i += 1;
            } else {
                tokens.push(Token {
                    typ: TokType::Op,
                    value: (c as char).to_string(),
                });
                i += 1;
            }
            last_was_operand = false;
        } else if c == b' '
            && i + 3 < input_len
            && bytes[i + 1] == b'i'
            && bytes[i + 2] == b'n'
            && bytes[i + 3] == b' '
        {
            tokens.push(Token {
                typ: TokType::Op,
                value: input[i..i + 4].to_string(),
            });
            i += 4;
            last_was_operand = false;
        } else {
            let mut start = i;
            if !last_was_operand {
                while start < input_len && bytes[start] == b' ' {
                    start += 1;
                }
            }
            i = start;
            while i < input_len
                && bytes[i] != b'('
                && bytes[i] != b')'
                && bytes[i] != b'&'
                && bytes[i] != b'|'
                && bytes[i] != b'='
                && bytes[i] != b'!'
                && bytes[i] != b'>'
                && bytes[i] != b'<'
                && bytes[i] != b'~'
                && !(bytes[i] == b' '
                    && i + 3 < input_len
                    && bytes[i + 1] == b'i'
                    && bytes[i + 2] == b'n'
                    && bytes[i + 3] == b' ')
            {
                i += 1;
            }
            let mut end = i;
            while end > start && bytes[end - 1] == b' ' {
                end -= 1;
            }
            if end == start {
                continue;
            }
            tokens.push(Token {
                typ: TokType::Operand,
                value: input[start..end].to_string(),
            });
            last_was_operand = true;
        }
    }

    let mut out: Vec<IfExpr> = Vec::new();
    let mut die = 0;
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].typ {
            TokType::Operand => {
                let mut e = IfExpr {
                    a: tokens[i].value.clone(),
                    b: String::new(),
                    c: String::new(),
                    text: String::new(),
                };
                i += 1;
                if i < tokens.len() && tokens[i].typ == TokType::Op {
                    e.b = tokens[i].value.clone();
                    i += 1;
                    if i < tokens.len() && tokens[i].typ == TokType::Operand {
                        e.c = tokens[i].value.clone();
                        i += 1;
                    }
                }
                out.push(e);
            }
            TokType::Jump => {
                out.push(IfExpr {
                    a: String::new(),
                    b: String::new(),
                    c: String::new(),
                    text: tokens[i].value.clone(),
                });
                i += 1;
            }
            TokType::Op => {
                i += 1;
            }
        }
        die += 1;
        if die > 5000 {
            return Err(format!("条件表达式解析异常: {}", input));
        }
    }
    Ok(out)
}

fn cmp_num_or_str(a: &str, c: &str, op: &str) -> bool {
    if let (Some(x), Some(y)) = (
        crate::runtime::core::value::number::parse(a),
        crate::runtime::core::value::number::parse(c),
    ) {
        return match op {
            ">" => x > y,
            "<" => x < y,
            ">=" => x >= y,
            "<=" => x <= y,
            _ => false,
        };
    }
    match op {
        ">" => a > c,
        "<" => a < c,
        ">=" => a >= c,
        "<=" => a <= c,
        _ => false,
    }
}

fn eval_cmp(a: &str, c: &str, op: &str) -> bool {
    match op {
        " in " => contains_json(a, c),
        "~=" => {
            if let Ok(re) = Regex::new(&format!("^{}$", regex::escape(a))) {
                re.is_match(c)
            } else {
                false
            }
        }
        "==" => crate::runtime::core::value::convert::json_structures_equal(a, c).unwrap_or_else(|| a == c),
        "!=" => crate::runtime::core::value::convert::json_structures_equal(a, c)
            .map(|e| !e)
            .unwrap_or_else(|| a != c),
        ">=" | "<=" | "<" | ">" => cmp_num_or_str(a, c, op),
        "!" => a.len() == c.len(),
        _ => false,
    }
}

fn contains_json(a: &str, c: &str) -> bool {
    if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(a) {
        return arr.iter().any(|v| json_elem_equals(v, c));
    }
    if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(c) {
        return arr.iter().any(|v| json_elem_equals(v, a));
    }
    // 对象按键判断：`键 in 对象`；反向 `对象 in 键` 与列表一样按对称处理。
    if let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(c) {
        return obj.contains_key(a);
    }
    if let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(a) {
        return obj.contains_key(c);
    }
    false
}

fn json_elem_equals(v: &serde_json::Value, target: &str) -> bool {
    match v {
        serde_json::Value::String(s) => s == target,
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => serde_json::to_string(v)
            .map(|s| s == target)
            .unwrap_or(false),
        other => format!("{}", other) == target,
    }
}

/// 求值条件表达式。resolve 把操作数解析为字符串值。
pub fn eval(condition: &str, resolve: &dyn Fn(&str) -> String) -> Result<bool, String> {
    let parsed = parse_cached(condition)?;
    Ok(eval_parsed(&parsed, resolve))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::eval;

    #[test]
    fn logical_ops_short_circuit_but_bitwise_symbols_do_not() {
        let calls = Cell::new(0usize);
        let resolve = |s: &str| -> String {
            calls.set(calls.get() + 1);
            if s == "%右%" {
                "1".to_string()
            } else {
                s.to_string()
            }
        };

        calls.set(0);
        assert!(!eval("0&&%右%", &resolve).unwrap());
        assert_eq!(calls.get(), 1, "&& 左侧为假时右侧不应 resolve");

        calls.set(0);
        assert!(eval("1||%右%", &resolve).unwrap());
        assert_eq!(calls.get(), 1, "|| 左侧为真时右侧不应 resolve");

        calls.set(0);
        assert!(!eval("0&%右%", &resolve).unwrap());
        assert_eq!(calls.get(), 2, "单个 & 两侧都要 resolve");

        calls.set(0);
        assert!(eval("1|%右%", &resolve).unwrap());
        assert_eq!(calls.get(), 2, "单个 | 两侧都要 resolve");

        calls.set(0);
        assert!(eval("1&&%右%", &resolve).unwrap());
        assert_eq!(calls.get(), 2, "&& 左侧为真时右侧应 resolve");

        calls.set(0);
        assert!(eval("0||%右%", &resolve).unwrap());
        assert_eq!(calls.get(), 2, "|| 左侧为假时右侧应 resolve");

        calls.set(0);
        assert!(eval("!(0&&%右%)", &resolve).unwrap());
        assert_eq!(calls.get(), 1, "括号内短路仍生效");
    }
}
