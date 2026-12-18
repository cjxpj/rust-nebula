//! XML ⇄ JSON 内置函数。
//!
//! 映射规则（刻意保持简单、可逆）：
//! - 元素只有文本 → 字符串；元素有属性或子元素 → 对象；
//! - 属性写成 `@名字`，文本写成 `#text`；
//! - 同名子元素出现多次 → 数组，只出现一次 → 单值；
//! - 顶层返回 `{根元素名: 值}`，多个根元素时各自成键。

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::{Map, Value as J};

use super::err;
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

#[derive(Debug)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
    text: String,
}

impl Node {
    fn new(name: String, attrs: Vec<(String, String)>) -> Node {
        Node {
            name,
            attrs,
            children: Vec::new(),
            text: String::new(),
        }
    }

    fn into_json(self) -> J {
        let mut object = Map::new();
        for (key, value) in self.attrs {
            object.insert(format!("@{key}"), J::String(value));
        }
        let mut groups: Vec<(String, Vec<J>)> = Vec::new();
        for child in self.children {
            let name = child.name.clone();
            let value = child.into_json();
            match groups.iter_mut().find(|(key, _)| key == &name) {
                Some((_, values)) => values.push(value),
                None => groups.push((name, vec![value])),
            }
        }
        for (name, mut values) in groups {
            if values.len() == 1 {
                object.insert(name, values.remove(0));
            } else {
                object.insert(name, J::Array(values));
            }
        }
        let text = self.text.trim().to_string();
        if object.is_empty() {
            return J::String(text);
        }
        if !text.is_empty() {
            object.insert("#text".to_string(), J::String(text));
        }
        J::Object(object)
    }
}

/// 解析 XML 文本，返回根节点列表。
fn parse_document(text: &str) -> std::result::Result<Vec<Node>, String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<Node> = Vec::new();
    let mut roots: Vec<Node> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(start)) => {
                let name = element_name(&start);
                let attrs = read_attrs(&start)?;
                stack.push(Node::new(name, attrs));
            }
            Ok(Event::Empty(start)) => {
                let name = element_name(&start);
                let attrs = read_attrs(&start)?;
                attach(Node::new(name, attrs), &mut stack, &mut roots);
            }
            Ok(Event::End(_)) => {
                let Some(node) = stack.pop() else {
                    return Err("XML 解析失败：出现多余的结束标签".to_string());
                };
                attach(node, &mut stack, &mut roots);
            }
            Ok(Event::Text(text)) => {
                let raw = text.into_inner();
                let decoded = quick_xml::escape::unescape(raw.as_ref())
                    .map_err(|e| format!("XML 文本解码失败：{e}"))?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&decoded);
                }
            }
            Ok(Event::CData(data)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(data.into_inner().as_ref());
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                let name = reference.into_inner();
                if let Some(top) = stack.last_mut() {
                    if let Some(ch) = resolve_reference(&name) {
                        top.text.push(ch);
                    }
                }
            }
            Ok(_) => {}
            Err(e) => return Err(format!("XML 解析失败：{e}")),
        }
    }
    if !stack.is_empty() {
        return Err(format!(
            "XML 解析失败：标签未闭合（{}）",
            stack.last().map(|n| n.name.as_str()).unwrap_or("")
        ));
    }
    Ok(roots)
}

fn element_name(start: &BytesStart<'_>) -> String {
    start.name().as_ref().to_string()
}

fn read_attrs(start: &BytesStart<'_>) -> std::result::Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for attr in start.attributes() {
        let attr = attr.map_err(|e| format!("XML 属性解析失败：{e}"))?;
        let key = attr.key.as_ref().to_string();
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|e| format!("XML 属性解码失败：{e}"))?
            .into_owned();
        out.push((key, value));
    }
    Ok(out)
}

fn attach(node: Node, stack: &mut [Node], roots: &mut Vec<Node>) {
    match stack.last_mut() {
        Some(parent) => parent.children.push(node),
        None => roots.push(node),
    }
}

/// 解析 `&amp;` / `&#65;` / `&#x41;` 这类引用。
fn resolve_reference(name: &str) -> Option<char> {
    if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
    }
    if let Some(dec) = name.strip_prefix('#') {
        return dec.parse::<u32>().ok().and_then(char::from_u32);
    }
    quick_xml::escape::resolve_predefined_entity(name).and_then(|text| text.chars().next())
}

fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 把一个 JSON 值写成 `<name>…</name>`。
fn write_element(name: &str, value: &J, out: &mut String) -> std::result::Result<(), String> {
    if !valid_name(name) {
        return Err(format!("XML 生成失败：元素名不合法（{name}）"));
    }
    match value {
        J::Null => Ok(()),
        J::Array(items) => {
            for item in items {
                write_element(name, item, out)?;
            }
            Ok(())
        }
        J::Object(object) => {
            out.push('<');
            out.push_str(name);
            for (key, attr) in object {
                let Some(attr_name) = key.strip_prefix('@') else {
                    continue;
                };
                if !valid_name(attr_name) {
                    return Err(format!("XML 生成失败：属性名不合法（{attr_name}）"));
                }
                let text = match attr {
                    J::String(text) => text.clone(),
                    other => scalar_text(other)?,
                };
                out.push(' ');
                out.push_str(attr_name);
                out.push_str("=\"");
                out.push_str(&escape_attr(&text));
                out.push('"');
            }
            let mut inner = String::new();
            if let Some(text) = object.get("#text") {
                inner.push_str(&escape_text(&scalar_text(text)?));
            }
            for (key, child) in object {
                if key.starts_with('@') || key == "#text" {
                    continue;
                }
                write_element(key, child, &mut inner)?;
            }
            if inner.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                out.push_str(&inner);
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            Ok(())
        }
        other => {
            out.push('<');
            out.push_str(name);
            out.push('>');
            out.push_str(&escape_text(&scalar_text(other)?));
            out.push_str("</");
            out.push_str(name);
            out.push('>');
            Ok(())
        }
    }
}

fn scalar_text(value: &J) -> std::result::Result<String, String> {
    match value {
        J::String(text) => Ok(text.clone()),
        J::Number(number) => Ok(number.to_string()),
        J::Bool(flag) => Ok(flag.to_string()),
        J::Null => Ok(String::new()),
        _ => Err("XML 生成失败：文本位置只能是字符串、数字或布尔值".to_string()),
    }
}

/// 宽松的 XML 名称校验：字母 / 下划线 / 冒号开头，后续可带数字、点、连字符。
fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphabetic() || first == '_' || first == ':') {
        return false;
    }
    chars.all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | ':' | '-' | '.'))
}

/// 把 JSON 值（字符串 / 映射）转成 `serde_json::Value`。
fn json_arg(d: &DicInputs, index: usize) -> Result<J> {
    let value = d.inputs.get_cloned(index);
    match value {
        Value::Str(text) => {
            serde_json::from_str(&text).map_err(|e| err(format!("参数不是有效 JSON：{e}")))
        }
        other => Ok(crate::runtime::core::value::convert::value_to_json(&other)),
    }
}

fn xml_parse(d: &mut DicInputs) -> Result<Value> {
    let text = d.inputs.string(1);
    if text.trim().is_empty() {
        return Err(err("XML解析：文本不能为空"));
    }
    let roots = parse_document(&text).map_err(|e| err(e))?;
    if roots.is_empty() {
        return Err(err("XML解析：没有根元素"));
    }
    let mut object = Map::new();
    for root in roots {
        let name = root.name.clone();
        let value = root.into_json();
        match object.remove(&name) {
            Some(J::Array(mut items)) => {
                items.push(value);
                object.insert(name, J::Array(items));
            }
            Some(previous) => {
                object.insert(name, J::Array(vec![previous, value]));
            }
            None => {
                object.insert(name, value);
            }
        }
    }
    Ok(Value::Str(J::Object(object).to_string()))
}

fn xml_generate(d: &mut DicInputs) -> Result<Value> {
    let json = json_arg(d, 1)?;
    let mut out = String::new();
    match json {
        J::Object(object) => {
            for (name, value) in object {
                write_element(&name, &value, &mut out).map_err(|e| err(e))?;
            }
        }
        J::Array(items) => {
            for item in items {
                let J::Object(object) = item else {
                    return Err(err("XML生成：数组元素必须是只含一个根元素的对象"));
                };
                for (name, value) in object {
                    write_element(&name, &value, &mut out).map_err(|e| err(e))?;
                }
            }
        }
        _ => return Err(err("XML生成：需要 JSON 对象（根元素名 → 内容）")),
    }
    if out.is_empty() {
        return Err(err("XML生成：没有可写出的元素"));
    }
    Ok(Value::Str(out))
}

pub fn register() {
    super::reg("XML解析", 1, false, xml_parse);
    super::reg("XML生成", 1, false, xml_generate);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_attributes_text_and_repeated_children() {
        let xml = r#"<根 版本="1"><项>甲</项><项>乙</项><空/></根>"#;
        let roots = parse_document(xml).unwrap();
        assert_eq!(roots.len(), 1);
        let json = roots.into_iter().next().unwrap().into_json();
        assert_eq!(
            json,
            serde_json::json!({"@版本":"1","项":["甲","乙"],"空":""})
        );
    }

    #[test]
    fn roundtrip_escapes_and_nested_nodes() {
        let json = serde_json::json!({
            "根": {
                "@id": "a&b",
                "#text": "1 < 2",
                "子": {"@x": "1", "#text": "内容"}
            }
        });
        let mut out = String::new();
        write_element("根", &json["根"], &mut out).unwrap();
        assert!(out.contains("id=\"a&amp;b\""), "{out}");
        assert!(out.contains("1 &lt; 2"), "{out}");
        let roots = parse_document(&out).unwrap();
        assert_eq!(roots.len(), 1);
    }
}
