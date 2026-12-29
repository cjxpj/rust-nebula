//! 主题、颜色解析与原生可用的 CSS 子集样式引擎。
//!
//! `设置样式` 写入的 CSS 除了原样输出到网页 HTML，还会被这里解析成规则表，
//! 在原生窗口构建组件树时按 `选择器 + 行内样式` 计算成 [`UiStyle`]。
//!
//! 支持的选择器：标签、`.class`、`#id`、后代组合（空格）、逗号并列、`*`、`:root`。
//! 支持的属性：width/height/min-*/max-*、padding*、margin*、gap、background/
//! background-color（纯色与 linear-gradient）、color、border/border-width/
//! border-color、border-radius、font-size、font-weight、text-decoration、
//! text-align、flex/flex-grow、flex-direction、justify-content、display、opacity。

use std::collections::HashMap;

use super::model::{Align, Axis, Background, ButtonKind, Edges, ThemeKind, UiStyle};

/// 主题色板。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Theme {
    pub bg: u32,
    pub surface: u32,
    pub text: u32,
    pub muted: u32,
    pub border: u32,
    pub primary: u32,
    pub primary_text: u32,
    pub badge_bg: u32,
    pub badge_text: u32,
    pub hero_bg: u32,
    pub hero_from: u32,
    pub hero_to: u32,
    pub hero_text: u32,
    pub hero_muted: u32,
}

impl Theme {
    pub fn for_kind(kind: ThemeKind) -> Theme {
        match kind {
            ThemeKind::Light => Theme {
                bg: 0xF5F6FA,
                surface: 0xFFFFFF,
                text: 0x1F2937,
                muted: 0x6B7280,
                border: 0xE5E7EB,
                primary: 0x4F46E5,
                primary_text: 0xFFFFFF,
                badge_bg: 0xEEF2FF,
                badge_text: 0x4338CA,
                hero_bg: 0x4F46E5,
                hero_from: 0x4F46E5,
                hero_to: 0x7C3AED,
                hero_text: 0xFFFFFF,
                hero_muted: 0xE0E7FF,
            },
            ThemeKind::Dark => Theme {
                bg: 0x0B1220,
                surface: 0x111827,
                text: 0xE5E7EB,
                muted: 0x9CA3AF,
                border: 0x1F2937,
                primary: 0x6366F1,
                primary_text: 0xFFFFFF,
                badge_bg: 0x312E81,
                badge_text: 0xC7D2FE,
                hero_bg: 0x4338CA,
                hero_from: 0x4338CA,
                hero_to: 0x6D28D9,
                hero_text: 0xFFFFFF,
                hero_muted: 0xE0E7FF,
            },
        }
    }

    fn var(&self, name: &str) -> Option<String> {
        let hex = |c: u32| format!("#{:06x}", c);
        Some(match name {
            "--nebula-primary" => hex(self.primary),
            "--nebula-primary-dark" => hex(darken(self.primary)),
            "--nebula-bg" => hex(self.bg),
            "--nebula-surface" => hex(self.surface),
            "--nebula-text" => hex(self.text),
            "--nebula-muted" => hex(self.muted),
            "--nebula-border" => hex(self.border),
            "--nebula-radius" => "12px".to_string(),
            "--nebula-hero-from" => hex(self.hero_from),
            "--nebula-hero-to" => hex(self.hero_to),
            "--nebula-badge-bg" => hex(self.badge_bg),
            "--nebula-badge-text" => hex(self.badge_text),
            _ => return None,
        })
    }
}

pub(crate) fn darken(color: u32) -> u32 {
    let r = ((color >> 16) & 0xFF) * 9 / 10;
    let g = ((color >> 8) & 0xFF) * 9 / 10;
    let b = (color & 0xFF) * 9 / 10;
    (r << 16) | (g << 8) | b
}

