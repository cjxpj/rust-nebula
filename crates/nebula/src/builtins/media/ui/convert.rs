//! 构建器 DOM → 原生组件树：计算样式、解析新控件、附件动作与实时画面，并把
//! `设置原始` 的 HTML 片段解析成原生可渲染的组件子树。

use markup5ever_rcdom::{Handle, NodeData};

use super::builder::{node_attr, node_classes, HtmlNode, HtmlState};
use super::image::resolve_image;
use super::model::{
    Align, Background, PanelKind, TextKind, ThemeKind, UiCheckbox, UiDoc, UiImage, UiInput,
    UiItems, UiKind, UiProgress, UiSelect, UiStyle, UiTable, UiWidget,
};
use super::style::{button_kind_from, panel_kind_from, StyleSheet, Theme};

const TEXT_TAGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6", "p", "a", "button", "th", "td", "li", "option", "span"];

/// 把构建器状态转换成原生窗口组件树。
pub(crate) fn build_ui_doc(st: &HtmlState) -> UiDoc {
    let theme = doc_theme(st);
    let palette = Theme::for_kind(theme);
    let body_inline = st
        .body_attrs
        .iter()
        .find(|(k, _)| k == "style")
        .map(|(_, v)| v.as_str());
    let root = st.stylesheet.root_style(&palette, body_inline);
    let background = if let Some((a, b)) = root.background_gradient {
        Some(Background::Gradient(a, b))
    } else {
        root.background.map(Background::Solid)
    };
    let mut doc = UiDoc {
        theme,
        background,
        foreground: root.color,
        position: st.position,
        placement: st.anchor,
        icon: st.icon_src.as_deref().and_then(resolve_image),
        icon_src: st.icon_src.clone(),
        frameless: st.frameless,
        topmost: st.topmost,
        transparent: st.transparent,
        draggable: st.draggable,
        window_action: st.window_action.clone(),
        snap: st.snap,
        snap_margin: st.snap_margin,
        snap_zone: st.snap_zone,
        widgets: Vec::new(),
    };
    for &id in &st.body {
        if let Some(widget) = convert_node(st, id, &palette, &st.stylesheet, 0) {
            doc.widgets.push(widget);
        }
    }
    if let Some(data) = &st.image {
        // 实时画面按原始像素尺寸占位，避免被普通图片的 640 高度上限缩放。
        let style = UiStyle {
            width: Some(data.width.min(i32::MAX as u32) as i32),
            height: Some(data.height.min(i32::MAX as u32) as i32),
            ..UiStyle::default()
        };
        doc.widgets.push(UiWidget {
            kind: UiKind::Image,
            style,
            image: Some(UiImage {
                src: String::new(),
                alt: String::new(),
                data: Some(data.clone()),
            }),
            ..Default::default()
        });
    }
    if let Some(anim) = st.body_animation {
        let mut wrapper = UiWidget::panel(PanelKind::Fragment);
        wrapper.children = std::mem::take(&mut doc.widgets);
        wrapper.animation = Some(anim);
        doc.widgets.push(wrapper);
    }
    doc
}

fn doc_theme(st: &HtmlState) -> ThemeKind {
    for (key, val) in &st.body_attrs {
        if key == "class" {
            if val.split_whitespace().any(|c| c == "nebula-theme-dark") {
                return ThemeKind::Dark;
            }
            if val.split_whitespace().any(|c| c == "nebula-theme-light") {
                return ThemeKind::Light;
            }
        }
    }
    ThemeKind::Light
}

fn class_flags(classes: &[&str], style: &mut UiStyle) {
    let has = |c: &str| classes.contains(&c);
    style.muted = has("nebula-muted");
    style.flat = has("nebula-flat");
    style.hero = has("nebula-hero");
    style.space_between = has("nebula-space-between");
    if has("nebula-align-center") && style.align.is_none() {
        style.align = Some(Align::Center);
    }
}

