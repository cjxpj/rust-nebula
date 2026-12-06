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

/// 解析条件表达式（带进程级缓存）。解析失败不缓存。
pub fn parse_cached(condition: &str) -> Result<Arc<Vec<IfExpr>>, String> {
    if let Some(v) = parse_cache().lock().unwrap().get(condition) {
        return Ok(v.clone());
    }
    let items = Arc::new(parse(condition)?);
    parse_cache()
        .lock()
        .unwrap()
        .insert(condition.to_string(), items.clone());
    Ok(items)
}

/// 以已解析的条件求值。resolve 把操作数解析为字符串值。
pub fn eval_parsed(parsed: &[IfExpr], resolve: &dyn Fn(&str) -> String) -> bool {
    let mut b = String::with_capacity(parsed.len());
    for p in parsed {
        if !p.text.is_empty() {
            b.push_str(&p.text);
            continue;
        }
        let a = resolve(&p.a);
        if p.b.is_empty() {
            match a.as_str() {
                "true" | "1" => b.push('1'),
                "false" | "0" => b.push('0'),
                _ => {}
            }
            continue;
        }
        let c = resolve(&p.c);
        if eval_cmp(&a, &c, &p.b) {
            b.push('1');
        } else {
            b.push('0');
        }
    }
    eval_expression(&b)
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
            // `&&` / `||` 与单个 `&` / `|` 都是逻辑符，连续同符号按一个处理。
            let mut end = i + 1;
            while c != b'(' && c != b')' && end < input_len && bytes[end] == c {
                end += 1;
            }
            tokens.push(Token {
                typ: TokType::Jump,
                value: (c as char).to_string(),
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

struct ExprParser<'a> {
    expr: &'a [u8],
    idx: usize,
}

impl<'a> ExprParser<'a> {
    fn parse_or(&mut self) -> bool {
        let mut left = self.parse_and();
        while self.idx < self.expr.len() && self.expr[self.idx] == b'|' {
            self.idx += 1;
            let right = self.parse_and();
            left = left || right;
        }
        left
    }

    fn parse_and(&mut self) -> bool {
        let mut left = self.parse_not();
        while self.idx < self.expr.len() && self.expr[self.idx] == b'&' {
            self.idx += 1;
            let right = self.parse_not();
            left = left && right;
        }
        left
    }

    fn parse_not(&mut self) -> bool {
        if self.idx < self.expr.len() && self.expr[self.idx] == b'!' {
            self.idx += 1;
            return !self.parse_not();
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> bool {
        if self.idx >= self.expr.len() {
            return false;
        }
        match self.expr[self.idx] {
            b'1' => {
                self.idx += 1;
                true
            }
            b'0' => {
                self.idx += 1;
                false
            }
            b'(' => {
                self.idx += 1;
                let v = self.parse_or();
                if self.idx < self.expr.len() && self.expr[self.idx] == b')' {
                    self.idx += 1;
                }
                v
            }
            _ => false,
        }
    }
}

fn eval_expression(expression: &str) -> bool {
    let mut p = ExprParser {
        expr: expression.as_bytes(),
        idx: 0,
    };
    p.parse_or()
}

fn cmp_num_or_str(a: &str, c: &str, op: &str) -> bool {
    if let (Ok(x), Ok(y)) = (a.parse::<f64>(), c.parse::<f64>()) {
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
        "==" => crate::util::json_structures_equal(a, c).unwrap_or_else(|| a == c),
        "!=" => crate::util::json_structures_equal(a, c)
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