/// 按钮样式配色。
pub(crate) fn button_colors(kind: ButtonKind, theme: Theme, parent_bg: u32) -> (u32, u32, Option<u32>) {
    match kind {
        ButtonKind::Primary => (theme.primary, theme.primary_text, None),
        ButtonKind::Secondary => (theme.surface, theme.primary, Some(theme.primary)),
        ButtonKind::Success => (0x16A34A, 0xFFFFFF, None),
        ButtonKind::Warning => (0xD97706, 0xFFFFFF, None),
        ButtonKind::Danger => (0xDC2626, 0xFFFFFF, None),
        ButtonKind::Ghost => (parent_bg, theme.primary, Some(theme.border)),
        ButtonKind::Default => (theme.surface, theme.text, Some(theme.border)),
    }
}

/// 节点选择器匹配用的键。
#[derive(Clone, Copy)]
pub(crate) struct NodeKey<'a> {
    pub tag: &'a str,
    pub id: Option<&'a str>,
    pub classes: &'a [&'a str],
}

#[derive(Clone, Debug)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

impl SimpleSelector {
    fn parse(raw: &str) -> Option<SimpleSelector> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let mut sel = SimpleSelector {
            tag: None,
            id: None,
            classes: Vec::new(),
        };
        let mut mode = ' ';
        let mut cur = String::new();
        for ch in raw.chars() {
            if ch == '.' || ch == '#' {
                if !cur.is_empty() {
                    match mode {
                        '.' => sel.classes.push(std::mem::take(&mut cur)),
                        '#' => sel.id = Some(std::mem::take(&mut cur)),
                        _ => {
                            let tag = std::mem::take(&mut cur).to_ascii_lowercase();
                            if tag != "*" {
                                sel.tag = Some(tag);
                            }
                        }
                    }
                }
                mode = ch;
            } else {
                cur.push(ch);
            }
        }
        if !cur.is_empty() {
            match mode {
                '.' => sel.classes.push(cur),
                '#' => sel.id = Some(cur),
                _ => {
                    let tag = cur.to_ascii_lowercase();
                    if tag != "*" {
                        sel.tag = Some(tag);
                    }
                }
            }
        }
        Some(sel)
    }

    fn specificity(&self) -> u32 {
        let mut s = 0;
        if self.id.is_some() {
            s += 100;
        }
        s += self.classes.len() as u32 * 10;
        if self.tag.is_some() {
            s += 1;
        }
        s
    }

    fn matches(&self, node: &NodeKey<'_>) -> bool {
        if let Some(tag) = &self.tag {
            if !node.tag.eq_ignore_ascii_case(tag) {
                return false;
            }
        }
        if let Some(id) = &self.id {
            if node.id != Some(id.as_str()) {
                return false;
            }
        }
        for cls in &self.classes {
            if !node.classes.iter().any(|c| *c == cls) {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Debug)]
struct Selector {
    chain: Vec<SimpleSelector>,
    specificity: u32,
}

impl Selector {
    fn parse(raw: &str) -> Option<Selector> {
        let parts: Vec<&str> = raw.split_whitespace().collect();
        if parts.is_empty() {
            return None;
        }
        let mut chain = Vec::new();
        for p in parts {
            if p == ">" {
                continue;
            }
            if p.starts_with(':') {
                // 伪类 / 伪元素不参与原生匹配（`:root` 的自定义属性另行收集）。
                return None;
            }
            chain.push(SimpleSelector::parse(p)?);
        }
        let specificity = chain.iter().map(|s| s.specificity()).sum();
        Some(Selector { chain, specificity })
    }

    fn matches(&self, node: &NodeKey<'_>, ancestors: &[NodeKey<'_>]) -> bool {
        let Some(last) = self.chain.last() else {
            return false;
        };
        if !last.matches(node) {
            return false;
        }
        if self.chain.len() == 1 {
            return true;
        }
        let mut idx = self.chain.len() - 2;
        for anc in ancestors.iter().rev() {
            if self.chain[idx].matches(anc) {
                if idx == 0 {
                    return true;
                }
                idx -= 1;
            }
        }
        false
    }
}

