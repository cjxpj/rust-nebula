//! 条件表达式求值。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;

/// 一条解析后的判断项：`text` 非空表示括号/逻辑符号，否则为操作数或比较。
pub struct IfExpr {
    pub a: String,
    pub b: String,
    pub c: String,
    pub text: String,
}

/// 条件解析缓存：同一条件串（循环中每轮重复求值）只 lex 一次。
/// 此处缓存解析结果，热路径只需逐项求值操作数。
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

/// 以已解析的条件求值。`resolve` 把操作数解析为字符串值。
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

fn space_wrapped_len(s: &str, i: usize, words: &[&str]) -> usize {
    let b = s.as_bytes();
    if i >= b.len() || b[i] != b' ' {
        return 0;
    }
    let rest = &s[i + 1..];
    for w in words {
        if rest.starts_with(w) {
            let l = w.len();
            if i + 1 + l < b.len() && b[i + 1 + l] == b' ' {
                return 1 + l + 1;
            }
        }
    }
    0
}

fn cn_logic_word_len(s: &str, i: usize) -> usize {
    space_wrapped_len(s, i, &["或者", "并且", "或", "且"])
}

fn cn_cmp_word_len(s: &str, i: usize) -> usize {
    space_wrapped_len(
        s,
        i,
        &["大于等于", "小于等于", "不等于", "等于", "大于", "小于"],
    )
}

fn cn_cmp_op(w: &str) -> &'static str {
    match w {
        "等于" => "==",
        "不等于" => "!=",
        "大于" => ">",
        "小于" => "<",
        "大于等于" => ">=",
        "小于等于" => "<=",
        _ => "",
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
            tokens.push(Token {
                typ: TokType::Jump,
                value: (c as char).to_string(),
            });
            last_was_operand = c == b')';
            i += 1;
        } else if cn_logic_word_len(input, i) > 0 {
            let wlen = cn_logic_word_len(input, i);
            let w = &input[i + 1..i + wlen - 1];
            tokens.push(Token {
                typ: TokType::Jump,
                value: if w == "或" || w == "或者" {
                    "|"
                } else {
                    "&"
                }
                .to_string(),
            });
            last_was_operand = false;
            i += wlen;
        } else if cn_cmp_word_len(input, i) > 0 {
            let wlen = cn_cmp_word_len(input, i);
            let w = &input[i + 1..i + wlen - 1];
            tokens.push(Token {
                typ: TokType::Op,
                value: cn_cmp_op(w).to_string(),
            });
            last_was_operand = false;
            i += wlen;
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
            let start = i;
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
                && cn_logic_word_len(input, i) == 0
                && cn_cmp_word_len(input, i) == 0
            {
                i += 1;
            }
            tokens.push(Token {
                typ: TokType::Operand,
                value: input[start..i].to_string(),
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
        "==" => a == c,
        "!=" => a != c,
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

/// 求值条件表达式。`resolve` 把操作数解析为字符串值。
pub fn eval(condition: &str, resolve: &dyn Fn(&str) -> String) -> Result<bool, String> {
    let parsed = parse_cached(condition)?;
    Ok(eval_parsed(&parsed, resolve))
}
