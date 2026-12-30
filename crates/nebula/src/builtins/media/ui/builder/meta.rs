//! 页面元信息、样式 / 动画 / 尺寸属性与布局创建方法。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{
    add_body_attr, add_node_attr, animation_kind, apply_body_animation, apply_node_animation,
    build_window_class, html_method, parse_layout_classes, push_node, value_to_int, HtmlMeta,
    HtmlNode, HtmlState,
};
use crate::builtins::err;
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

pub(super) fn register(
    m: &mut HashMap<String, NasFunc>,
    state: &Arc<Mutex<HtmlState>>,
    node: Option<usize>,
) {
    m.insert(
        "设置页面标题".into(),
        html_method(state.clone(), node, |st, d| {
            st.title = d.inputs.string(1);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置语言".into(),
        html_method(state.clone(), node, |st, d| {
            st.lang = d.inputs.string(1).trim().to_string();
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置样式".into(),
        html_method(state.clone(), node, |st, d| {
            let css = d.inputs.string(1);
            if !css.trim().is_empty() {
                st.stylesheet.extend(&css);
                st.styles.push(css);
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置脚本".into(),
        html_method(state.clone(), node, |st, d| {
            st.scripts.push(d.inputs.string(1));
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置元信息".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("元信息名称不能为空"));
            }
            st.metas.push(HtmlMeta {
                tag: "meta".to_string(),
                attrs: vec![
                    ("name".to_string(), name),
                    ("content".to_string(), d.inputs.string(2)),
                ],
            });
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置图标".into(),
        html_method(state.clone(), node, |st, d| {
            let src = d.inputs.string(1).trim().to_string();
            st.icon_src = if src.is_empty() { None } else { Some(src.clone()) };
            st.metas.push(HtmlMeta {
                tag: "link".to_string(),
                attrs: vec![
                    ("rel".to_string(), "icon".to_string()),
                    ("href".to_string(), src),
                ],
            });
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置背景".into(),
        html_method(state.clone(), node, |st, d| {
            let val = d.inputs.string(1).trim().to_string();
            if val.is_empty() {
                return Err(err("背景不能为空"));
            }
            match val.as_str() {
                "深色" | "dark" => add_body_attr(st, "class", "nebula-theme-dark"),
                "浅色" | "light" => add_body_attr(st, "class", "nebula-theme-light"),
                _ => add_body_attr(st, "style", &format!("background:{}", val)),
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置居中".into(),
        html_method(state.clone(), node, |st, _d| {
            add_node_attr(st, "class", "nebula-align-center");
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置动画".into(),
        html_method(state.clone(), node, |st, d| {
            let (kind, class) = animation_kind(&d.inputs.string(1));
            let delay = d
                .inputs
                .string(2)
                .trim()
                .parse::<f64>()
                .unwrap_or(0.0)
                .max(0.0);
            if let Some(top) = st.stack.last().copied() {
                apply_node_animation(st, top, kind, class, delay);
            } else {
                apply_body_animation(st, kind, class, delay);
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置平铺".into(),
        html_method(state.clone(), node, |st, _d| {
            add_node_attr(st, "class", "nebula-flat");
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置两端对齐".into(),
        html_method(state.clone(), node, |st, _d| {
            add_node_attr(st, "class", "nebula-space-between");
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置宽度".into(),
        html_method(state.clone(), node, |st, d| {
            let px = d
                .inputs
                .get(1)
                .and_then(value_to_int)
                .ok_or_else(|| err("宽度需要像素数值"))?;
            if px <= 0 {
                return Err(err("宽度必须大于 0"));
            }
            add_node_attr(st, "style", &format!("width:{}px;flex:0 0 auto", px.min(7680)));
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置高度".into(),
        html_method(state.clone(), node, |st, d| {
            let px = d
                .inputs
                .get(1)
                .and_then(value_to_int)
                .ok_or_else(|| err("高度需要像素数值"))?;
            if px <= 0 {
                return Err(err("高度必须大于 0"));
            }
            add_node_attr(st, "style", &format!("height:{}px;flex:0 0 auto", px.min(4320)));
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置伸展".into(),
        html_method(state.clone(), node, |st, d| {
            let weight = match d.inputs.get(1) {
                Some(Value::Number(n)) => crate::runtime::core::value::number::to_f64(n),
                Some(Value::Str(s)) => crate::runtime::core::value::number::parse(s)
                    .map(|n| crate::runtime::core::value::number::to_f64(&n))
                    .unwrap_or(1.0),
                _ => 1.0,
            };
            if weight <= 0.0 {
                return Err(err("伸展权重必须大于 0"));
            }
            let weight = (weight * 100.0).round() / 100.0;
            add_node_attr(
                st,
                "style",
                &format!("flex:{} 1 0;min-width:0;min-height:0", weight),
            );
            Ok(Value::Str(String::new()))
        }),
    );
    {
        let s2 = state.clone();
        let create_inline = html_method(state.clone(), node, move |st, d| {
            if d.len() > 1 {
                return Err(err("创建行布局 只接受一个参数：多个类名请用双引号包住"));
            }
            let (classes, id) = parse_layout_classes(&d.inputs.string(1));
            let mut attrs: Vec<(String, String)> = Vec::new();
            if !classes.is_empty() {
                attrs.push(("class".to_string(), classes.join(" ")));
            }
            if !id.is_empty() {
                attrs.push(("id".to_string(), id));
            }
            let nid = push_node(st, HtmlNode::elem("span", attrs, ""));
            match node {
                Some(parent) => {
                    st.nodes[nid].parent = Some(parent);
                    st.nodes[parent].children.push(nid);
                }
                None => st.body.push(nid),
            }
            st.stack.push(nid);
            Ok(Value::Class(build_window_class(s2.clone(), Some(nid))))
        });
        m.insert("创建行布局".into(), create_inline.clone());
        m.insert("创建span".into(), create_inline);
    }
    m.insert(
        "设置属性".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("属性名不能为空"));
            }
            let val = d.inputs.string(2);
            add_node_attr(st, &name, &val);
            Ok(Value::Str(String::new()))
        }),
    );
    {
        let s2 = state.clone();
        m.insert(
            "创建布局".into(),
            html_method(state.clone(), node, move |st, d| {
                if d.len() > 1 {
                    return Err(err("创建布局 只接受一个参数：多个类名请用双引号包住"));
                }
                let (classes, id) = parse_layout_classes(&d.inputs.string(1));
                let mut attrs: Vec<(String, String)> = Vec::new();
                if !classes.is_empty() {
                    attrs.push(("class".to_string(), classes.join(" ")));
                }
                if !id.is_empty() {
                    attrs.push(("id".to_string(), id));
                }
                let nid = push_node(st, HtmlNode::elem("div", attrs, ""));
                match node {
                    Some(parent) => {
                        st.nodes[nid].parent = Some(parent);
                        st.nodes[parent].children.push(nid);
                    }
                    None => st.body.push(nid),
                }
                st.stack.push(nid);
                Ok(Value::Class(build_window_class(s2.clone(), Some(nid))))
            }),
        );
    }
    m.insert(
        "id".into(),
        html_method(state.clone(), node, |st, d| {
            let val = d
                .inputs
                .string(1)
                .trim()
                .trim_start_matches('#')
                .to_string();
            let Some(&top) = st.stack.last() else {
                return Ok(Value::Str(String::new()));
            };
            let attrs = &mut st.nodes[top].attrs;
            if val.is_empty() {
                attrs.retain(|(k, _)| k != "id");
            } else if let Some(entry) = attrs.iter_mut().find(|(k, _)| k == "id") {
                entry.1 = val;
            } else {
                attrs.push(("id".to_string(), val));
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "class".into(),
        html_method(state.clone(), node, |st, d| {
            let mut classes: Vec<String> = Vec::new();
            for i in 1..=d.len() {
                for tok in d.inputs.string(i).split_whitespace() {
                    let cls = crate::builtins::ui::style::html_style_class(tok);
                    if !cls.is_empty() {
                        classes.push(cls);
                    }
                }
            }
            for cls in classes {
                add_node_attr(st, "class", &cls);
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "清空".into(),
        html_method(state.clone(), node, |st, _d| {
            st.nodes.clear();
            st.body.clear();
            st.stack.clear();
            st.actions.clear();
            st.image = None;
            Ok(Value::Str(String::new()))
        }),
    );
}
