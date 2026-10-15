//! 正则类内置函数。

use super::reg;
use crate::builtins::string::go_json_marshal_j;
use crate::value::Value;
use serde_json::Value as J;

pub fn register() {
    // 正则 <正则> <文本>：返回左首个匹配的子匹配数组（无匹配返回 null）。
    reg("正则", 2, false, |d| {
        let pattern = d.inputs.string(1);
        let text = d.inputs.string(2);
        let re = match regex::Regex::new(&pattern) {
            Ok(r) => r,
            Err(_) => return Ok(Value::Str(String::new())),
        };
        let v = match re.captures(&text) {
            Some(caps) => {
                let arr: Vec<J> = (0..caps.len())
                    .map(|i| {
                        J::String(
                            caps.get(i)
                                .map(|m| m.as_str().to_string())
                                .unwrap_or_default(),
                        )
                    })
                    .collect();
                J::Array(arr)
            }
            None => J::Null,
        };
        Ok(Value::Str(go_json_marshal_j(&v)))
    });

    // 正则转义 <文本>：转义正则元字符。
    reg("正则转义", 1, false, |d| {
        let s = d.inputs.string(1);
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if matches!(
                c,
                '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
            ) {
                out.push('\\');
            }
            out.push(c);
        }
        Ok(Value::Str(out))
    });

    // 正则匹配 <正则> <文本>：整体匹配返回 "true"/"false"。
    reg("正则匹配", 2, false, |d| {
        let pattern = format!("^{}$", d.inputs.string(1));
        let text = d.inputs.string(2);
        let re = match regex::Regex::new(&pattern) {
            Ok(r) => r,
            Err(e) => return Err(super::err(e.to_string())),
        };
        if re.is_match(&text) {
            Ok(Value::Str("true".to_string()))
        } else {
            Ok(Value::Str("false".to_string()))
        }
    });

    // 正则替换 <源> <正则> <替换> [次数]
    reg("正则替换", 4, false, |d| {
        if !d.inputs.len_ok(&["3", "4"]) {
            return Ok(Value::Str(String::new()));
        }
        let src = d.inputs.string(1);
        let pattern = d.inputs.string(2);
        let repl = d.inputs.string(3);
        let re = match regex::Regex::new(&pattern) {
            Ok(r) => r,
            Err(_) => return Err(super::err("正则表达式错误")),
        };

        if d.inputs.len_ok(&["4"]) {
            let n = match d.inputs.string(4).parse::<i64>() {
                Ok(v) => v,
                Err(_) => return Err(super::err("非数字")),
            };
            if n <= 0 {
                return Ok(Value::Str(src));
            }
            let mut res = src;
            for _ in 0..n {
                let (s0, s1) = match re.find(&res) {
                    Some(m) => (m.start(), m.end()),
                    None => break,
                };
                let replaced = re.replace(&res[s0..s1], repl.as_str()).to_string();
                res = format!("{}{}{}", &res[..s0], replaced, &res[s1..]);
            }
            return Ok(Value::Str(res));
        }

        Ok(Value::Str(re.replace_all(&src, repl.as_str()).to_string()))
    });
}
