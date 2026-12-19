//! 表单类方法：单行输入框、多行输入框。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{append_node, html_method, push_node, value_to_int, HtmlNode, HtmlState};
use crate::builtins::err;
use crate::builtins::ui::style::html_style_class;
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

pub(super) fn register(
    m: &mut HashMap<String, NasFunc>,
    state: &Arc<Mutex<HtmlState>>,
    node: Option<usize>,
) {
    m.insert(
        "设置输入框".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("输入框名称不能为空"));
            }
            let mut typ = d.inputs.string(3).trim().to_string();
            if typ.is_empty() {
                typ = "text".to_string();
            }
            let mut attrs: Vec<(String, String)> =
                vec![("type".to_string(), typ), ("name".to_string(), name)];
            let ph = d.inputs.string(2);
            if !ph.is_empty() {
                attrs.push(("placeholder".to_string(), ph));
            }
            let cls = html_style_class(&d.inputs.string(4));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let value = d.inputs.string(5);
            if !value.is_empty() {
                attrs.push(("value".to_string(), value));
            }
            let id = push_node(st, HtmlNode::elem("input", attrs, ""));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置多行输入框".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("多行输入框名称不能为空"));
            }
            let placeholder = d.inputs.string(2);
            let value = d.inputs.string(3);
            let mut classes = "nebula-textarea".to_string();
            let extra = html_style_class(&d.inputs.string(4));
            if !extra.is_empty() {
                classes.push(' ');
                classes.push_str(&extra);
            }
            let height = d
                .inputs
                .get(5)
                .and_then(value_to_int)
                .unwrap_or(160)
                .clamp(60, 4000);
            let mut attrs: Vec<(String, String)> = vec![
                ("class".to_string(), classes),
                ("name".to_string(), name),
                ("style".to_string(), format!("height:{}px", height)),
            ];
            if !placeholder.is_empty() {
                attrs.push(("placeholder".to_string(), placeholder));
            }
            let id = push_node(st, HtmlNode::elem("textarea", attrs, value));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
}