fn is_truthy_attr(node: &HtmlNode, key: &str) -> bool {
    match node_attr(node, key) {
        None => false,
        Some(v) => {
            let t = v.trim().to_ascii_lowercase();
            !(t == "false" || t == "0" || t == "off" || t == "no")
        }
    }
}

struct AncestorInfo {
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
}

fn ancestors_of(st: &HtmlState, id: usize) -> Vec<AncestorInfo> {
    let mut out = Vec::new();
    let mut cur = st.nodes[id].parent;
    while let Some(pid) = cur {
        let p = &st.nodes[pid];
        if !p.tag.is_empty() && !p.tag.starts_with('#') {
            let classes = node_classes(p).into_iter().map(|s| s.to_string()).collect();
            out.push(AncestorInfo {
                tag: p.tag.clone(),
                id: node_attr(p, "id").map(|s| s.to_string()),
                classes,
            });
        }
        cur = p.parent;
    }
    out.reverse();
    out
}

fn convert_node(
    st: &HtmlState,
    id: usize,
    theme: &Theme,
    sheet: &StyleSheet,
    depth: usize,
) -> Option<UiWidget> {
    if depth > 128 {
        return None;
    }
    let node = &st.nodes[id];
    if node.tag.is_empty() {
        // `设置原始`：把 HTML 片段解析成原生组件子树。
        return Some(raw_fragment_widget(&node.text, theme, sheet, depth));
    }
    let classes: Vec<&str> = node_classes(node);
    let id_attr = node_attr(node, "id");
    let inline_style = node_attr(node, "style");
    let ancestors = ancestors_of(st, id);
    let class_storage: Vec<Vec<&str>> = ancestors
        .iter()
        .map(|a| a.classes.iter().map(|s| s.as_str()).collect())
        .collect();
    let anc_keys: Vec<super::style::NodeKey<'_>> = ancestors
        .iter()
        .enumerate()
        .map(|(i, a)| super::style::NodeKey {
            tag: &a.tag,
            id: a.id.as_deref(),
            classes: &class_storage[i],
        })
        .collect();
    let key = super::style::NodeKey {
        tag: &node.tag,
        id: id_attr,
        classes: &classes,
    };
    let mut style = sheet.resolve(theme, &key, &anc_keys, inline_style);
    class_flags(&classes, &mut style);
    let _ = &style;
    let tag = node.tag.as_str();
    let has = |c: &str| classes.contains(&c);

    let mut widget = match tag {
        "h1" => text_widget(TextKind::H1, node, &classes),
        "h2" => text_widget(TextKind::H2, node, &classes),
        "h3" => text_widget(TextKind::H3, node, &classes),
        "h4" => text_widget(TextKind::H4, node, &classes),
        "h5" => text_widget(TextKind::H5, node, &classes),
        "h6" => text_widget(TextKind::H6, node, &classes),
        "p" => text_widget(TextKind::Paragraph, node, &classes),
        "span" if node.children.is_empty() => text_widget(TextKind::Paragraph, node, &classes),
        "span" => {
            let mut panel = UiWidget::panel(PanelKind::Plain);
            panel.children = node
                .children
                .iter()
                .filter_map(|&cid| convert_node(st, cid, theme, sheet, depth + 1))
                .collect();
            panel
        }
        "#text" => text_widget(TextKind::Paragraph, node, &classes),
        "a" => {
            if has("nebula-btn") {
                UiWidget {
                    kind: UiKind::Button(button_kind_from(&classes)),
                    text: node.text.clone(),
                    href: node_attr(node, "href").map(str::to_string),
                    ..Default::default()
                }
            } else {
                UiWidget {
                    kind: UiKind::Text(TextKind::Link),
                    text: node.text.clone(),
                    href: node_attr(node, "href").map(str::to_string),
                    ..Default::default()
                }
            }
        }
        "button" => UiWidget {
            kind: UiKind::Button(button_kind_from(&classes)),
            text: node.text.clone(),
            ..Default::default()
        },
        "input" => convert_input(node, &classes),
        "textarea" => UiWidget {
            kind: UiKind::Textarea,
            input: Some(UiInput {
                name: node_attr(node, "name").unwrap_or("").to_string(),
                placeholder: node_attr(node, "placeholder").unwrap_or("").to_string(),
                value: node.text.clone(),
                input_type: super::model::InputType::Text,
                readonly: is_truthy_attr(node, "readonly"),
                disabled: is_truthy_attr(node, "disabled"),
                ..Default::default()
            }),
            ..Default::default()
        },
        "select" => convert_select(node, st),
        "hr" => UiWidget {
            kind: UiKind::Divider,
            ..Default::default()
        },
        "img" => {
            let src = node_attr(node, "src").unwrap_or("").to_string();
            let alt = node_attr(node, "alt").unwrap_or("").to_string();
            let data = resolve_image(&src);
            UiWidget {
                kind: UiKind::Image,
                image: Some(UiImage { src, alt, data }),
                ..Default::default()
            }
        }
        "table" => convert_table(st, node),
        "ul" | "ol" => {
            let mut col = UiWidget::panel(PanelKind::Col);
            for &cid in &node.children {
                let item = &st.nodes[cid];
                if item.tag == "li" {
                    col.children.push(UiWidget::text(
                        TextKind::Paragraph,
                        format!("• {}", item.text),
                    ));
                }
            }
            col
        }
        "label" if has("nebula-checkbox") => convert_checkbox(st, id, node),
        "div" if has("nebula-checkbox") => convert_checkbox(st, id, node),
        "div" if has("nebula-progress") => convert_progress(node),
        "div" if has("nebula-tabs") || has("nebula-options") => convert_items(st, node, &classes),
        _ => {
            let mut panel = UiWidget::panel(panel_kind_from(&classes));
            panel.children = node
                .children
                .iter()
                .filter_map(|&cid| convert_node(st, cid, theme, sheet, depth + 1))
                .collect();
            panel
        }
    };

    if let UiKind::Text(kind) = widget.kind {
        if has("nebula-brand") {
            widget.kind = UiKind::Text(TextKind::Brand);
        } else if has("nebula-badge") {
            widget.kind = UiKind::Text(TextKind::Badge);
        } else if has("nebula-lead") {
            widget.kind = UiKind::Text(TextKind::Lead);
        } else if has("nebula-icon") {
            widget.kind = UiKind::Text(TextKind::Icon);
        } else if has("nebula-hero") && kind == TextKind::Paragraph {
            widget.kind = UiKind::Text(TextKind::Lead);
        }
    }
    if widget.action.is_none() {
        widget.action = st.actions.get(&id).cloned();
        if widget.action.is_none() && matches!(widget.kind, UiKind::Checkbox) {
            if let Some(input_id) = node.children.iter().copied().find(|&cid| {
                st.nodes[cid].tag == "input"
            }) {
                widget.action = st.actions.get(&input_id).cloned();
            }
        }
    }
    widget.style = style;
    widget.animation = node.animation;
    widget.time_format = node.time_format.clone();
    Some(widget)
}

