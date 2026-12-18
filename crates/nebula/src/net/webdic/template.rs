use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum EscCtx {
    Html,
    AttrUnquoted,
    JsStr,
    JsVal,
    Css,
    Url,
}

pub(super) const URL_ATTRS: &[&str] = &[
    "action",
    "cite",
    "data",
    "formaction",
    "href",
    "manifest",
    "poster",
    "src",
];

pub(super) const FILTER_FAILSAFE: &str = "ZgotmplZ";

/// 极简模板渲染：把 {{.键}} / {{键}}（含 {{- .键 -}} 裁剪标记）按所在上下文 转义后替换；
/// {键} 单花括号形式（本引擎扩展）与双花括号共用同一上下文 escaper，仅在命中模板数据键时替换。
/// {{raw .键}} 是显式原文输出，使用处必须自行保证内容可信。
pub(super) fn render_template(html: &str, data: &HashMap<String, Value>) -> String {
    let re_tmpl = Regex::new(r#"\{\{[^}]*\}\}|\{[^\s{}<>&"'=:,;()]+\}"#).unwrap();
    let mut out = String::with_capacity(html.len());
    let mut st = TmplState::default();
    let mut last = 0usize;
    for m in re_tmpl.find_iter(html) {
        st.feed(&html[last..m.start()], &mut out);
        last = m.end();
        let token = m.as_str();
        if let Some(inner) = token.strip_prefix("{{").and_then(|s| s.strip_suffix("}}")) {
            let mut body = inner.trim();
            body = body.trim_matches('-').trim();
            let (raw, body) = match body.strip_prefix("raw") {
                Some(rest)
                    if rest
                        .chars()
                        .next()
                        .map(|c| c.is_whitespace())
                        .unwrap_or(false) =>
                {
                    (true, rest.trim_start())
                }
                _ => (false, body),
            };
            let name = body.strip_prefix('.').unwrap_or(body).trim();
            if name.is_empty() || name.chars().any(|c| c.is_whitespace()) {
                out.push_str(token);
                continue;
            }
            let v = data.get(name);
            if raw {
                out.push_str(&v.map(any_to_string).unwrap_or_default());
            } else {
                out.push_str(&escape_value(st.ctx(), v));
            }
        } else {
            let name = &token[1..token.len() - 1];
            match data.get(name) {
                Some(v) => out.push_str(&escape_value(st.ctx(), Some(v))),
                None => out.push_str(token),
            }
        }
    }
    st.feed(&html[last..], &mut out);
    out
}

/// 按上下文转义一个模板值。
pub(super) fn escape_value(ctx: EscCtx, v: Option<&Value>) -> String {
    let s = v.map(any_to_string).unwrap_or_default();
    match ctx {
        EscCtx::Html => html_escape(&s),
        EscCtx::AttrUnquoted => attr_escape(&s),
        EscCtx::Url => {
            if is_safe_url(&s) {
                attr_escape(&s)
            } else {
                format!("#{}", FILTER_FAILSAFE)
            }
        }
        EscCtx::JsStr => js_str_escape(&s),
        EscCtx::JsVal => js_value(v),
        EscCtx::Css => css_escape(&s),
    }
}

/// 把值序列化成可安全嵌入 script 的 JSON 字面量。
pub(super) fn js_value(v: Option<&Value>) -> String {
    let json = match v {
        None | Some(Value::Null) => "null".to_string(),
        Some(v) => serde_json::to_string(&value_to_json(v)).unwrap_or_else(|_| "null".to_string()),
    };
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// URL 过滤：相对 URL 或 http/https/mailto/tel 之外视为不安全。
/// scheme 中的空白与控制字符先剔除再判断，避免 java\tscript: 这类混淆。
pub(super) fn is_safe_url(s: &str) -> bool {
    let probe = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c.is_control());
    if let Some(i) = probe.find(':') {
        let proto = &probe[..i];
        if !proto.contains('/') {
            let mut norm = String::new();
            for c in proto.chars() {
                if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') {
                    norm.push(c.to_ascii_lowercase());
                } else if !c.is_ascii_whitespace() && !c.is_control() {
                    return false;
                }
            }
            if !matches!(norm.as_str(), "http" | "https" | "mailto" | "tel") {
                return false;
            }
        }
    }
    true
}

/// JS 字符串转义。
pub(super) fn js_str_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push_str("\\u0000"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{000b}' => out.push_str("\\u000b"),
            '\u{000c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\u0022"),
            '`' => out.push_str("\\u0060"),
            '&' => out.push_str("\\u0026"),
            '\'' => out.push_str("\\u0027"),
            '+' => out.push_str("\\u002b"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\\' => out.push_str("\\\\"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

/// CSS 转义：剔除控制字符，其余用 CSS 反斜杠转义。
pub(super) fn css_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            continue;
        }
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\3c "),
            '>' => out.push_str("\\3e "),
            '&' => out.push_str("\\26 "),
            ';' => out.push_str("\\3b "),
            '{' => out.push_str("\\7b "),
            '}' => out.push_str("\\7d "),
            '(' => out.push_str("\\28 "),
            ')' => out.push_str("\\29 "),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Default)]
