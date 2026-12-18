use super::*;

// ---------------------------------------------------------------------------
// YAML
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct YLine {
    pub(super) indent: usize,
    pub(super) content: String,
}

pub fn parse_yaml(text: &str) -> Node {
    let lines = yaml_lines(text);
    if lines.is_empty() {
        return Node::Map(IndexMap::new());
    }
    let mut i = 0;
    parse_yaml_block(&lines, &mut i, lines[0].indent)
}

pub(super) fn yaml_lines(text: &str) -> Vec<YLine> {
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim_start_matches(|c| c == ' ' || c == '\t');
        let indent = raw.len() - trimmed.len();
        let content = strip_yaml_comment(trimmed).trim_end();
        if !content.is_empty() {
            out.push(YLine {
                indent,
                content: content.to_string(),
            });
        }
    }
    out
}

pub(super) fn strip_yaml_comment(s: &str) -> &str {
    let b = s.as_bytes();
    let (mut i, mut quote, mut escape) = (0, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if quote == b'"' {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                quote = 0;
            }
        } else if quote == b'\'' {
            if c == b'\'' {
                if i + 1 < b.len() && b[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'#' if i == 0 || b[i - 1].is_ascii_whitespace() => return &s[..i],
                _ => {}
            }
        }
        i += 1;
    }
    s
}

pub(super) fn is_seq_line(content: &str) -> bool {
    content == "-" || content.starts_with("- ")
}

pub(super) fn parse_yaml_block(lines: &[YLine], i: &mut usize, indent: usize) -> Node {
    if *i >= lines.len() {
        return Node::Map(IndexMap::new());
    }
    if is_seq_line(&lines[*i].content) {
        parse_yaml_seq(lines, i, indent)
    } else {
        parse_yaml_map(lines, i, indent)
    }
}

pub(super) fn parse_yaml_map(lines: &[YLine], i: &mut usize, indent: usize) -> Node {
    let mut map = IndexMap::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent < indent || (line.indent == indent && is_seq_line(&line.content)) {
            break;
        }
        if line.indent > indent {
            *i += 1;
            continue;
        }
        let Some((key, rest)) = split_yaml_key(&line.content) else {
            *i += 1;
            continue;
        };
        *i += 1;
        let value = if !rest.is_empty() {
            parse_flow_or_scalar(rest)
        } else if *i < lines.len() && lines[*i].indent > indent {
            let child_indent = lines[*i].indent;
            parse_yaml_block(lines, i, child_indent)
        } else {
            Node::Null
        };
        map.insert(key, value);
    }
    Node::Map(map)
}

pub(super) fn parse_yaml_seq(lines: &[YLine], i: &mut usize, indent: usize) -> Node {
    let mut out = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent != indent || !is_seq_line(&line.content) {
            break;
        }
        let after_dash = &line.content[1..];
        let rest = after_dash.trim_start();
        let item_indent = indent + 1 + (after_dash.len() - rest.len());
        *i += 1;
        if rest.is_empty() {
            if *i < lines.len() && lines[*i].indent > indent {
                let child_indent = lines[*i].indent;
                out.push(parse_yaml_block(lines, i, child_indent));
            } else {
                out.push(Node::Null);
            }
        } else if split_yaml_key(rest).is_some() {
            // `- name: a` 是序列中的映射项，后续缩进行属于同一个映射。
            let start = *i;
            let mut end = start;
            while end < lines.len() && lines[end].indent > indent {
                end += 1;
            }
            let mut block = Vec::with_capacity(1 + end - start);
            block.push(YLine {
                indent: item_indent,
                content: rest.to_string(),
            });
            block.extend_from_slice(&lines[start..end]);
            let mut bi = 0;
            out.push(parse_yaml_block(&block, &mut bi, item_indent));
            *i = end;
        } else {
            out.push(parse_flow_or_scalar(rest));
        }
    }
    Node::Seq(out)
}