fn text_widget(kind: TextKind, node: &HtmlNode, _classes: &[&str]) -> UiWidget {
    UiWidget::text(kind, node.text.clone())
}

fn convert_input(node: &HtmlNode, classes: &[&str]) -> UiWidget {
    let typ = node_attr(node, "type").unwrap_or("text");
    if typ.eq_ignore_ascii_case("checkbox") {
        let name = node_attr(node, "name").unwrap_or("").to_string();
        return UiWidget {
            kind: UiKind::Checkbox,
            text: String::new(),
            checkbox: Some(UiCheckbox {
                key: if name.is_empty() { String::new() } else { name.clone() },
                name,
                checked: is_truthy_attr(node, "checked"),
                disabled: is_truthy_attr(node, "disabled"),
            }),
            ..Default::default()
        };
    }
    let _ = classes;
    let mut input_type = super::model::InputType::parse(typ);
    if input_type == super::model::InputType::Text && classes.contains(&"nebula-password") {
        input_type = super::model::InputType::Password;
    }
    UiWidget {
        kind: UiKind::Input,
        input: Some(UiInput {
            name: node_attr(node, "name").unwrap_or("").to_string(),
            placeholder: node_attr(node, "placeholder").unwrap_or("").to_string(),
            value: node_attr(node, "value").unwrap_or("").to_string(),
            input_type,
            readonly: is_truthy_attr(node, "readonly"),
            disabled: is_truthy_attr(node, "disabled"),
            min: node_attr(node, "min").and_then(|v| v.parse::<f64>().ok()),
            max: node_attr(node, "max").and_then(|v| v.parse::<f64>().ok()),
            step: node_attr(node, "step").and_then(|v| v.parse::<f64>().ok()),
        }),
        ..Default::default()
    }
}