pub(super) struct TmplState {
    pub(super) raw: Option<&'static str>,
    pub(super) js_quote: Option<char>,
    pub(super) in_tag: bool,
    pub(super) tag_name: String,
    pub(super) closing: bool,
    pub(super) attr_name: String,
    pub(super) attr_in_value: bool,
    pub(super) attr_expect_value: bool,
    pub(super) attr_quote: Option<char>,
}

impl TmplState {
    /// 当前占位所处的转义上下文。
    pub(super) fn ctx(&self) -> EscCtx {
        if let Some(raw) = self.raw {
            return match raw {
                "script" => {
                    if self.js_quote.is_some() {
                        EscCtx::JsStr
                    } else {
                        EscCtx::JsVal
                    }
                }
                _ => EscCtx::Css,
            };
        }
        if self.in_tag && self.attr_in_value {
            if URL_ATTRS.contains(&self.attr_name.as_str()) {
                return EscCtx::Url;
            }
            if self.attr_quote.is_none() {
                return EscCtx::AttrUnquoted;
            }
        }
        EscCtx::Html
    }

    /// 消化一段模板原文（不含 {{...}} 占位），更新状态并原样写进输出。
    pub(super) fn feed(&mut self, text: &str, out: &mut String) {
        let cs: Vec<char> = text.chars().collect();
        let mut i = 0usize;
        while i < cs.len() {
            let c = cs[i];

            if let Some(raw) = self.raw {
                if raw == "script" {
                    if let Some(q) = self.js_quote {
                        if c == '\\' {
                            out.push(c);
                            i += 1;
                            if i < cs.len() {
                                out.push(cs[i]);
                                i += 1;
                            }
                            continue;
                        }
                        if c == q {
                            self.js_quote = None;
                        }
                    } else if c == '"' || c == '\'' || c == '`' {
                        self.js_quote = Some(c);
                    } else if c == '<' && starts_ci(&cs[i..], "</script") {
                        self.raw = None;
                    }
                } else if c == '<' && starts_ci(&cs[i..], "</style") {
                    self.raw = None;
                }
                out.push(c);
                i += 1;
                continue;
            }

            if !self.in_tag {
                if c == '<' && !starts_ci(&cs[i..], "<!") {
                    self.in_tag = true;
                    self.closing = starts_ci(&cs[i..], "</");
                    self.tag_name.clear();
                    self.attr_name.clear();
                    self.attr_in_value = false;
                    self.attr_expect_value = false;
                    self.attr_quote = None;
                }
                out.push(c);
                i += 1;
                continue;
            }

            if let Some(q) = self.attr_quote {
                if c == q {
                    self.attr_quote = None;
                    self.attr_expect_value = false;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if c == '>' {
                self.in_tag = false;
                let end = self.closing;
                let name = self.tag_name.clone();
                self.closing = false;
                self.attr_expect_value = false;
                self.attr_quote = None;
                if !end && (name == "script" || name == "style") {
                    self.raw = Some(if name == "script" { "script" } else { "style" });
                    self.js_quote = None;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if c.is_whitespace() {
                if !(self.attr_expect_value && self.attr_quote.is_none()) {
                    self.attr_in_value = false;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if self.closing {
                out.push(c);
                i += 1;
                continue;
            }
            if self.tag_name.is_empty() && !self.attr_in_value {
                if c == '/' {
                    out.push(c);
                    i += 1;
                    continue;
                }
                let start = i;
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '=' && cs[i] != '>' {
                    i += 1;
                }
                self.tag_name = cs[start..i].iter().collect::<String>().to_ascii_lowercase();
                out.extend(&cs[start..i]);
                continue;
            }
            if c == '=' {
                self.attr_in_value = true;
                self.attr_expect_value = true;
                out.push(c);
                i += 1;
                continue;
            }
            if self.attr_in_value && (c == '"' || c == '\'') {
                self.attr_quote = Some(c);
                self.attr_expect_value = false;
                out.push(c);
                i += 1;
                continue;
            }
            let start = i;
            if self.attr_in_value {
                self.attr_expect_value = false;
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '>' {
                    i += 1;
                }
            } else {
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '=' && cs[i] != '>' {
                    i += 1;
                }
                self.attr_name = cs[start..i].iter().collect::<String>().to_ascii_lowercase();
                self.attr_in_value = true;
                self.attr_expect_value = false;
            }
            out.extend(&cs[start..i]);
        }
    }
}

/// 判断 chars 是否以 pat 开头（ASCII 大小写不敏感）。
pub(super) fn starts_ci(chars: &[char], pat: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    if chars.len() < p.len() {
        return false;
    }
    chars[..p.len()]
        .iter()
        .zip(p.iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// 属性值转义：HTML 特殊字符之外，把空白、等号、反引号和控件字符编码成实体，
/// 使值即使落在无引号属性里也不会提前结束属性或引入新属性。
pub(super) fn attr_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            ' ' => out.push_str("&#32;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\u{000c}' => out.push_str("&#12;"),
            '=' => out.push_str("&#61;"),
            '\u{0060}' => out.push_str("&#96;"),
            c if c.is_control() => out.push_str(&format!("&#{};", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

/// HTML 转义。
pub(super) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}