pub(super) fn split_yaml_key(s: &str) -> Option<(String, &str)> {
    let b = s.as_bytes();
    let (mut i, mut quote, mut escape) = (0, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if quote == b'"' {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                quote = 0;
            }
        } else if quote == b'\'' {
            if c == b'\'' {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b':' if i + 1 == b.len() || b[i + 1].is_ascii_whitespace() => {
                    return Some((unquote_yaml(s[..i].trim()), s[i + 1..].trim()));
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

pub(super) fn parse_flow_or_scalar(s: &str) -> Node {
    let s = s.trim();
    if s.starts_with('[') && s.ends_with(']') {
        let mut out = Vec::new();
        for part in split_flow_items(&s[1..s.len() - 1]) {
            if !part.trim().is_empty() {
                out.push(parse_flow_or_scalar(part.trim()));
            }
        }
        return Node::Seq(out);
    }
    if s.starts_with('{') && s.ends_with('}') {
        let mut map = IndexMap::new();
        for part in split_flow_items(&s[1..s.len() - 1]) {
            if let Some((k, v)) = split_yaml_key(part.trim()) {
                map.insert(k, parse_flow_or_scalar(v));
            }
        }
        return Node::Map(map);
    }
    parse_scalar(s)
}

pub(super) fn split_flow_items(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut start, mut depth, mut quote, mut i) = (0, 0i32, 0u8, 0);
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if quote == b'"' && c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'[' | b'{' => depth += 1,
                b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    out.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

pub(super) fn parse_scalar(s: &str) -> Node {
    let s = s.trim();
    if s.is_empty() {
        return Node::Null;
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return Node::Str(unescape_double(&s[1..s.len() - 1]));
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Node::Str(s[1..s.len() - 1].replace("''", "'"));
    }
    if s.eq_ignore_ascii_case("null") || s == "~" {
        return Node::Null;
    }
    if s.eq_ignore_ascii_case("true") {
        return Node::Bool(true);
    }
    if s.eq_ignore_ascii_case("false") {
        return Node::Bool(false);
    }
    if let Ok(n) = s.parse::<i64>() {
        return Node::Int(n);
    }
    if (s.contains('.') || s.contains('e') || s.contains('E'))
        && !s.eq_ignore_ascii_case("nan")
        && !s.eq_ignore_ascii_case("inf")
        && !s.eq_ignore_ascii_case("-inf")
    {
        if let Ok(f) = s.parse::<f64>() {
            return Node::Float(f);
        }
    }
    Node::Str(s.to_string())
}

pub(super) fn unquote_yaml(s: &str) -> String {
    match parse_scalar(s) {
        Node::Str(v) => v,
        n => n.as_text(),
    }
}

pub(super) fn unescape_double(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub fn yaml_dump(node: &Node, indent: usize) -> String {
    match node {
        Node::Map(m) => {
            if m.is_empty() {
                return "{}\n".to_string();
            }
            let mut out = String::new();
            let pad = " ".repeat(indent);
            for (k, v) in m {
                match v {
                    Node::Map(cm) if !cm.is_empty() => {
                        out.push_str(&format!("{}{}:\n", pad, k));
                        out.push_str(&yaml_dump(v, indent + 2));
                    }
                    Node::Seq(s) if !s.is_empty() => {
                        out.push_str(&format!("{}{}:\n", pad, k));
                        out.push_str(&yaml_dump(v, indent + 2));
                    }
                    Node::Map(_) => out.push_str(&format!("{}{}: {{}}\n", pad, k)),
                    Node::Seq(_) => out.push_str(&format!("{}{}: []\n", pad, k)),
                    _ => out.push_str(&format!(
                        "{}{}: {}\n",
                        pad,
                        k,
                        yaml_scalar_literal(&v.as_text())
                    )),
                }
            }
            out
        }
        Node::Seq(items) => {
            if items.is_empty() {
                return "[]\n".to_string();
            }
            let mut out = String::new();
            let pad = " ".repeat(indent);
            for item in items {
                match item {
                    Node::Map(m) if !m.is_empty() => {
                        out.push_str(&format!("{}- \n", pad));
                        out.push_str(&yaml_dump(item, indent + 2));
                    }
                    Node::Seq(s) if !s.is_empty() => {
                        out.push_str(&format!("{}- \n", pad));
                        out.push_str(&yaml_dump(item, indent + 2));
                    }
                    _ => out.push_str(&format!(
                        "{}- {}\n",
                        pad,
                        yaml_scalar_literal(&item.as_text())
                    )),
                }
            }
            out
        }
        _ => format!("{}\n", yaml_scalar_literal(&node.as_text())),
    }
}

pub(super) fn yaml_scalar_literal(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.trim() != s
        || s.chars().any(|c| c.is_control())
        || s.contains(": ")
        || s.contains(" #")
        || s.starts_with(|c: char| {
            matches!(
                c,
                '#' | '['
                    | ']'
                    | '{'
                    | '}'
                    | '&'
                    | '*'
                    | '!'
                    | '|'
                    | '>'
                    | '\''
                    | '"'
                    | '%'
                    | '@'
                    | '\u{60}'
                    | '-'
                    | '?'
                    | ':'
            )
        })
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "~"
        )
        || s.parse::<f64>().is_ok();
    if !needs_quote {
        return s.to_string();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn set_yaml_path(cur: &mut Node, segs: &[String], value: &str) {
    if segs.is_empty() {
        return;
    }
    if !matches!(cur, Node::Map(_)) {
        *cur = Node::Map(IndexMap::new());
    }
    let Node::Map(map) = cur else { return };
    if segs.len() == 1 {
        map.insert(segs[0].clone(), Node::Str(value.to_string()));
        return;
    }
    let entry = map
        .entry(segs[0].clone())
        .or_insert_with(|| Node::Map(IndexMap::new()));
    set_yaml_path(entry, &segs[1..], value);
}