#[derive(Clone, Debug)]
struct Rule {
    selectors: Vec<Selector>,
    declarations: Vec<(String, String)>,
}

/// 解析后的样式表。
#[derive(Clone, Debug, Default)]
pub(crate) struct StyleSheet {
    rules: Vec<Rule>,
    vars: HashMap<String, String>,
    /// `:root` / `html` / `body` 上的全局声明（背景、前景色等）。
    root_decls: Vec<(String, String)>,
}

impl StyleSheet {
    pub fn extend(&mut self, css: &str) {
        let clean = strip_comments(css);
        let bytes = clean.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // 找到选择器与 `{`
            let selector_start = i;
            let Some(open_rel) = clean[i..].find('{') else {
                break;
            };
            let open = i + open_rel;
            let selector_text = clean[selector_start..open].trim().trim_start_matches('@');
            let Some(close_rel) = clean[open + 1..].find('}') else {
                break;
            };
            let close = open + 1 + close_rel;
            let body = &clean[open + 1..close];
            i = close + 1;
            let declarations = parse_declarations(body);
            if declarations.is_empty() {
                continue;
            }
            let is_global = selector_text.split(',').any(|s| {
                let t = s.trim().to_ascii_lowercase();
                t == ":root" || t == "html" || t == "body"
            });
            if is_global {
                for (name, value) in &declarations {
                    if name.starts_with("--") {
                        self.vars.insert(name.clone(), value.clone());
                    } else {
                        self.root_decls.push((name.clone(), value.clone()));
                    }
                }
                continue;
            }
            let selectors: Vec<Selector> = selector_text
                .split(',')
                .filter_map(Selector::parse)
                .filter(|s| !s.chain.iter().any(|p| {
                    // 仅包含 `:root` / `html` / `body` 的规则由全局主题处理，不参与组件匹配。
                    p.tag.as_deref() == Some("html") && p.classes.is_empty() && p.id.is_none()
                }))
                .collect();
            if selectors.is_empty() {
                continue;
            }
            self.rules.push(Rule {
                selectors,
                declarations,
            });
        }
    }

    /// 计算页面根（`body` / `:root`）样式：全局规则 → body 行内 `style`。
    pub fn root_style(&self, theme: &Theme, body_inline_style: Option<&str>) -> UiStyle {
        let mut style = UiStyle::default();
        apply_declarations(&mut style, &self.root_decls, theme, &self.vars);
        if let Some(inline) = body_inline_style {
            let decls = parse_declarations(inline);
            apply_declarations(&mut style, &decls, theme, &self.vars);
        }
        style
    }

    /// 计算一个节点的最终样式：样式表规则（按优先级与顺序）→ 行内 `style`。
    pub fn resolve(
        &self,
        theme: &Theme,
        node: &NodeKey<'_>,
        ancestors: &[NodeKey<'_>],
        inline_style: Option<&str>,
    ) -> UiStyle {
        let mut style = UiStyle::default();
        #[allow(clippy::type_complexity)]
        let mut matched: Vec<(u32, usize, &[(String, String)])> = Vec::new();
        for (order, rule) in self.rules.iter().enumerate() {
            let mut spec = 0u32;
            let mut hit = false;
            for sel in &rule.selectors {
                if sel.matches(node, ancestors) {
                    hit = true;
                    spec = spec.max(sel.specificity);
                }
            }
            if hit {
                matched.push((spec, order, rule.declarations.as_slice()));
            }
        }
        matched.sort_by_key(|(spec, order, _)| (*spec, *order));
        for (_, _, decls) in matched {
            apply_declarations(&mut style, decls, theme, &self.vars);
        }
        if let Some(inline) = inline_style {
            let decls = parse_declarations(inline);
            apply_declarations(&mut style, &decls, theme, &self.vars);
        }
        style
    }
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn parse_declarations(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in body.split(';') {
        let Some((key, value)) = part.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_end_matches("!important").trim().to_string();
        if key.is_empty() || value.is_empty() {
            continue;
        }
        out.push((key, value));
    }
    out
}

fn apply_declarations(
    style: &mut UiStyle,
    decls: &[(String, String)],
    theme: &Theme,
    vars: &HashMap<String, String>,
) {
    for (key, raw) in decls {
        if key.starts_with("--") {
            continue;
        }
        let value = resolve_vars(raw, theme, vars);
        match key.as_str() {
            "width" => style.width = parse_px(&value).filter(|v| *v > 0),
            "height" => style.height = parse_px(&value).filter(|v| *v > 0),
            "min-width" => style.min_width = parse_px(&value).filter(|v| *v > 0),
            "min-height" => style.min_height = parse_px(&value).filter(|v| *v > 0),
            "max-width" => style.max_width = parse_px(&value).filter(|v| *v > 0),
            "max-height" => style.max_height = parse_px(&value).filter(|v| *v > 0),
            "padding" => {
                if let Some(e) = parse_edges(&value) {
                    style.padding = Some(e);
                }
            }
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
                let mut e = style.padding.unwrap_or_default();
                if let Some(v) = parse_px(&value) {
                    match key.as_str() {
                        "padding-top" => e.top = v,
                        "padding-right" => e.right = v,
                        "padding-bottom" => e.bottom = v,
                        _ => e.left = v,
                    }
                    style.padding = Some(e);
                }
            }
            "margin" => {
                if let Some(e) = parse_edges(&value) {
                    style.margin = e;
                }
            }
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
                if let Some(v) = parse_px(&value) {
                    match key.as_str() {
                        "margin-top" => style.margin.top = v,
                        "margin-right" => style.margin.right = v,
                        "margin-bottom" => style.margin.bottom = v,
                        _ => style.margin.left = v,
                    }
                }
            }
            "gap" | "row-gap" | "column-gap" => style.gap = parse_px(&value),
            "color" => {
                if let Some(c) = parse_color(&value, theme) {
                    style.color = Some(c);
                }
            }
            "background" | "background-color" => {
                if value.trim().eq_ignore_ascii_case("transparent")
                    || value.trim().eq_ignore_ascii_case("none")
                {
                    style.background = None;
                    style.background_gradient = None;
                } else if let Some(bg) = parse_background(&value, theme) {
                    match bg {
                        Background::Solid(c) => {
                            style.background = Some(c);
                            style.background_gradient = None;
                        }
                        Background::Gradient(a, b) => {
                            style.background = None;
                            style.background_gradient = Some((a, b));
                        }
                    }
                }
            }
            "border-radius" => style.radius = parse_px(&value).filter(|v| *v >= 0),
            "border" => {
                let lower = value.to_ascii_lowercase();
                if lower == "none" || lower == "0" {
                    style.border_width = Some(0);
                } else {
                    let mut width = 1;
                    let mut color = None;
                    for tok in value.split_whitespace() {
                        if tok.eq_ignore_ascii_case("none") {
                            width = 0;
                        } else if let Some(w) = parse_px(tok) {
                            width = w.max(0);
                        } else if let Some(c) = parse_color(tok, theme) {
                            color = Some(c);
                        }
                    }
                    style.border_width = Some(width);
                    if color.is_some() {
                        style.border_color = color;
                    }
                }
            }
            "border-width" => {
                if let Some(w) = parse_px(&value) {
                    style.border_width = Some(w.max(0));
                }
            }
            "border-color" => {
                if let Some(c) = parse_color(&value, theme) {
                    style.border_color = Some(c);
                }
            }
            "font-size" => style.font_size = parse_px(&value).filter(|v| *v > 0),
            "font-weight" => {
                let v = value.trim().to_ascii_lowercase();
                if v == "bold" || v == "bolder" {
                    style.bold = Some(true);
                } else if v == "normal" || v == "lighter" {
                    style.bold = Some(false);
                } else if let Ok(n) = v.parse::<u32>() {
                    style.bold = Some(n >= 600);
                }
            }
            "text-decoration" => {
                style.underline = Some(value.to_ascii_lowercase().contains("underline"));
            }
            "text-align" => {
                style.align = Some(match value.trim().to_ascii_lowercase().as_str() {
                    "center" => Align::Center,
                    "right" | "end" => Align::Right,
                    _ => Align::Left,
                });
            }
            "flex" => {
                let first = value.split_whitespace().next().unwrap_or("0");
                if first.eq_ignore_ascii_case("none") {
                    style.grow = 0.0;
                } else if let Ok(n) = first.parse::<f32>() {
                    style.grow = n.max(0.0);
                }
            }
            "flex-grow" => {
                if let Ok(n) = value.trim().parse::<f32>() {
                    style.grow = n.max(0.0);
                }
            }
            "flex-direction" => {
                style.direction = Some(match value.trim().to_ascii_lowercase().as_str() {
                    "row" | "row-reverse" => Axis::Row,
                    _ => Axis::Col,
                });
            }
            "justify-content" => match value.trim().to_ascii_lowercase().as_str() {
                "space-between" => style.space_between = true,
                "center" => style.align = Some(Align::Center),
                "flex-end" | "end" | "right" => style.align = Some(Align::Right),
                _ => {}
            },
            "display" => style.hidden = value.trim().eq_ignore_ascii_case("none"),
            "opacity" => {
                if let Ok(n) = value.trim().parse::<f32>() {
                    style.opacity = n.clamp(0.0, 1.0);
                }
            }
            _ => {}
        }
    }
}