fn convert_checkbox(st: &HtmlState, label_id: usize, node: &HtmlNode) -> UiWidget {
    let mut name = String::new();
    let mut checked = false;
    let mut disabled = false;
    let mut text = String::new();
    let mut action = st.actions.get(&label_id).cloned();
    for &cid in &node.children {
        let child = &st.nodes[cid];
        match child.tag.as_str() {
            "input" => {
                name = node_attr(child, "name").unwrap_or("").to_string();
                checked = is_truthy_attr(child, "checked");
                disabled = is_truthy_attr(child, "disabled");
                if action.is_none() {
                    action = st.actions.get(&cid).cloned();
                }
            }
            "span" | "#text" => {
                if text.is_empty() {
                    text = child.text.clone();
                } else {
                    text.push_str(&child.text);
                }
            }
            _ => {}
        }
    }
    let key = if name.is_empty() {
        text.clone()
    } else {
        name.clone()
    };
    UiWidget {
        kind: UiKind::Checkbox,
        text,
        action,
        checkbox: Some(UiCheckbox {
            name,
            checked,
            disabled,
            key,
        }),
        ..Default::default()
    }
}

fn convert_select(node: &HtmlNode, st: &HtmlState) -> UiWidget {
    let name = node_attr(node, "name").unwrap_or("").to_string();
    let mut items = Vec::new();
    let mut selected = String::new();
    for &cid in &node.children {
        let child = &st.nodes[cid];
        if child.tag == "option" {
            if is_truthy_attr(child, "selected") || selected.is_empty() {
                selected = child.text.clone();
            }
            items.push(child.text.clone());
        }
    }
    let key = if name.is_empty() {
        selected.clone()
    } else {
        name.clone()
    };
    UiWidget {
        kind: UiKind::Select,
        select: Some(UiSelect {
            name,
            items,
            selected,
            key,
        }),
        ..Default::default()
    }
}

fn convert_progress(node: &HtmlNode) -> UiWidget {
    let value = node_attr(node, "data-value")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0);
    let max = node_attr(node, "data-max")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(100.0);
    let max = if max > 0.0 { max } else { 100.0 };
    UiWidget {
        kind: UiKind::Progress,
        progress: Some(UiProgress {
            value: value.clamp(0.0, max),
            max,
        }),
        ..Default::default()
    }
}

fn convert_items(st: &HtmlState, node: &HtmlNode, classes: &[&str]) -> UiWidget {
    let has = |c: &str| classes.contains(&c);
    let kind = if has("nebula-tabs") {
        UiKind::Tabs
    } else {
        UiKind::Options
    };
    let active_class = if kind == UiKind::Tabs {
        "nebula-tab-active"
    } else {
        "nebula-option-active"
    };
    let mut items = Vec::new();
    let mut selected = String::new();
    let mut action = None;
    for &cid in &node.children {
        let child = &st.nodes[cid];
        if child.tag != "button" {
            continue;
        }
        if node_classes(child).contains(&active_class) {
            selected = child.text.clone();
        }
        if action.is_none() {
            action = st.actions.get(&cid).cloned();
        }
        items.push(child.text.clone());
    }
    UiWidget {
        kind,
        items: Some(UiItems { items, selected }),
        action,
        ..Default::default()
    }
}

