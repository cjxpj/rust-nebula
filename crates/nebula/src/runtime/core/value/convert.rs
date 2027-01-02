use indexmap::IndexMap;

use crate::base::util::{base64_decode, base64_encode};
use crate::runtime::core::value::Value;

/// AnyIsString：字符串原样返回，否则空串。
pub fn any_is_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        _ => String::new(),
    }
}

/// AnyToString：统一把值转成字符串（数值字符串化，其余 JSON 编码）。
pub fn any_to_string(v: &Value) -> String {
    if crate::runtime::core::value::is_func_list(v) {
        return "[JSON{函数}]".to_string();
    }
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Number(n) => crate::runtime::core::value::number::fmt(n),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Bytes(b) => {
            image_bytes_marker(b).unwrap_or_else(|| String::from_utf8_lossy(b).to_string())
        }
        Value::Ptr(_) => "[指针]".to_string(),
        // 函数值取词条名：装饰器把它追加进列表时落成函数名，运行期再按名还原成指针。
        Value::Func(f) => match &f.body {
            crate::runtime::core::model::FuncBody::Entry(e) => e.trigger.clone(),
            crate::runtime::core::model::FuncBody::Text { .. } => {
                if f.self_name.is_empty() {
                    "[函数]".to_string()
                } else {
                    f.self_name.clone()
                }
            }
        },
        Value::Task(_) => "[任务]".to_string(),
        Value::Ctx(_) => "[上下文]".to_string(),
        Value::Error(e) => e.text(),
        Value::Result(r) => r.text(),
        Value::Tuple(items) => tuple_text(items),
        _ => serde_json::to_string(&value_to_json(v)).unwrap_or_default(),
    }
}

/// 参数组（元组）的展示文本：`(A, B)`，单元素补尾逗号、空元组 `()`。
fn tuple_text(items: &[Value]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|v| match v {
            Value::Str(s) => s.clone(),
            other => any_to_string(other),
        })
        .collect();
    match parts.len() {
        0 => "()".to_string(),
        1 => format!("({},)", parts[0]),
        _ => format!("({})", parts.join(", ")),
    }
}

/// 图片字节 → ±img=<base64>±；非图片返回 None。
fn image_bytes_marker(b: &[u8]) -> Option<String> {
    let is_image = b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"\xff\xd8\xff")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(b"BM")
        || b.starts_with(b"\x00\x00\x01\x00")
        || (b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP");
    if !is_image {
        return None;
    }
    Some(format!("±img={}±", base64_encode(b)))
}

/// 图片信封 → (原始字节, MIME)；不是信封或解不开返回 None。
///
/// 与 `image_bytes_marker` 互逆。HTTP 路由把函数返回值当响应体时用它还原二进制，
/// 否则浏览器拿到的是 `±img=<base64>±` 这串文本。
pub fn decode_image_marker(s: &str) -> Option<(Vec<u8>, &'static str)> {
    let b64 = s.strip_prefix("±img=")?.strip_suffix('±')?;
    let b = base64_decode(b64)?;
    let mime = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if b.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        "image/gif"
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        "image/webp"
    } else if b.starts_with(b"BM") {
        "image/bmp"
    } else {
        return None;
    };
    Some((b, mime))
}

/// 类实例转 JSON 的最大展开层数；成员互相引用时到此退化为 `"[对象]"`，避免无限递归。
const CLASS_JSON_MAX_DEPTH: usize = 8;

/// 容器嵌套序列化的最大层数；共享容器出现循环引用时到此输出 `"[循环]"`。
const CONTAINER_JSON_MAX_DEPTH: usize = 128;

/// Value -> serde_json::Value。类实例按公开成员展开成 JSON 对象。
pub fn value_to_json(v: &Value) -> serde_json::Value {
    value_to_json_at(v, 0, 0)
}