fn resolve_vars(raw: &str, theme: &Theme, vars: &HashMap<String, String>) -> String {
    let mut out = raw.to_string();
    for _ in 0..4 {
        let Some(start) = out.find("var(") else {
            break;
        };
        let Some(rel_end) = out[start + 4..].find(')') else {
            break;
        };
        let end = start + 4 + rel_end;
        let inner = out[start + 4..end].trim();
        let (name, fallback) = match inner.split_once(',') {
            Some((n, f)) => (n.trim(), Some(f.trim())),
            None => (inner, None),
        };
        let value = vars
            .get(name)
            .cloned()
            .or_else(|| theme.var(name))
            .or_else(|| fallback.map(|f| f.to_string()))
            .unwrap_or_default();
        out.replace_range(start..=end, &value);
    }
    out
}

pub(crate) fn parse_px(raw: &str) -> Option<i32> {
    let v = raw.trim();
    if v.is_empty() {
        return None;
    }
    let v = v.strip_suffix("px").unwrap_or(v).trim();
    let n = v.parse::<f32>().ok()?;
    Some(n.round() as i32)
}

fn parse_edges(raw: &str) -> Option<Edges> {
    let vals: Vec<i32> = raw
        .split_whitespace()
        .filter_map(parse_px)
        .collect();
    match vals.len() {
        1 => Some(Edges::all(vals[0])),
        2 => Some(Edges {
            top: vals[0],
            right: vals[1],
            bottom: vals[0],
            left: vals[1],
        }),
        3 => Some(Edges {
            top: vals[0],
            right: vals[1],
            bottom: vals[2],
            left: vals[1],
        }),
        4 => Some(Edges {
            top: vals[0],
            right: vals[1],
            bottom: vals[2],
            left: vals[3],
        }),
        _ => None,
    }
}