fn convert_table(st: &HtmlState, node: &HtmlNode) -> UiWidget {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    for &sec in &node.children {
        let sec_node = &st.nodes[sec];
        if sec_node.tag == "thead" {
            for &tr in &sec_node.children {
                for &th in &st.nodes[tr].children {
                    columns.push(st.nodes[th].text.clone());
                }
            }
        } else if sec_node.tag == "tbody" {
            for &tr in &sec_node.children {
                let row = st.nodes[tr]
                    .children
                    .iter()
                    .map(|&td| st.nodes[td].text.clone())
                    .collect();
                rows.push(row);
            }
        }
    }
    UiWidget {
        kind: UiKind::Table,
        table: Some(UiTable { columns, rows }),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// `设置原始`：HTML 片段 → 临时构建器 DOM → 原生组件
// ---------------------------------------------------------------------------

fn raw_fragment_widget(
    html: &str,
    theme: &Theme,
    sheet: &StyleSheet,
    depth: usize,
) -> UiWidget {
    let mut temp = HtmlState::fragment();
    let Ok(dom) = crate::builtins::ext::parse_html(html) else {
        return UiWidget::panel(PanelKind::Fragment);
    };
    let body = find_body(&dom.document);
    let roots: Vec<Handle> = body.children.borrow().iter().cloned().collect();
    for child in roots {
        collect_dom(&child, &mut temp, None, 0);
    }
    let mut fragment = UiWidget::panel(PanelKind::Fragment);
    for &id in &temp.body {
        if let Some(w) = convert_node(&temp, id, theme, sheet, depth + 1) {
            fragment.children.push(w);
        }
    }
    fragment
}

fn find_body(node: &Handle) -> Handle {
    if let NodeData::Element { name, .. } = &node.data {
        if &*name.local == "body" {
            return node.clone();
        }
    }
    for c in node.children.borrow().iter() {
        if let NodeData::Element { name, .. } = &c.data {
            if &*name.local == "body" {
                return c.clone();
            }
        }
    }
    for c in node.children.borrow().iter() {
        let found = find_body(c);
        if let NodeData::Element { name, .. } = &found.data {
            if &*name.local == "body" {
                return found;
            }
        }
    }
    node.clone()
}

fn dom_inner_text(node: &Handle) -> String {
    if let NodeData::Text { contents } = &node.data {
        return contents.borrow().to_string();
    }
    let mut out = String::new();
    for c in node.children.borrow().iter() {
        out.push_str(&dom_inner_text(c));
    }
    out
}

fn collect_dom(node: &Handle, st: &mut HtmlState, parent: Option<usize>, depth: usize) {
    if depth > 64 {
        return;
    }
    match &node.data {
        NodeData::Text { contents } => {
            let text = contents.borrow().trim().to_string();
            if text.is_empty() {
                return;
            }
            let n = HtmlNode::elem("#text", Vec::new(), text);
            match parent {
                Some(p) => {
                    super::builder::push_child(st, p, n);
                }
                None => {
                    let id = super::builder::push_node(st, n);
                    st.body.push(id);
                }
            }
        }
        NodeData::Element { name, attrs, .. } => {
            let tag = String::from(&*name.local);
            if matches!(
                tag.as_str(),
                "html" | "head" | "body" | "script" | "style" | "meta" | "link" | "title" | "template" | "noscript"
            ) {
                let children: Vec<Handle> = node.children.borrow().iter().cloned().collect();
                for c in children {
                    collect_dom(&c, st, parent, depth + 1);
                }
                return;
            }
            if tag == "br" {
                return;
            }
            let mut attr_list: Vec<(String, String)> = Vec::new();
            for attr in attrs.borrow().iter() {
                let key = match &attr.name.prefix {
                    Some(p) => format!("{}:{}", &**p, &*attr.name.local),
                    None => String::from(&*attr.name.local),
                };
                attr_list.push((key, attr.value.to_string()));
            }
            let text = if TEXT_TAGS.contains(&tag.as_str()) {
                dom_inner_text(node)
            } else {
                String::new()
            };
            let n = HtmlNode::elem(&tag, attr_list, text);
            let is_void = matches!(tag.as_str(), "input" | "img" | "hr");
            let id = match parent {
                Some(p) => super::builder::push_child(st, p, n),
                None => {
                    let id = super::builder::push_node(st, n);
                    st.body.push(id);
                    id
                }
            };
            if is_void || TEXT_TAGS.contains(&tag.as_str()) {
                return;
            }
            let children: Vec<Handle> = node.children.borrow().iter().cloned().collect();
            for c in children {
                collect_dom(&c, st, Some(id), depth + 1);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::ui::builder::{self, HtmlNode, HtmlState};
    use crate::builtins::ui::model::{Edges, PanelKind, UiKind};
    use crate::builtins::ui::style::Theme;

    #[test]
    fn convert_resolves_css_inline_controls_and_raw_html() {
        let mut st = HtmlState::fragment();
        let mut sheet = StyleSheet::default();
        sheet.extend(
            ":root{--accent:#123456}\
             body{background:#101112;color:#eeeeee}\
             .panel{background:var(--accent);padding:12px}",
        );
        st.stylesheet = sheet;
        let root = builder::push_node(
            &mut st,
            HtmlNode::elem(
                "div",
                vec![
                    ("class".to_string(), "panel".to_string()),
                    ("style".to_string(), "width:240px".to_string()),
                ],
                "",
            ),
        );
        st.body.push(root);

        let label = builder::push_child(
            &mut st,
            root,
            HtmlNode::elem(
                "label",
                vec![("class".to_string(), "nebula-checkbox".to_string())],
                "",
            ),
        );
        builder::push_child(
            &mut st,
            label,
            HtmlNode::elem(
                "input",
                vec![
                    ("type".to_string(), "checkbox".to_string()),
                    ("name".to_string(), "auto".to_string()),
                    ("checked".to_string(), "checked".to_string()),
                ],
                "",
            ),
        );
        builder::push_child(&mut st, label, HtmlNode::elem("span", vec![], "自动更新"));

        let sel = builder::push_child(
            &mut st,
            root,
            HtmlNode::elem(
                "select",
                vec![
                    ("class".to_string(), "nebula-select".to_string()),
                    ("name".to_string(), "engine".to_string()),
                ],
                "",
            ),
        );
        builder::push_child(
            &mut st,
            sel,
            HtmlNode::elem(
                "option",
                vec![
                    ("value".to_string(), "MySQL".to_string()),
                    ("selected".to_string(), "selected".to_string()),
                ],
                "MySQL",
            ),
        );
        builder::push_child(
            &mut st,
            sel,
            HtmlNode::elem("option", vec![], "PostgreSQL"),
        );

        builder::push_child(
            &mut st,
            root,
            HtmlNode::elem(
                "div",
                vec![
                    ("class".to_string(), "nebula-progress".to_string()),
                    ("data-value".to_string(), "40".to_string()),
                    ("data-max".to_string(), "100".to_string()),
                ],
                "",
            ),
        );
        builder::push_child(
            &mut st,
            root,
            HtmlNode::raw("<p class=\"nebula-lead\">原始段落</p><button class=\"nebula-btn\">原按钮</button>"),
        );

        let doc = build_ui_doc(&st);
        assert_eq!(doc.background, Some(Background::Solid(0x101112)));
        assert_eq!(doc.foreground, Some(0xEEEEEE));
        let panel = &doc.widgets[0];
        assert_eq!(panel.style.width, Some(240));
        assert_eq!(panel.style.background, Some(0x123456));
        assert_eq!(panel.style.padding, Some(Edges::all(12)));

        let cb = &panel.children[0];
        assert!(matches!(cb.kind, UiKind::Checkbox));
        assert_eq!(cb.text, "自动更新");
        assert!(cb.checkbox.as_ref().unwrap().checked);
        let selw = &panel.children[1];
        assert!(matches!(selw.kind, UiKind::Select));
        assert_eq!(selw.select.as_ref().unwrap().selected, "MySQL");
        assert_eq!(
            selw.select.as_ref().unwrap().items,
            vec!["MySQL".to_string(), "PostgreSQL".to_string()]
        );
        let prog = &panel.children[2];
        assert!(matches!(prog.kind, UiKind::Progress));
        assert_eq!(prog.progress.unwrap().value, 40.0);
        let frag = &panel.children[3];
        assert!(matches!(frag.kind, UiKind::Panel(PanelKind::Fragment)));
        assert_eq!(frag.children.len(), 2);
        assert!(matches!(frag.children[0].kind, UiKind::Text(TextKind::Lead)));
        assert!(matches!(frag.children[1].kind, UiKind::Button(_)));
        let _ = Theme::for_kind(ThemeKind::Light);
    }

    #[test]
    fn live_time_node_carries_time_format() {
        let mut st = HtmlState::fragment();
        let mut node = HtmlNode::elem("p", Vec::new(), "现在：");
        node.time_format = Some("yyyy-MM".to_string());
        let id = builder::push_node(&mut st, node);
        st.body.push(id);
        let doc = build_ui_doc(&st);
        assert_eq!(doc.widgets[0].text, "现在：");
        assert_eq!(doc.widgets[0].time_format.as_deref(), Some("yyyy-MM"));
        assert_eq!(doc.widgets[0].live_text().len(), "现在：".len() + 7);
    }

    #[test]
    fn placement_and_position_are_carried_into_doc() {
        let mut st = HtmlState::fragment();
        st.window_id = 42;
        st.position = Some((120, 80));
        st.anchor = Some(crate::builtins::ui::model::WindowPlacement {
            anchor: 7,
            direction: crate::builtins::ui::model::WindowDirection::Left,
        });
        let node = builder::push_node(&mut st, HtmlNode::elem("p", Vec::new(), "左侧"));
        st.body.push(node);
        let doc = build_ui_doc(&st);
        assert_eq!(doc.position, Some((120, 80)));
        assert_eq!(
            doc.placement,
            Some(crate::builtins::ui::model::WindowPlacement {
                anchor: 7,
                direction: crate::builtins::ui::model::WindowDirection::Left,
            })
        );
    }

    #[test]
    fn realtime_image_widget_keeps_pixel_size() {
        let mut st = HtmlState::fragment();
        let (w, h) = (16u32, 700u32);
        let mut raw = Vec::new();
        raw.extend_from_slice(&w.to_le_bytes());
        raw.extend_from_slice(&h.to_le_bytes());
        raw.resize(8 + (w * h * 4) as usize, 0);
        st.image = crate::builtins::ui::image::raw_image_data(&raw);
        let doc = build_ui_doc(&st);
        let img = &doc.widgets[0];
        assert!(matches!(img.kind, UiKind::Image));
        assert_eq!(img.style.width, Some(w as i32));
        assert_eq!(img.style.height, Some(h as i32));
    }

    #[test]
    fn raw_html_tables_and_lists_convert() {
        let mut st = HtmlState::fragment();
        let root = builder::push_node(
            &mut st,
            HtmlNode::raw(
                "<table><thead><tr><th>id</th><th>name</th></tr></thead><tbody><tr><td>1</td><td>Alice</td></tr></tbody></table><ul><li>甲</li><li>乙</li></ul>",
            ),
        );
        st.body.push(root);
        let doc = build_ui_doc(&st);
        let frag = &doc.widgets[0];
        assert_eq!(frag.children.len(), 2);
        let table = &frag.children[0];
        assert!(matches!(table.kind, UiKind::Table));
        let t = table.table.as_ref().unwrap();
        assert_eq!(t.columns, vec!["id".to_string(), "name".to_string()]);
        assert_eq!(t.rows, vec![vec!["1".to_string(), "Alice".to_string()]]);
        let list = &frag.children[1];
        assert_eq!(list.children.len(), 2);
        assert!(list.children[0].text.contains('甲'));
    }
}
