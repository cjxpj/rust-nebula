//! TOML ⇄ JSON 内置函数。

use serde_json::{Map, Number, Value as J};

use super::err;
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

fn toml_to_json(value: &toml::Value) -> J {
    match value {
        toml::Value::String(text) => J::String(text.clone()),
        toml::Value::Integer(number) => J::Number(Number::from(*number)),
        toml::Value::Float(number) => Number::from_f64(*number).map(J::Number).unwrap_or(J::Null),
        toml::Value::Boolean(flag) => J::Bool(*flag),
        toml::Value::Datetime(time) => J::String(time.to_string()),
        toml::Value::Array(items) => J::Array(items.iter().map(toml_to_json).collect()),
        toml::Value::Table(table) => {
            let mut object = Map::new();
            for (key, item) in table {
                object.insert(key.clone(), toml_to_json(item));
            }
            J::Object(object)
        }
    }
}

/// `toml::Value::try_from` 不接受 null；先递归剔除 null。
fn json_to_toml(value: &J, path: &str) -> std::result::Result<toml::Value, String> {
    match value {
        J::Null => Err(format!("TOML生成：{path} 的值是 null，TOML 不支持 null")),
        J::Bool(flag) => Ok(toml::Value::Boolean(*flag)),
        J::Number(number) => {
            if let Some(n) = number.as_i64() {
                Ok(toml::Value::Integer(n))
            } else if let Some(f) = number.as_f64() {
                Ok(toml::Value::Float(f))
            } else {
                Err(format!("TOML生成：{path} 的数字超出 TOML 范围"))
            }
        }
        J::String(text) => Ok(toml::Value::String(text.clone())),
        J::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                out.push(json_to_toml(item, &format!("{path}[{index}]"))?);
            }
            Ok(toml::Value::Array(out))
        }
        J::Object(object) => {
            let mut table = toml::map::Map::new();
            for (key, item) in object {
                table.insert(key.clone(), json_to_toml(item, &format!("{path}.{key}"))?);
            }
            Ok(toml::Value::Table(table))
        }
    }
}

fn value_to_json(d: &DicInputs, index: usize) -> Result<J> {
    let value = d.inputs.get_cloned(index);
    match value {
        Value::Str(text) => {
            serde_json::from_str(&text).map_err(|e| err(format!("参数不是有效 JSON：{e}")))
        }
        other => Ok(crate::runtime::core::value::convert::value_to_json(&other)),
    }
}

/// TOML 字符串扫描状态。
#[derive(Clone, Copy, PartialEq, Eq)]
enum StringState {
    Normal,
    Basic,
    Literal,
    MultiBasic,
    MultiLiteral,
}

/// 字符串定界符状态机：逐字符扫描，行尾未闭合的定界符前缀保留到下一行，
/// 避免用 `matches(...).count() % 2` 数引号时漏判跨行拼接的 `"""` / `'''`。
struct StringScanner {
    state: StringState,
    /// 多行字符串内连续匹配到的定界符引号数（跨行保留）。
    run: usize,
    /// 基础字符串里的转义标记。
    escaped: bool,
}

impl StringScanner {
    fn new() -> Self {
        Self {
            state: StringState::Normal,
            run: 0,
            escaped: false,
        }
    }

    /// 扫描一行，返回这一行开始时是否已在多行字符串内。
    fn scan_line(&mut self, line: &str) -> bool {
        let started_inside = matches!(
            self.state,
            StringState::MultiBasic | StringState::MultiLiteral
        );
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match self.state {
                StringState::Normal => {
                    if ch == '#' {
                        break;
                    }
                    if ch != '"' && ch != '\'' {
                        continue;
                    }
                    let quote = ch;
                    let triple = match chars.peek() {
                        Some(next) if *next == quote => {
                            chars.next();
                            if chars.peek() == Some(&quote) {
                                chars.next();
                                true
                            } else {
                                // `""` / `''` 是完整的空单行字符串。
                                continue;
                            }
                        }
                        _ => false,
                    };
                    if triple {
                        self.state = if quote == '"' {
                            StringState::MultiBasic
                        } else {
                            StringState::MultiLiteral
                        };
                        self.run = 0;
                    } else {
                        self.state = if quote == '"' {
                            StringState::Basic
                        } else {
                            StringState::Literal
                        };
                        self.escaped = false;
                    }
                }
                StringState::Basic => {
                    if self.escaped {
                        self.escaped = false;
                    } else if ch == '\\' {
                        self.escaped = true;
                    } else if ch == '"' || ch == '\n' {
                        self.state = StringState::Normal;
                    }
                }
                StringState::Literal => {
                    if ch == '\'' || ch == '\n' {
                        self.state = StringState::Normal;
                    }
                }
                StringState::MultiBasic => self.advance_multiline(ch, '"'),
                StringState::MultiLiteral => self.advance_multiline(ch, '\''),
            }
        }
        started_inside
    }

    fn advance_multiline(&mut self, ch: char, quote: char) {
        if self.escaped {
            self.escaped = false;
            self.run = 0;
        } else if quote == '"' && ch == '\\' {
            self.escaped = true;
            self.run = 0;
        } else if ch == quote {
            self.run += 1;
            if self.run == 3 {
                self.state = StringState::Normal;
                self.run = 0;
            }
        } else if ch != '\n' {
            // 换行不打断已匹配的前缀，支持 `""` + 换行 + `"` 这类跨行定界符。
            self.run = 0;
        }
    }
}