fn value_to_json_at(v: &Value, depth: usize, container_depth: usize) -> serde_json::Value {
    use serde_json::Value as J;
    if container_depth > CONTAINER_JSON_MAX_DEPTH {
        return J::String("[循环]".to_string());
    }
    if crate::runtime::core::value::is_func_list(v) {
        return J::String("[JSON{函数}]".to_string());
    }
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Number(n) => crate::runtime::core::value::number::to_json(n),
        Value::Str(s) => J::String(s.clone()),
        Value::Bytes(b) => J::String(base64_encode(b)),
        Value::List(l) => J::Array(
            l.iter()
                .map(|x| value_to_json_at(&x, depth, container_depth + 1))
                .collect(),
        ),
        Value::Tuple(l) => J::Array(
            l.iter()
                .map(|x| value_to_json_at(x, depth, container_depth + 1))
                .collect(),
        ),
        Value::Map(m) => {
            let mut o = serde_json::Map::new();
            for (k, val) in m.iter() {
                o.insert(k, value_to_json_at(&val, depth, container_depth + 1));
            }
            J::Object(o)
        }
        Value::Time(t) => J::String(t.to_rfc3339()),
        Value::Error(e) => e.to_json(),
        Value::Result(r) => r.to_json(),
        Value::Class(c) => class_to_json(c, depth, container_depth),
        Value::Func(_) => J::Null,
        Value::Ptr(_) => J::Null,
        Value::Task(_) => J::Null,
        Value::Ctx(_) => J::Null,
    }
}

/// 类实例 → JSON 对象：按键名排序输出全部实例字段。
fn class_to_json(
    c: &crate::runtime::core::model::ClassInstance,
    depth: usize,
    container_depth: usize,
) -> serde_json::Value {
    use serde_json::Value as J;
    if depth >= CLASS_JSON_MAX_DEPTH {
        return J::String("[对象]".to_string());
    }
    let mut fields: Vec<(String, Value)> = c.local_value.get_all().into_iter().collect();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    let mut o = serde_json::Map::with_capacity(fields.len());
    for (key, val) in fields {
        o.insert(key, value_to_json_at(&val, depth + 1, container_depth + 1));
    }
    J::Object(o)
}

/// serde_json::Value -> Value。
pub fn json_to_value(j: &serde_json::Value) -> Value {
    use serde_json::Value as J;
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => match crate::runtime::core::value::number::from_json(n) {
            Some(d) => Value::number(d),
            None => Value::Null,
        },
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

/// IsJSON：是否为 JSON 对象或数组。
pub fn is_json(s: &str) -> bool {
    if !is_json_start(s) {
        return false;
    }
    matches!(
        serde_json::from_str::<serde_json::Value>(s),
        Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_))
    )
}

/// IsJSONResult：是 JSON 对象/数组则返回对应值，否则 None。
pub fn is_json_result(s: &str) -> Option<Value> {
    if !is_json_start(s) {
        return None;
    }
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => {
            Some(json_to_value(&v))
        }
        _ => None,
    }
}

/// JSON 数值相等：按 BigDecimal 十进制语义精确比较（18 == 18.0 为真）。
fn json_num_eq(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    match (
        crate::runtime::core::value::number::from_json(a),
        crate::runtime::core::value::number::from_json(b),
    ) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// JSON 值深度相等：对象按字段（键序无关）、数组按元素顺序、数值按数值比较。
pub fn json_value_eq(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value as J;
    match (a, b) {
        (J::Null, J::Null) => true,
        (J::Bool(x), J::Bool(y)) => x == y,
        (J::Number(x), J::Number(y)) => json_num_eq(x, y),
        (J::String(x), J::String(y)) => x == y,
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_value_eq(p, q))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).map(|w| json_value_eq(v, w)).unwrap_or(false))
        }
        _ => false,
    }
}

/// 两个文本是否都是 JSON 对象/数组，并按结构深度相等比较。
/// 至少一方不是结构体（标量 / 非法 JSON）时返回 None，由调用方回退到字符串 / 数值比较。
pub fn json_structures_equal(a: &str, b: &str) -> Option<bool> {
    let x = serde_json::from_str::<serde_json::Value>(a).ok()?;
    let y = serde_json::from_str::<serde_json::Value>(b).ok()?;
    let x_struct = x.is_object() || x.is_array();
    let y_struct = y.is_object() || y.is_array();
    if !x_struct || !y_struct {
        return None;
    }
    Some(json_value_eq(&x, &y))
}
