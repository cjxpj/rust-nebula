use super::reg;
use crate::builtins::string::go_json_marshal_j;
use crate::base::regex_util;
use crate::runtime::core::value::Value;
use serde_json::Value as J;

pub fn register() {
    reg("正则", 2, false, |d| {
        let pattern = d.inputs.string(1);
        let text = d.inputs.string(2);
        if let Err(e) = regex_util::check_pattern(&pattern) {
            return Err(super::err(e));
        }
        if let Err(e) = regex_util::check_text(&text) {
            return Err(super::err(e));
        }
        let re = match regex_util::compile(&pattern) {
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

    // 返回文本中全部非重叠匹配（整串匹配文本）的 JSON 数组；无匹配返回 `[]`。
    reg("正则全部", 2, false, |d| {
        let pattern = d.inputs.string(1);
        let text = d.inputs.string(2);
        if let Err(e) = regex_util::check_pattern(&pattern) {
            return Err(super::err(e));
        }
        if let Err(e) = regex_util::check_text(&text) {
            return Err(super::err(e));
        }
        let re = match regex_util::compile(&pattern) {
            Ok(r) => r,
            Err(e) => return Err(super::err(e)),
        };
        let mut arr: Vec<J> = Vec::new();
        let mut size = 2usize;
        for m in re.find_iter(&text) {
            let s = m.as_str();
            size = size.saturating_add(s.len()).saturating_add(3);
            if size > regex_util::MAX_OUTPUT_BYTES {
                return Err(super::err(format!(
                    "正则全部结果过大：上限 {} 字节",
                    regex_util::MAX_OUTPUT_BYTES
                )));
            }
            arr.push(J::String(s.to_string()));
        }
        Ok(Value::Str(
            serde_json::to_string(&J::Array(arr)).unwrap_or_else(|_| "[]".to_string()),
        ))
    });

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

    reg("正则匹配", 2, false, |d| {
        let pattern = format!("^{}$", d.inputs.string(1));
        let text = d.inputs.string(2);
        if let Err(e) = regex_util::check_text(&text) {
            return Err(super::err(e));
        }
        let re = match regex_util::compile(&pattern) {
            Ok(r) => r,
            Err(e) => return Err(super::err(e)),
        };
        Ok(Value::Bool(re.is_match(&text)))
    });

    reg("正则替换", 4, false, |d| {
        if !d.inputs.len_ok(&["3", "4"]) {
            return Ok(Value::Str(String::new()));
        }
        let src = d.inputs.string(1);
        let pattern = d.inputs.string(2);
        let repl = d.inputs.string(3);
        if let Err(e) = regex_util::check_text(&src) {
            return Err(super::err(e));
        }
        let re = match regex_util::compile(&pattern) {
            Ok(r) => r,
            Err(e) => return Err(super::err(e)),
        };
        let limit = regex_util::replacement_limit();

        if d.inputs.len_ok(&["4"]) {
            let n = match d.inputs.string(4).parse::<i64>() {
                Ok(v) => v,
                Err(_) => return Err(super::err("非数字")),
            };
            if n <= 0 {
                return Ok(Value::Str(src));
            }
            let out = regex_util::replace_n_bounded(&re, &src, &repl, n as usize, limit)
                .map_err(super::err)?;
            return Ok(Value::Str(out));
        }

        let out = regex_util::replace_all_bounded(&re, &src, &repl, limit).map_err(super::err)?;
        Ok(Value::Str(out))
    });

    reg("正则命名", 2, false, |d| {
        let pattern = d.inputs.string(1);
        let text = d.inputs.string(2);
        if let Err(e) = regex_util::check_text(&text) {
            return Err(super::err(e));
        }
        let re = match regex_util::compile(&pattern) {
            Ok(r) => r,
            Err(e) => return Err(super::err(e)),
        };
        if re.capture_names().flatten().next().is_none() {
            return Err(super::err("正则命名：模式没有命名组"));
        }
        let caps = match re.captures(&text) {
            Some(c) => c,
            None => return Err(super::err("正则命名：无匹配")),
        };
        let mut map = serde_json::Map::new();
        for name in re.capture_names().flatten() {
            let val = caps
                .name(name)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            map.insert(name.to_string(), J::String(val));
        }
        Ok(Value::Str(go_json_marshal_j(&J::Object(map))))
    });
}