/// TOML 裸键只允许 ASCII；把含非 ASCII 的裸键补上引号，兼容中文键名。
fn quote_non_ascii_keys(text: &str) -> String {
    fn quote(segment: &str) -> String {
        let trimmed = segment.trim();
        let quoted = (trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\''));
        if quoted || !trimmed.chars().any(|c| !c.is_ascii()) {
            return segment.to_string();
        }
        let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }

    fn quote_path(path: &str) -> String {
        path.split('.').map(quote).collect::<Vec<_>>().join(".")
    }

    fn assignment_key(line: &str) -> Option<usize> {
        let mut quote_char = None;
        for (index, ch) in line.char_indices() {
            match quote_char {
                Some(q) => {
                    if ch == '\\' && q == '"' {
                        continue;
                    }
                    if ch == q {
                        quote_char = None;
                    }
                }
                None => match ch {
                    '"' | '\'' => quote_char = Some(ch),
                    '=' => return Some(index),
                    _ => {}
                },
            }
        }
        None
    }

    let mut out = String::with_capacity(text.len());
    let mut scanner = StringScanner::new();
    for line in text.split_inclusive('\n') {
        if scanner.scan_line(line) {
            out.push_str(line);
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("[[") {
            if let Some(end) = rest.find("]]") {
                let key = &rest[..end];
                let head_len = line.len() - trimmed.len();
                out.push_str(&line[..head_len]);
                out.push_str("[[");
                out.push_str(&quote_path(key));
                out.push_str("]]");
                out.push_str(&line[head_len + 4 + end..]);
                continue;
            }
        } else if let Some(rest) = trimmed.strip_prefix('[') {
            if let Some(end) = rest.find(']') {
                let key = &rest[..end];
                let head_len = line.len() - trimmed.len();
                out.push_str(&line[..head_len]);
                out.push('[');
                out.push_str(&quote_path(key));
                out.push(']');
                out.push_str(&line[head_len + 2 + end..]);
                continue;
            }
        }
        if let Some(eq) = assignment_key(line) {
            out.push_str(&quote_path(&line[..eq]));
            out.push_str(&line[eq..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

fn toml_parse(d: &mut DicInputs) -> Result<Value> {
    let text = d.inputs.string(1);
    if text.trim().is_empty() {
        return Err(err("TOML解析：文本不能为空"));
    }
    let value: toml::Value = toml::from_str(&quote_non_ascii_keys(&text))
        .map_err(|e| err(format!("TOML解析失败：{e}")))?;
    Ok(Value::Str(toml_to_json(&value).to_string()))
}

fn toml_generate(d: &mut DicInputs) -> Result<Value> {
    let json = value_to_json(d, 1)?;
    if !json.is_object() {
        return Err(err("TOML生成：顶层必须是对象（表）"));
    }
    let value = json_to_toml(&json, "").map_err(|e| err(e))?;
    let text = toml::to_string_pretty(&value).map_err(|e| err(format!("TOML生成失败：{e}")))?;
    Ok(Value::Str(text))
}

pub fn register() {
    super::reg("TOML解析", 1, false, toml_parse);
    super::reg("TOML生成", 1, false, toml_generate);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tables_and_arrays() {
        let value: toml::Value = toml::from_str(&quote_non_ascii_keys(
            r#"
标题 = "示例"
[数据库]
端口 = 5432
标签 = ["a", "b"]
"#,
        ))
        .unwrap();
        let json = toml_to_json(&value);
        assert_eq!(json["标题"], "示例");
        assert_eq!(json["数据库"]["端口"], 5432);
        assert_eq!(json["数据库"]["标签"][1], "b");
    }

    #[test]
    fn quotes_nested_unicode_keys() {
        let quoted = quote_non_ascii_keys("服务.端口 = 8080\n[[列表]]\n名字 = \"a\"\n");
        let value: toml::Value = toml::from_str(&quoted).unwrap();
        assert_eq!(value["服务"]["端口"].as_integer(), Some(8080));
    }

    #[test]
    fn keeps_multiline_strings_untouched() {
        let text = "body = \"\"\"\n键 = 值\n\"\"\"\n";
        assert_eq!(quote_non_ascii_keys(text), text);
    }

    #[test]
    fn ignores_delimiter_inside_other_string_kind() {
        let text = "body = '''\n键 = \"\"\"\n'''\n名字 = \"v\"\n";
        assert_eq!(
            quote_non_ascii_keys(text),
            "body = '''\n键 = \"\"\"\n'''\n\"名字\"= \"v\"\n"
        );
        let single = "a = 'x\"\"\"y'\n名字 = \"v\"\n";
        assert_eq!(
            quote_non_ascii_keys(single),
            "a = 'x\"\"\"y'\n\"名字\"= \"v\"\n"
        );
    }

    #[test]
    fn tracks_delimiter_split_across_lines() {
        let mut scanner = StringScanner::new();
        assert!(!scanner.scan_line("body = \"\"\"\n"));
        assert!(scanner.scan_line("内容\n"));
        assert!(scanner.scan_line("\"\""));
        assert!(scanner.scan_line("\"\n"));
        assert!(!scanner.scan_line("键 = 1\n"));
    }

    #[test]
    fn rejects_null() {
        let json = serde_json::json!({"a": null});
        assert!(json_to_toml(&json, "").is_err());
    }
}
