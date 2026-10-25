//! 通用工具函数。

use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::value::Value;

/// 浮点格式化（最短往返、不用科学计数法）。
pub fn fmt_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    // Rust 的 Display 默认最短往返且不使用指数形式。
    format!("{}", v)
}

/// `AnyIsString`：字符串原样返回，否则空串。
pub fn any_is_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        _ => String::new(),
    }
}

/// `AnyToString`：统一把值转成字符串（数值字符串化，其余 JSON 编码）。
pub fn any_to_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => fmt_float(*f),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        // 图片字节无法安全放进 UTF-8 文本（魔数里的 `\x89` 等会被替换成 U+FFFD），
        // 统一输出为面板 / 机器人识别的 `±img=<base64>±` 标记；非图片字节按文本处理。
        Value::Bytes(b) => {
            image_bytes_marker(b).unwrap_or_else(|| String::from_utf8_lossy(b).to_string())
        }
        Value::Ptr(_) => "[指针]".to_string(),
        _ => match serde_json::to_string(&value_to_json(v)) {
            Ok(s) => s,
            Err(_) => String::new(),
        },
    }
}

/// 图片字节 → `±img=<base64>±`；非图片返回 `None`。
fn image_bytes_marker(b: &[u8]) -> Option<String> {
    let is_image = b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"\xff\xd8\xff")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(b"BM")
        || (b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP");
    if !is_image {
        return None;
    }
    Some(format!("±img={}±", base64_encode(b)))
}

/// `Value` -> `serde_json::Value`。
pub fn value_to_json(v: &Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Int(n) => J::Number((*n).into()),
        Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(J::Number)
            .unwrap_or(J::Null),
        Value::Str(s) => J::String(s.clone()),
        Value::Bytes(b) => J::String(base64_encode(b)),
        Value::List(l) => J::Array(l.iter().map(value_to_json).collect()),
        Value::Map(m) => {
            let mut o = serde_json::Map::new();
            for (k, val) in m.iter() {
                o.insert(k.clone(), value_to_json(val));
            }
            J::Object(o)
        }
        Value::Time(t) => J::String(t.to_rfc3339()),
        Value::Class(_) | Value::Func(_) => J::Null,
        Value::Ptr(_) => J::Null,
    }
}

/// `serde_json::Value` -> `Value`。
pub fn json_to_value(j: &serde_json::Value) -> Value {
    use serde_json::Value as J;
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        J::String(s) => Value::Str(s.clone()),
        J::Array(a) => Value::list(a.iter().map(json_to_value).collect()),
        J::Object(o) => {
            let mut m = IndexMap::with_capacity(o.len());
            for (k, v) in o.iter() {
                m.insert(k.clone(), json_to_value(v));
            }
            Value::map(m)
        }
    }
}

fn is_json_start(s: &str) -> bool {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r']);
    t.starts_with('[') || t.starts_with('{')
}

/// `IsJSON`：是否为 JSON 对象或数组。
pub fn is_json(s: &str) -> bool {
    if !is_json_start(s) {
        return false;
    }
    matches!(
        serde_json::from_str::<serde_json::Value>(s),
        Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_))
    )
}

/// `IsJSONResult`：是 JSON 对象/数组则返回对应值，否则 `None`。
pub fn is_json_result(s: &str) -> Option<Value> {
    if !is_json_start(s) {
        return None;
    }
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(serde_json::Value::Object(_)) | Ok(serde_json::Value::Array(_)) => {
            Some(json_to_value(&serde_json::from_str(s).unwrap()))
        }
        _ => None,
    }
}

/// 按行切分（按 \n 切分、去除行尾 \r、
/// 且**丢弃文件末尾换行产生的最后一个空元素**）。
pub fn split_lines(data: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(data);
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    // 末尾为换行时，去掉 split 产生的最后空元素（与 Scanner 行为一致）。
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

static RE_BLOCK1: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*([^*]|\*+[^*/])*\*+/").unwrap());
static RE_BLOCK2: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*[^*]*\*+([^*/][^*]*\*+)*/").unwrap());
static RE_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"//.*").unwrap());

/// `RemoveComments`：去除块注释与行注释。
pub fn remove_comments(text: &str) -> String {
    let t = RE_BLOCK1.replace_all(text, "");
    let t = RE_BLOCK2.replace_all(&t, "");
    RE_LINE.replace_all(&t, "").to_string()
}

/// `RandomString`：从字符集随机取 n 个字符。`spec == "大小字母"` 时用字母表。
pub fn random_string(spec: &str, n: usize) -> String {
    use rand::Rng;
    let charset: Vec<char> = if spec == "大小字母" {
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
            .chars()
            .collect()
    } else {
        spec.chars().collect()
    };
    if charset.is_empty() {
        return String::new();
    }
    let mut rng = rand::thread_rng();
    (0..n)
        .map(|_| charset[rng.gen_range(0..charset.len())])
        .collect()
}

/// `RandNum`：区间随机整数；区间非法时返回 min-1（调用方据此判空）。
pub fn rand_num(min: i64, max: i64) -> i64 {
    use rand::Rng;
    if max < min {
        return min - 1;
    }
    let mut rng = rand::thread_rng();
    rng.gen_range(min..=max)
}