/// 解析 CSS 颜色（`#rgb` / `#rrggbb` / `rgb()` / `rgba()` / 常用颜色名 / `var()`）。
pub(crate) fn parse_color(raw: &str, theme: &Theme) -> Option<u32> {
    let value = resolve_vars(raw.trim(), theme, &HashMap::new());
    let v = value.trim().to_ascii_lowercase();
    if let Some(hex) = v.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
            }
            6 | 8 => u32::from_str_radix(&hex[0..6], 16).ok(),
            _ => None,
        };
    }
    if let Some(rest) = v.strip_prefix("rgb(").or_else(|| v.strip_prefix("rgba(")) {
        let inner = rest.strip_suffix(')').unwrap_or(rest);
        let nums: Vec<u8> = inner
            .split(',')
            .take(3)
            .filter_map(|p| p.trim().parse::<f32>().ok())
            .map(|n| n.round().clamp(0.0, 255.0) as u8)
            .collect();
        if nums.len() == 3 {
            return Some(u32::from(nums[0]) << 16 | u32::from(nums[1]) << 8 | u32::from(nums[2]));
        }
    }
    named_color(&v)
}

/// 解析 `linear-gradient(a,b)` 或纯色背景。
pub(crate) fn parse_background(raw: &str, theme: &Theme) -> Option<Background> {
    let value = raw.trim();
    if let Some(idx) = value.find("linear-gradient(") {
        let inner = &value[idx + "linear-gradient(".len()..];
        let inner = inner.split(')').next().unwrap_or(inner);
        let mut colors = Vec::new();
        for part in inner.split(',') {
            let part = part.trim();
            if part.contains("deg") || part.starts_with("to ") {
                continue;
            }
            if let Some(c) = parse_color(part, theme) {
                colors.push(c);
            }
        }
        if colors.len() >= 2 {
            return Some(Background::Gradient(colors[0], colors[1]));
        }
        if colors.len() == 1 {
            return Some(Background::Solid(colors[0]));
        }
        return None;
    }
    parse_color(value, theme).map(Background::Solid)
}

