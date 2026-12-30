//! 内容类组件方法：标题 / 文本 / 列表 / 分割线 / 按钮 / 链接 / 图片 / 表格 / 标签页 / 选项 / 复选框 / 下拉框 / 进度条 / 原始 HTML。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{
    append_node, bind_action, html_method, parse_bool, parse_number, push_child, push_node,
    value_to_int, HtmlNode, HtmlState,
};
use crate::builtins::err;
use crate::builtins::ui::image::{decode_image, decode_image_bytes, raw_image_data};
use crate::builtins::ui::style::html_style_class;
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

pub(super) fn register(
    m: &mut HashMap<String, NasFunc>,
    state: &Arc<Mutex<HtmlState>>,
    node: Option<usize>,
) {
    m.insert(
        "设置标题".into(),
        html_method(state.clone(), node, |st, d| {
            let text = d.inputs.string(1);
            if text.trim().is_empty() {
                return Err(err("标题内容不能为空"));
            }
            let mut level = 1i64;
            if let Some(v) = d.inputs.get(2).and_then(value_to_int) {
                level = v;
            }
            if !(1..=6).contains(&level) {
                return Err(err("标题级别只能是 1~6"));
            }
            let mut attrs = Vec::new();
            let cls = html_style_class(&d.inputs.string(3));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let id = push_node(st, HtmlNode::elem(&format!("h{}", level), attrs, text));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置文本".into(),
        html_method(state.clone(), node, |st, d| {
            let mut attrs = Vec::new();
            let cls = html_style_class(&d.inputs.string(2));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let id = push_node(st, HtmlNode::elem("p", attrs, d.inputs.string(1)));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置实时时间".into(),
        html_method(state.clone(), node, |st, d| {
            let raw = d.inputs.string(1).trim().to_string();
            let format = if raw.is_empty() || raw == "-" {
                "yyyy-MM-dd HH:mm:ss".to_string()
            } else {
                raw
            };
            // 当前作用域最后一个文本节点存在时，把实时时间追加到该文本末尾。
            let candidate = match st.stack.last().copied() {
                Some(parent) => st.nodes[parent].children.last().copied(),
                None => st.body.last().copied(),
            };
            if let Some(last) = candidate {
                let tag = st.nodes[last].tag.as_str();
                let is_text_tag = matches!(
                    tag,
                    "p" | "span" | "a" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "td" | "th"
                );
                if is_text_tag && st.nodes[last].time_format.is_none() {
                    st.nodes[last].time_format = Some(format);
                    return Ok(Value::Str(String::new()));
                }
            }
            // 没有可追加的文本节点：单独渲染一个实时时间节点。
            let mut attrs = Vec::new();
            let cls = html_style_class(&d.inputs.string(2));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let mut n = HtmlNode::elem("span", attrs, "");
            n.time_format = Some(format);
            let id = push_node(st, n);
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置列表".into(),
        html_method(state.clone(), node, |st, d| {
            let items = d.inputs.string_after_list(1);
            let ul = push_node(st, HtmlNode::elem("ul", Vec::new(), ""));
            for item in items {
                push_child(st, ul, HtmlNode::elem("li", Vec::new(), item));
            }
            append_node(st, ul);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置分割线".into(),
        html_method(state.clone(), node, |st, _d| {
            let id = push_node(st, HtmlNode::elem("hr", Vec::new(), ""));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置按钮".into(),
        html_method(state.clone(), node, |st, d| {
            let text = d.inputs.string(1);
            if text.trim().is_empty() {
                return Err(err("按钮文本不能为空"));
            }
            let href = d.inputs.string(2).trim().to_string();
            let mut classes = "nebula-btn".to_string();
            let style = d.inputs.string(3).trim().to_string();
            if !style.is_empty() {
                match style.as_str() {
                    "主要" | "primary" => classes.push_str(" nebula-btn-primary"),
                    "次要" | "secondary" => classes.push_str(" nebula-btn-secondary"),
                    "成功" | "success" => classes.push_str(" nebula-btn-success"),
                    "警告" | "warning" => classes.push_str(" nebula-btn-warning"),
                    "危险" | "danger" => classes.push_str(" nebula-btn-danger"),
                    "幽灵" | "ghost" => classes.push_str(" nebula-btn-ghost"),
                    _ => {
                        classes.push(' ');
                        classes.push_str(&style);
                    }
                }
            }
            let extra = html_style_class(&d.inputs.string(4));
            if !extra.is_empty() {
                classes.push(' ');
                classes.push_str(&extra);
            }
            let action = bind_action(d, 5)?;
            let mut attrs = vec![("class".to_string(), classes)];
            let tag = if href.is_empty() || href == "-" {
                attrs.push(("type".to_string(), "button".to_string()));
                "button"
            } else {
                attrs.push(("href".to_string(), href));
                "a"
            };
            let id = push_node(st, HtmlNode::elem(tag, attrs, text));
            attach_action(st, id, action);
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置链接".into(),
        html_method(state.clone(), node, |st, d| {
            let text = d.inputs.string(1);
            let href = d.inputs.string(2).trim().to_string();
            if text.trim().is_empty() || href.is_empty() {
                return Err(err("链接文本与地址都不能为空"));
            }
            let action = bind_action(d, 4)?;
            let mut attrs = vec![("href".to_string(), href)];
            let cls = html_style_class(&d.inputs.string(3));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let id = push_node(st, HtmlNode::elem("a", attrs, text));
            attach_action(st, id, action);
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置图片".into(),
        html_method(state.clone(), node, |st, d| {
            let src = d.inputs.string(1).trim().to_string();
            if src.is_empty() {
                return Err(err("图片地址不能为空"));
            }
            let mut attrs = vec![("src".to_string(), src)];
            let alt = d.inputs.string(2);
            if !alt.is_empty() {
                attrs.push(("alt".to_string(), alt));
            }
            let cls = html_style_class(&d.inputs.string(3));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let id = push_node(st, HtmlNode::elem("img", attrs, ""));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置图像".into(),
        html_method(state.clone(), node, |st, d| {
            st.image = match d.inputs.get(1).cloned() {
                Some(v @ Value::Class(_)) => crate::builtins::image::canvas_image_data(&v),
                Some(Value::Bytes(b)) => decode_image_bytes(b.as_slice()),
                Some(Value::Str(s)) => {
                    let s = s.trim();
                    if s.is_empty() {
                        None
                    } else if let Some((bytes, _)) =
                        crate::runtime::core::value::convert::decode_image_marker(s)
                    {
                        decode_image_bytes(&bytes)
                    } else {
                        decode_image(s)
                    }
                }
                _ => None,
            };
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置原始图像".into(),
        html_method(state.clone(), node, |st, d| {
            st.image = match d.inputs.get(1) {
                Some(Value::Bytes(b)) => raw_image_data(b.as_slice()),
                _ => None,
            };
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置表格".into(),
        html_method(state.clone(), node, |st, d| {
            let header = d.inputs.string(1);
            let columns: Vec<String> = header.split('|').map(|s| s.trim().to_string()).collect();
            if columns.is_empty() || columns.iter().all(|c| c.is_empty()) {
                return Err(err("表格表头不能为空"));
            }
            let table = push_node(
                st,
                HtmlNode::elem(
                    "table",
                    vec![("class".to_string(), "nebula-table".to_string())],
                    "",
                ),
            );
            append_node(st, table);
            let thead = push_child(st, table, HtmlNode::elem("thead", Vec::new(), ""));
            let head_row = push_child(st, thead, HtmlNode::elem("tr", Vec::new(), ""));
            for col in &columns {
                push_child(st, head_row, HtmlNode::elem("th", Vec::new(), col.clone()));
            }
            let tbody = push_child(st, table, HtmlNode::elem("tbody", Vec::new(), ""));
            for line in d.inputs.string_after_list(2) {
                let row = push_child(st, tbody, HtmlNode::elem("tr", Vec::new(), ""));
                let cells: Vec<&str> = line.split('|').collect();
                for i in 0..columns.len() {
                    let val = cells.get(i).map(|s| s.trim()).unwrap_or("").to_string();
                    let mut attrs = Vec::new();
                    if val.eq_ignore_ascii_case("NULL") {
                        attrs.push(("class".to_string(), "nebula-null".to_string()));
                    }
                    push_child(st, row, HtmlNode::elem("td", attrs, val));
                }
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置标签页".into(),
        html_method(state.clone(), node, |st, d| {
            let selected = d.inputs.string(1).trim().to_string();
            let action = bind_action(d, 2)?;
            let items = d.inputs.string_after_list(3);
            if items.is_empty() {
                return Err(err("标签页至少需要一个标签"));
            }
            let div = push_node(
                st,
                HtmlNode::elem(
                    "div",
                    vec![("class".to_string(), "nebula-tabs".to_string())],
                    "",
                ),
            );
            append_node(st, div);
            for item in items {
                let class = if item == selected {
                    "nebula-tab nebula-tab-active"
                } else {
                    "nebula-tab"
                };
                let cid = push_child(
                    st,
                    div,
                    HtmlNode::elem(
                        "button",
                        vec![
                            ("type".to_string(), "button".to_string()),
                            ("class".to_string(), class.to_string()),
                        ],
                        item,
                    ),
                );
                attach_action(st, cid, action.clone());
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置选项".into(),
        html_method(state.clone(), node, |st, d| {
            let selected = d.inputs.string(1).trim().to_string();
            let action = bind_action(d, 2)?;
            let items = d.inputs.string_after_list(3);
            if items.is_empty() {
                return Err(err("选项列表至少需要一个选项"));
            }
            let div = push_node(
                st,
                HtmlNode::elem(
                    "div",
                    vec![("class".to_string(), "nebula-options".to_string())],
                    "",
                ),
            );
            append_node(st, div);
            for item in items {
                let class = if item == selected {
                    "nebula-option nebula-option-active"
                } else {
                    "nebula-option"
                };
                let cid = push_child(
                    st,
                    div,
                    HtmlNode::elem(
                        "button",
                        vec![
                            ("type".to_string(), "button".to_string()),
                            ("class".to_string(), class.to_string()),
                        ],
                        item,
                    ),
                );
                attach_action(st, cid, action.clone());
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置复选框".into(),
        html_method(state.clone(), node, |st, d| {
            let mut text = d.inputs.string(1);
            // 文本写 `-` 表示无标签复选框（只绘制勾选框）。
            if text == "-" {
                text = String::new();
            }
            if text.trim().is_empty() && !text.is_empty() {
                return Err(err("复选框文本不能为空"));
            }
            if text.is_empty() && d.inputs.string(2).trim().is_empty() {
                return Err(err("复选框文本不能为空"));
            }
            let raw_name = d.inputs.string(2).trim().to_string();
            let name = if raw_name == "-" {
                String::new()
            } else {
                raw_name
            };
            let (checked, action_index) = match d.inputs.get(3) {
                Some(Value::Func(_)) => (false, 3usize),
                Some(v) => {
                    let raw = crate::runtime::core::value::convert::any_to_string(v);
                    (parse_bool(&raw).unwrap_or(false), 4usize)
                }
                None => (false, 4usize),
            };
            let action = bind_action(d, action_index)?;
            let label = push_node(
                st,
                HtmlNode::elem(
                    "label",
                    vec![("class".to_string(), "nebula-checkbox".to_string())],
                    "",
                ),
            );
            let mut attrs = vec![
                ("type".to_string(), "checkbox".to_string()),
                ("class".to_string(), "nebula-checkbox-input".to_string()),
            ];
            if !name.is_empty() {
                attrs.push(("name".to_string(), name));
            }
            if checked {
                attrs.push(("checked".to_string(), "checked".to_string()));
            }
            let input = push_child(st, label, HtmlNode::elem("input", attrs, ""));
            push_child(
                st,
                label,
                HtmlNode::elem("span", Vec::new(), text.clone()),
            );
            if let Some(func) = action {
                st.nodes[input]
                    .attrs
                    .push(("data-nb-window".to_string(), st.token.clone()));
                st.nodes[input]
                    .attrs
                    .push(("data-nb-action".to_string(), input.to_string()));
                st.nodes[input]
                    .attrs
                    .push(("data-nb-control".to_string(), text));
                st.actions.insert(input, func);
            }
            append_node(st, label);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置下拉框".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("下拉框名称不能为空"));
            }
            let raw_selected = d.inputs.string(2).trim().to_string();
            let selected = if raw_selected == "-" {
                String::new()
            } else {
                raw_selected
            };
            let action = bind_action(d, 3)?;
            let mut items = d.inputs.string_after_list(4);
            // 允许把选项列表作为单个参数传入（列表变量或 JSON 数组文本）。
            let option_list: Option<Vec<Value>> = match d.inputs.get(4) {
                Some(Value::List(list)) => Some(list.snapshot()),
                Some(Value::Tuple(list)) => Some((**list).clone()),
                _ => None,
            };
            if let Some(list) = option_list {
                if d.inputs.len() == 5 {
                    items = list
                        .iter()
                        .map(crate::runtime::core::value::convert::any_to_string)
                        .collect();
                }
            } else if items.len() == 1 {
                let raw = items[0].trim();
                if raw.starts_with('[') && raw.ends_with(']') {
                    if let Ok(serde_json::Value::Array(arr)) =
                        serde_json::from_str::<serde_json::Value>(raw)
                    {
                        items = arr
                            .iter()
                            .map(|v| match v {
                                serde_json::Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .collect();
                    }
                }
            }
            if items.is_empty() {
                return Err(err("下拉框至少需要一个选项"));
            }
            let select = push_node(
                st,
                HtmlNode::elem(
                    "select",
                    vec![
                        ("class".to_string(), "nebula-select".to_string()),
                        ("name".to_string(), name),
                    ],
                    "",
                ),
            );
            let mut matched = false;
            for item in &items {
                if item == &selected {
                    matched = true;
                }
            }
            for (idx, item) in items.into_iter().enumerate() {
                let mut attrs = vec![("value".to_string(), item.clone())];
                if (!matched && idx == 0) || item == selected {
                    attrs.push(("selected".to_string(), "selected".to_string()));
                }
                push_child(st, select, HtmlNode::elem("option", attrs, item));
            }
            if let Some(func) = action {
                st.nodes[select]
                    .attrs
                    .push(("data-nb-window".to_string(), st.token.clone()));
                st.nodes[select]
                    .attrs
                    .push(("data-nb-action".to_string(), select.to_string()));
                st.actions.insert(select, func);
            }
            append_node(st, select);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置进度条".into(),
        html_method(state.clone(), node, |st, d| {
            let value = parse_number(d.inputs.get(1)).unwrap_or(0.0);
            let max = parse_number(d.inputs.get(2)).unwrap_or(100.0);
            let max = if max > 0.0 { max } else { 100.0 };
            let value = value.clamp(0.0, max);
            let pct = ((value / max) * 100.0).round();
            let div = push_node(
                st,
                HtmlNode::elem(
                    "div",
                    vec![
                        ("class".to_string(), "nebula-progress".to_string()),
                        ("data-value".to_string(), value.to_string()),
                        ("data-max".to_string(), max.to_string()),
                    ],
                    "",
                ),
            );
            push_child(
                st,
                div,
                HtmlNode::elem(
                    "div",
                    vec![
                        ("class".to_string(), "nebula-progress-bar".to_string()),
                        ("style".to_string(), format!("width:{}%", pct)),
                    ],
                    "",
                ),
            );
            append_node(st, div);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置原始".into(),
        html_method(state.clone(), node, |st, d| {
            let id = push_node(st, HtmlNode::raw(d.inputs.string(1)));
            append_node(st, id);
            Ok(Value::Str(String::new()))
        }),
    );
}

/// 给节点绑定函数值并写入网页动作属性（`data-nb-window` / `data-nb-action`）。
pub(super) fn attach_action(st: &mut HtmlState, id: usize, action: Option<Arc<crate::runtime::core::model::FuncBox>>) {
    let Some(func) = action else {
        return;
    };
    st.nodes[id]
        .attrs
        .push(("data-nb-window".to_string(), st.token.clone()));
    st.nodes[id]
        .attrs
        .push(("data-nb-action".to_string(), id.to_string()));
    st.actions.insert(id, func);
}