/// `unescapeText`：处理 `\r`→换行、`\:`→冒号、`\\`→反斜杠。
pub fn unescape_text(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'r' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                b':' => {
                    out.push(':');
                    i += 2;
                    continue;
                }
                b'\\' => {
                    out.push('\\');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        // 非 ASCII 时按字符推进，避免破坏 UTF-8。
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 判断字符是否为汉字（CJK 统一表意文字）。
pub fn is_han(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF
        | 0x3400..=0x4DBF
        | 0x20000..=0x2A6DF
        | 0xF900..=0xFAFF)
}

/// `scanKeyPrefix`：扫描 text 开头的键名，返回操作符起始下标。
pub fn scan_key_prefix(text: &str) -> usize {
    scan_key_prefix_dyn(text, false)
}

/// 变量名词法扫描：返回变量名结束（即算子起始）的字节下标。
///
/// `allow_dyn` 为真时（声明式 `let` / `var` / `const`），变量名额外允许内嵌
/// `%变量%` 动态段（整段视作键的一部分），用于 `var AT%n%:值` 这类动态键。
pub fn scan_key_prefix_dyn(text: &str, allow_dyn: bool) -> usize {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    // Go 风格指针解引用赋值：`*p:值` / `**p:值`（仅允许出现在键首，避免与 `a*:值` 乘法冲突）。
    while i < n && bytes[i] == b'*' {
        i += 1;
    }
    let mut json_head = false;
    while i < n {
        let c = bytes[i];
        if json_head {
            if c == b'>' {
                json_head = false;
                i += 1;
                continue;
            }
            break;
        }
        if c == b'-' && i + 1 < n && bytes[i + 1] == b':' {
            break;
        }
        if c == b'-' {
            json_head = true;
            i += 1;
            continue;
        }
        if allow_dyn && c == b'%' {
            // `%...%` 动态段整体并入键；找不到闭合 `%` 则键到此为止。
            match text[i + 1..].find('%') {
                Some(off) => {
                    i = i + 1 + off + 1;
                    continue;
                }
                None => break,
            }
        }
        if c.is_ascii_alphanumeric() || c == b'_' {
            i += 1;
            continue;
        }
        let ch = match text[i..].chars().next() {
            Some(ch) => ch,
            None => break,
        };
        if is_han(ch) || ch.is_alphabetic() || ch.is_numeric() {
            i += ch.len_utf8();
            continue;
        }
        break;
    }
    i
}

/// `ValTextTest`：判断赋予值类型。
/// 返回 `(vType, prefix, suffix)`：
/// 0 非赋予值 / 1 自减 / 2 自增 / 3 执行函数 / 4 执行变量 / 5 纯文本赋值 / 6 普通赋值 / 7 乘法 / 8 除法。
///
/// 词法实现统一在 [`crate::syntax::lex_assign`]（语法唯一实现），此处仅做兼容转发。
pub fn val_text_test(text: &str) -> (i8, String, String) {
    match crate::syntax::lex_assign(text) {
        Some(a) => (a.op.v_type(), a.key, a.value),
        None => (0, String::new(), String::new()),
    }
}

/// Base64 编码（标准表）。
pub fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Base64 解码。
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// 读取静态文件（相对 base_dir），带路径穿越防护；返回 `(内容, MIME)`。
pub fn serve_static(base_dir: &str, rel: &str) -> Option<(Vec<u8>, &'static str)> {
    let rel = rel.trim_start_matches(['/', '\\']);
    if rel.contains("..") {
        return None;
    }
    let mut p = std::path::PathBuf::from(base_dir);
    let mut pushed = false;
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        p.push(seg);
        pushed = true;
    }
    if !pushed {
        return None;
    }
    // 目录内若存在指向外部的符号链接，必须先解析再确认仍在 base_dir 之下。
    let root = std::fs::canonicalize(base_dir).ok()?;
    let full = std::fs::canonicalize(&p).ok()?;
    if !full.starts_with(&root) {
        return None;
    }
    let data = std::fs::read(&full).ok()?;
    let mime = mime_type(full.to_string_lossy().as_ref());
    Some((data, mime))
}

/// 按扩展名推断 MIME 类型（供静态资源托管使用）。
pub fn mime_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "wn" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "map" => "application/json; charset=utf-8",
        "txt" | "n" | "log" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "wasm" => "application/wasm",
        "gz" => "application/gzip",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// 转义控制字符，保证输出为单行可见文本：
/// 先转义反斜杠（避免把原本就是 `\n` 字面量的内容二次混淆），再依次转义 `\r`/`\n`/`\t`。
///
/// 引擎在打印 `#:`（异步变量链 `runAsyncValChain` / 异步执行函数 `runAsyncExecFunc`）的输出前调用。
pub fn escape_control_chars(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_control_chars_matches_go() {
        // 先转义反斜杠，再转义 \r/\n/\t。
        assert_eq!(escape_control_chars("a\nb\tc\rd\\e"), "a\\nb\\tc\\rd\\\\e");
        assert_eq!(escape_control_chars("无控制字符"), "无控制字符");
    }
}