fn named_color(v: &str) -> Option<u32> {
    Some(match v {
        "white" => 0xFFFFFF,
        "black" => 0x000000,
        "red" => 0xEF4444,
        "green" => 0x22C55E,
        "blue" => 0x3B82F6,
        "yellow" => 0xEAB308,
        "orange" => 0xF97316,
        "purple" => 0x8B5CF6,
        "pink" => 0xEC4899,
        "gray" | "grey" => 0x6B7280,
        "lightgray" | "lightgrey" => 0xD1D5DB,
        "darkgray" | "darkgrey" => 0x374151,
        "cyan" => 0x06B6D4,
        "teal" => 0x14B8A6,
        _ => return None,
    })
}

/// 内置样式名 -> 内置类名（`创建布局` / 各类附加类名共用）。
pub(crate) fn html_style_class(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() || name == "-" {
        return String::new();
    }
    match name {
        "品牌" | "brand" => "nebula-brand",
        "主视觉" | "首屏" | "hero" => "nebula-hero",
        "徽标" | "标签" | "badge" | "tag" => "nebula-badge",
        "引导" | "引言" | "lead" => "nebula-lead",
        "图标" | "icon" => "nebula-icon",
        "弱化" | "次要文字" | "muted" => "nebula-muted",
        "居中" | "center" => "nebula-align-center",
        "悬停" | "悬浮" | "hover" => "nebula-hover",
        "按钮组" | "操作" | "actions" => "nebula-actions",
        _ => name,
    }
    .to_string()
}

/// 从内置类名解析面板类型。
pub(crate) fn panel_kind_from(classes: &[&str]) -> super::model::PanelKind {
    use super::model::PanelKind::*;
    let has = |c: &str| classes.contains(&c);
    if has("nebula-page") {
        Page
    } else if has("nebula-fullscreen") {
        Fullscreen
    } else if has("nebula-center-card") {
        CenterCard
    } else if has("nebula-center") {
        Center
    } else if has("nebula-container") {
        Container
    } else if has("nebula-header") {
        Header
    } else if has("nebula-footer") {
        Footer
    } else if has("nebula-main") {
        Main
    } else if has("nebula-nav") {
        Nav
    } else if has("nebula-aside") {
        Aside
    } else if has("nebula-section") {
        Section
    } else if has("nebula-card") {
        Card
    } else if has("nebula-row") {
        Row
    } else if has("nebula-col") {
        Col
    } else if has("nebula-grid") {
        Grid
    } else if has("nebula-form") {
        Form
    } else {
        Plain
    }
}

/// 从内置类名解析按钮样式。
pub(crate) fn button_kind_from(classes: &[&str]) -> ButtonKind {
    let has = |c: &str| classes.contains(&c);
    if has("nebula-btn-primary") {
        ButtonKind::Primary
    } else if has("nebula-btn-secondary") {
        ButtonKind::Secondary
    } else if has("nebula-btn-success") {
        ButtonKind::Success
    } else if has("nebula-btn-warning") {
        ButtonKind::Warning
    } else if has("nebula-btn-danger") {
        ButtonKind::Danger
    } else if has("nebula-btn-ghost") {
        ButtonKind::Ghost
    } else {
        ButtonKind::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme::for_kind(ThemeKind::Dark)
    }

    #[test]
    fn css_rules_resolve_with_specificity() {
        let mut sheet = StyleSheet::default();
        sheet.extend(
            ".card{color:#fff;padding:12px;border:1px solid #333;border-radius:8px}\
             #main{background:#0b1220;width:240px}\
             .card.active{color:var(--nebula-primary)}",
        );
        let t = theme();
        let classes = ["card", "active"];
        let node = NodeKey {
            tag: "div",
            id: Some("main"),
            classes: &classes,
        };
        let style = sheet.resolve(&t, &node, &[], None);
        assert_eq!(style.color, Some(t.primary));
        assert_eq!(style.background, Some(0x0B1220));
        assert_eq!(style.width, Some(240));
        assert_eq!(style.padding, Some(Edges::all(12)));
        assert_eq!(style.border_width, Some(1));
        assert_eq!(style.radius, Some(8));
    }

    #[test]
    fn inline_style_overrides_stylesheet() {
        let mut sheet = StyleSheet::default();
        sheet.extend(".box{background:#111;padding:4px}");
        let t = theme();
        let classes = ["box"];
        let node = NodeKey {
            tag: "div",
            id: None,
            classes: &classes,
        };
        let style = sheet.resolve(&t, &node, &[], Some("background: rgb(255, 0, 0); padding: 8px"));
        assert_eq!(style.background, Some(0xFF0000));
        assert_eq!(style.padding, Some(Edges::all(8)));
    }

    #[test]
    fn descendant_selector_matches_ancestor() {
        let mut sheet = StyleSheet::default();
        sheet.extend(".sidebar .item{color:#ff0000}");
        let t = theme();
        let parent_classes = ["sidebar"];
        let parent = NodeKey {
            tag: "div",
            id: None,
            classes: &parent_classes,
        };
        let child_classes = ["item"];
        let child = NodeKey {
            tag: "div",
            id: None,
            classes: &child_classes,
        };
        let style = sheet.resolve(&t, &child, &[parent], None);
        assert_eq!(style.color, Some(0xFF0000));
    }

    #[test]
    fn gradient_and_display_none_parse() {
        let mut sheet = StyleSheet::default();
        sheet.extend(".hero{background:linear-gradient(135deg,#4f46e5,#0ea5e9)}.hide{display:none}");
        let t = theme();
        let hero_classes = ["hero"];
        let hero = NodeKey {
            tag: "div",
            id: None,
            classes: &hero_classes,
        };
        let style = sheet.resolve(&t, &hero, &[], None);
        assert_eq!(style.background_gradient, Some((0x4F46E5, 0x0EA5E9)));
        let hide_classes = ["hide"];
        let hide = NodeKey {
            tag: "div",
            id: None,
            classes: &hide_classes,
        };
        assert!(sheet.resolve(&t, &hide, &[], None).hidden);
    }
}
