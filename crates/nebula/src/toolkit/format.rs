use std::sync::LazyLock;

use regex::Regex;

const INDENT: &str = "    ";

/// 去掉行首空格与制表符。
fn trim_leading_blank(line: &str) -> &str {
    line.trim_start_matches([' ', '\t'])
}

/// 为行加指定层级缩进，空行保持为空。
fn pad(depth: usize, line: &str) -> String {
    if line.is_empty() {
        return String::new();
    }
    let mut s = String::with_capacity(INDENT.len() * depth + line.len());
    for _ in 0..depth {
        s.push_str(INDENT);
    }
    s.push_str(line);
    s
}

/// 行首缩进宽度（空格计 1，制表符计 4）。
fn leading_ws_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// 判断是否为「未在本行闭合的跨行注释起始行」。
fn is_block_comment_open(t: &str) -> bool {
    let t = trim_leading_blank(t);
    t.starts_with("/*") && !t[2..].contains("*/")
}

/// 取 `$接收者.方法...$` 的接收者变量名；不是带点号的调用行时返回 None。
fn call_receiver(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('$')?;
    let token = inner.split_whitespace().next().unwrap_or("");
    let token = token.strip_suffix('$').unwrap_or(token);
    let (name, _) = token.split_once('.')?;
    if name.is_empty() || name.contains('%') {
        return None;
    }
    Some(name)
}

/// 收集一行里引用的变量名：调用接收者、赋值右值接收者与 `%变量%` 插值。
fn referenced_vars(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(v) = call_receiver(line) {
        out.push(v.to_string());
    }
    if let Some(a) = crate::lang::syntax::lex_assign(line) {
        if let Some(v) = call_receiver(a.value.trim()) {
            out.push(v.to_string());
        }
    }
    let mut rest = line;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            break;
        };
        let name = &after[..end];
        if !name.is_empty() {
            out.push(name.to_string());
        }
        rest = &after[end + 1..];
    }
    out
}

/// 文本块开启行返回结束定界符（`'''` / `"""`）；其余行返回 None。
fn text_block_delim(line: &str) -> Option<&'static str> {
    match crate::lang::syntax::block_open(line) {
        Some(crate::lang::syntax::BlockKind::ValText) => Some("\"\"\""),
        Some(crate::lang::syntax::BlockKind::ValTextr) => Some("'''"),
        _ => None,
    }
}

/// 计算每行在「创建对象赋值」下应处的对象层级（0 表示不在对象块内）。
fn object_scope_depths(lines: &[String]) -> Vec<usize> {
    let mut depths = vec![0usize; lines.len()];
    // (变量名, 使用该对象的调用应处的层级)
    let mut scopes: Vec<(String, usize)> = Vec::new();
    let mut in_comment = false;
    let mut text_delim: Option<&'static str> = None;
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if let Some(delim) = text_delim {
            depths[i] = scopes.last().map_or(0, |s| s.1);
            if t == delim {
                text_delim = None;
            }
            continue;
        }
        if in_comment {
            depths[i] = scopes.last().map_or(0, |s| s.1);
            if t.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if t.is_empty() {
            continue;
        }
        if t.starts_with("/*") {
            depths[i] = scopes.last().map_or(0, |s| s.1);
            if !t.contains("*/") {
                in_comment = true;
            }
            continue;
        }
        if t.starts_with("//") {
            depths[i] = scopes.last().map_or(0, |s| s.1);
            continue;
        }
        let refs = referenced_vars(t);
        let mut depth = 0usize;
        if let Some((idx, body)) = scopes
            .iter()
            .enumerate()
            .rev()
            .find(|(_, (name, _))| refs.iter().any(|r| r == name))
            .map(|(idx, (_, body))| (idx, *body))
        {
            scopes.truncate(idx + 1);
            depth = body;
        } else {
            scopes.clear();
        }
        depths[i] = depth;
        if crate::lang::syntax::is_object_create_assign(t) {
            if let Some(a) = crate::lang::syntax::lex_assign(t) {
                scopes.push((a.key, depth + 1));
            }
        }
        if let Some(delim) = text_block_delim(t) {
            text_delim = Some(delim);
        }
    }
    depths
}

/// 依据源码缩进把每层缩进统一为 4 空格。
fn format_indent(lines: &[String]) -> Vec<String> {
    let extras = object_scope_depths(lines);
    format_indent_with(lines, &extras)
}

/// 依据源码缩进统一块缩进，并叠加每行的对象层级 extra。
fn format_indent_with(lines: &[String], extras: &[usize]) -> Vec<String> {
    format_indent_frames(lines, extras, None)
}

/// `format_indent_frames` 的起始状态：首行已单独输出时补上它打开的块。
enum Seed {
    Struct(char),
    Text(&'static str),
}

/// [format_indent_with] 的实现，可为结构块或文本块指定「已打开的块」。
///
/// 结构块（`@…{` / `@…[` / `键:{`）的缩进不按源码来：展开器只按块头 / 闭合行
/// 配平层级，不看缩进，所以块体固定比块头深一层，闭合行回到块头层级。
/// 文本块（`'''` / `"""`）正文是字面内容，原样保留。
/// `seed` 用于调用方已经把首行（块头）单独输出的场景。
fn format_indent_frames(lines: &[String], extras: &[usize], seed: Option<Seed>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut indent_levels: Vec<usize> = Vec::new();
    // 打开中的结构块：(闭合符, 块体所在层级)；块头在层级 n 时块体是 n+1。
    let mut frames: Vec<(char, usize)> = Vec::new();
    let mut text_delim: Option<&'static str> = None;
    match seed {
        Some(Seed::Struct(c)) => frames.push((c, 1)),
        Some(Seed::Text(d)) => text_delim = Some(d),
        None => {}
    }
    for (idx, raw) in lines.iter().enumerate() {
        let extra = extras.get(idx).copied().unwrap_or(0);
        let line = trim_leading_blank(raw);
        if line.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        // 文本块正文：字面内容不改缩进，闭合定界符也原样保留。
        if let Some(delim) = text_delim {
            out.push(raw.clone());
            if line.trim() == delim {
                text_delim = None;
            }
            continue;
        }
        // 块内：层级只由块结构决定，源码缩进与对象 extra 都不参与。
        if let Some(&(closer, body)) = frames.last() {
            if line.len() == 1 && line.starts_with(closer) {
                frames.pop();
                out.push(pad(body.saturating_sub(1), line));
                continue;
            }
            out.push(pad(body, line));
            if let Some(k) = crate::lang::syntax::struct_block_open(line) {
                frames.push((k.closer(), body + 1));
            } else if let Some(d) = text_block_delim(line) {
                text_delim = Some(d);
            }
            continue;
        }
        let indent_in = leading_ws_width(raw).saturating_sub(extra * INDENT.len());
        let cur = if indent_in == 0 {
            indent_levels.clear();
            extra
        } else {
            while matches!(indent_levels.last(), Some(&last) if last >= indent_in) {
                indent_levels.pop();
            }
            indent_levels.push(indent_in);
            indent_levels.len() + extra
        };
        out.push(pad(cur, line));
        if let Some(k) = crate::lang::syntax::struct_block_open(line) {
            frames.push((k.closer(), cur + 1));
        } else if let Some(d) = text_block_delim(line) {
            text_delim = Some(d);
        }
    }
    out
}

/// 从 start 起取一段连续内容，遇空行或缩进开关标记即停。
fn format_region(lines: &[String], start: usize) -> (Vec<String>, usize) {
    let mut region: Vec<String> = Vec::with_capacity(8);
    let mut i = start;
    let mut in_comment = false;
    let mut tracker = crate::lang::syntax::BlockTracker::new();
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if !in_comment && (trimmed == "//@关闭缩进" || trimmed == "//@启用缩进") {
            break;
        }
        if !in_comment
            && trimmed.is_empty()
            && !tracker.is_open_at_blank(crate::lang::syntax::next_code_line(lines, i + 1))
        {
            break;
        }
        region.push(lines[i].clone());
        if in_comment {
            if trimmed.contains("*/") {
                in_comment = false;
            }
        } else if is_block_comment_open(trimmed) {
            in_comment = true;
        } else if !trimmed.is_empty() {
            tracker.feed_with_next(&lines[i], crate::lang::syntax::next_nonblank_line(lines, i + 1));
        }
        i += 1;
    }
    (region, i)
}

/// 判断一行是否为头部内容：预编译指令（//@）、$引入 导入行、赋值行或函数调用行。
pub fn is_head_line(line: &str) -> bool {
    crate::lang::syntax::is_head_line(line)
}

/// 判断「全文无空行」的文件是否应按头部初始化脚本解析。
pub fn first_head_like_line(lines: &[String]) -> bool {
    crate::lang::syntax::first_head_like_line(lines)
}

/// 执行主体排版。
fn format_body(lines: &[String]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());

    let mut in_head = false;
    let mut has_blank = false;
    // 只有「不在未闭合块内」的空行才是头部与正文的分界：结构块里的空行属于块内。
    let mut tracker = crate::lang::syntax::BlockTracker::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            if tracker.is_open_at_blank(crate::lang::syntax::next_code_line(lines, i + 1)) {
                continue;
            }
            has_blank = true;
            in_head = i > 0;
            break;
        }
        tracker.feed_with_next(line, crate::lang::syntax::next_nonblank_line(lines, i + 1));
    }
    if !has_blank && first_head_like_line(lines) {
        in_head = true;
    }

    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim();

        if trimmed.is_empty() {
            out.push(String::new());
            in_head = false;
            i += 1;
            continue;
        }

        if trimmed == "//@关闭缩进" {
            out.push("//@关闭缩进".to_string());
            i += 1;
            while i < lines.len() && lines[i].trim() != "//@启用缩进" {
                out.push(lines[i].clone());
                i += 1;
            }
            if i < lines.len() {
                out.push("//@启用缩进".to_string());
                i += 1;
            }
            continue;
        }

        if trimmed == "//@启用缩进" {
            out.push("//@启用缩进".to_string());
            i += 1;
            continue;
        }

        let (region, next) = format_region(lines, i);
        if region.is_empty() {
            out.push(trim_leading_blank(&lines[i]).to_string());
            i += 1;
            continue;
        }
        i = next;

        if in_head {
            out.extend(format_indent(&region));
            continue;
        }

        let extras = object_scope_depths(&region);
        // 段首行（词条头 / 块头）单独原样输出、固定 0 缩进；它若正好是结构块头或文本块头，
        // 要把「块已打开」告诉后面的行，否则块体拿不到应有的层级 / 缩进。
        let seed = if let Some(d) = text_block_delim(&region[0]) {
            Some(Seed::Text(d))
        } else {
            crate::lang::syntax::struct_block_open(&region[0]).map(|k| Seed::Struct(k.closer()))
        };
        out.push(trim_leading_blank(&region[0]).to_string());
        if region.len() > 1 {
            out.extend(format_indent_frames(&region[1..], &extras[1..], seed));
        }
    }

    out.join("\n")
}

/// 返回文本主要使用的换行符风格（\r\n / \r / \n），默认 \n。
fn detect_eol(text: &str) -> &'static str {
    let b = text.as_bytes();
    let (mut crlf, mut lf, mut cr) = (0i32, 0i32, 0i32);
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'\n' => {
                if i > 0 && b[i - 1] == b'\r' {
                    crlf += 1;
                } else {
                    lf += 1;
                }
            }
            b'\r' if i + 1 >= b.len() || b[i + 1] != b'\n' => {
                cr += 1;
            }
            _ => {}
        }
        i += 1;
    }
    if crlf > 0 && crlf >= lf && crlf >= cr {
        return "\r\n";
    }
    if cr > lf && cr > crlf {
        return "\r";
    }
    "\n"
}

/// 按「格式化词库（自动缩进块结构）」算法重新排版词库源码。
pub fn format_dic(text: &str) -> String {
    let eol = detect_eol(text);
    let had_trailing_newline = text.ends_with('\n') || text.ends_with('\r');

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = normalized.split('\n').map(str::to_string).collect();
    if had_trailing_newline && !lines.is_empty() && lines[lines.len() - 1].is_empty() {
        lines.pop();
    }

    let mut formatted = format_body(&lines);
    if eol != "\n" {
        formatted = formatted.replace('\n', eol);
    }
    if had_trailing_newline {
        return formatted + eol;
    }
    formatted
}

static WEB_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)</?[a-zA-Z][^>]*>").unwrap());
static WEB_TAG_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^<\s*(/?)\s*([a-zA-Z][a-zA-Z0-9:_.-]*)").unwrap());
static WEB_INLINE_COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
static WEB_RAW_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<(script|style|pre|textarea)\b").unwrap());
static WEB_TYPE_ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)(?:^|\s)type\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).unwrap()
});
static WEB_NEBULA_OPEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<\?n").unwrap());

const WEB_NEBULA_CLOSE: &str = "?>";

const WEB_VOID_TAGS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

fn indent_str(depth: i32) -> String {
    INDENT.repeat(depth.max(0) as usize)
}

/// 对网页词库（.wn）的 HTML 结构做缩进排版。
pub fn format_web_dic(text: &str) -> String {
    let eol = detect_eol(text);
    let had_trailing_newline = text.ends_with('\n') || text.ends_with('\r');

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = normalized.split('\n').map(str::to_string).collect();
    if had_trailing_newline && !lines.is_empty() && lines[lines.len() - 1].is_empty() {
        lines.pop();
    }

    let mut formatted = format_web_body(&lines);
    if eol != "\n" {
        formatted = formatted.replace('\n', eol);
    }
    if had_trailing_newline {
        return formatted + eol;
    }
    formatted
}

/// 逐行缩进 HTML 结构，原样保留区与内联执行块的正文单独排版。
fn format_web_body(lines: &[String]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut depth: i32 = 0;
    let mut raw_tag = String::new();
    let mut raw_open = String::new();
    let mut raw_body: Vec<String> = Vec::new();
    let mut in_nebula = false;
    let mut nebula_body: Vec<String> = Vec::new();
    let mut nebula_indent: i32 = 0;
    let mut nebula_text_delim: Option<&'static str> = None;
    let mut in_comment = false;

    let mut i = 0usize;
    while i < lines.len() {
        let line = &lines[i];
        let trimmed = line.trim();

        if in_comment {
            out.push(line.clone());
            if line.contains("-->") {
                in_comment = false;
            }
            i += 1;
            continue;
        }

        if in_nebula {
            if let Some(delim) = nebula_text_delim {
                nebula_body.push(line.clone());
                if trimmed == delim {
                    nebula_text_delim = None;
                }
                i += 1;
                continue;
            }
            if let Some(delim) = text_block_delim(trimmed) {
                nebula_text_delim = Some(delim);
                nebula_body.push(line.clone());
                i += 1;
                continue;
            }
            if let Some(idx) = trimmed.find(WEB_NEBULA_CLOSE) {
                let body = &trimmed[..idx];
                if !body.trim().is_empty() {
                    nebula_body.push(body.to_string());
                }
                out.extend(web_prefix_indent(
                    &web_indent_nebula_body(&nebula_body),
                    nebula_indent + 1,
                ));
                let tail = &trimmed[idx + WEB_NEBULA_CLOSE.len()..];
                out.push(indent_str(nebula_indent) + WEB_NEBULA_CLOSE + tail);
                let (opens, closes) = web_count_tags(tail);
                depth = (depth + opens - closes).max(0);
                in_nebula = false;
                nebula_body.clear();
                nebula_indent = 0;
                nebula_text_delim = None;
                i += 1;
                continue;
            }
            nebula_body.push(line.clone());
            i += 1;
            continue;
        }

        if !raw_tag.is_empty() {
            let lower = trimmed.to_lowercase();
            let close_marker = format!("</{}", raw_tag);
            if lower.starts_with(&close_marker) {
                out.extend(web_format_raw_body(&raw_tag, &raw_open, &raw_body, depth));
                if raw_tag == "pre" || raw_tag == "textarea" {
                    out.push(line.clone());
                } else {
                    out.push(indent_str(depth - 1) + trimmed);
                }
                depth = (depth - 1).max(0);
                raw_tag.clear();
                raw_open.clear();
                raw_body.clear();
                i += 1;
                continue;
            }
            if lower.contains(&close_marker) {
                out.extend(web_format_raw_body(&raw_tag, &raw_open, &raw_body, depth));
                out.push(line.clone());
                depth = (depth - 1).max(0);
                raw_tag.clear();
                raw_open.clear();
                raw_body.clear();
                i += 1;
                continue;
            }
            raw_body.push(line.clone());
            i += 1;
            continue;
        }

        if trimmed.is_empty() {
            out.push(String::new());
            i += 1;
            continue;
        }

        let (opens, closes) = web_count_tags(trimmed);
        let mut indent = depth;
        if trimmed.starts_with("</") {
            indent = (depth - 1).max(0);
        }
        out.push(indent_str(indent) + trimmed);
        depth = (depth + opens - closes).max(0);

        if let Some(name) = web_raw_open_tag(trimmed) {
            raw_tag = name;
            raw_open = trimmed.to_string();
            raw_body.clear();
        } else if let Some(m) = WEB_NEBULA_OPEN_RE.find(trimmed) {
            let m_end = m.end();
            if !trimmed[m_end..].contains(WEB_NEBULA_CLOSE) {
                let rest = trimmed[m_end..].trim();
                let rest_delim = text_block_delim(rest);
                if !web_has_nebula_close(&lines[i + 1..], rest_delim) {
                    out.extend(lines[i + 1..].iter().cloned());
                    break;
                }
                in_nebula = true;
                nebula_body.clear();
                nebula_indent = indent;
                nebula_text_delim = rest_delim;
                if !rest.is_empty() {
                    nebula_body.push(rest.to_string());
                    let last = out.len() - 1;
                    out[last] = indent_str(indent) + &trimmed[..m_end];
                }
            }
        }
        if let Some(idx) = trimmed.find("<!--") {
            if !trimmed[idx..].contains("-->") {
                in_comment = true;
            }
        }
        i += 1;
    }

    out.join("\n")
}

/// 判断后续行里是否还有 ?> 结束标记（跳过文本框正文里的标记）。
fn web_has_nebula_close(lines: &[String], initial_delim: Option<&'static str>) -> bool {
    let mut text_delim = initial_delim;
    for line in lines {
        let t = line.trim();
        if let Some(delim) = text_delim {
            if t == delim {
                text_delim = None;
            }
            continue;
        }
        if let Some(delim) = text_block_delim(t) {
            text_delim = Some(delim);
            continue;
        }
        if t.contains(WEB_NEBULA_CLOSE) {
            return true;
        }
    }
    false
}

/// 排版原样保留区的正文，inner 为正文应处的层级。
fn web_format_raw_body(tag: &str, open: &str, body: &[String], inner: i32) -> Vec<String> {
    if body.is_empty() {
        return Vec::new();
    }
    if tag == "pre" || tag == "textarea" {
        return body.to_vec();
    }
    if tag == "script" && web_script_type_nebula(open) {
        return web_prefix_indent(&web_indent_nebula_body(body), inner);
    }
    web_shift_indent(body, inner)
}

/// 判断 script 开始标签是否为 type="nebula"。
fn web_script_type_nebula(open_tag: &str) -> bool {
    let caps = match WEB_TYPE_ATTR_RE.captures(open_tag) {
        Some(c) => c,
        None => return false,
    };
    for i in 1..=3 {
        if let Some(g) = caps.get(i) {
            let v = g.as_str();
            if !v.is_empty() {
                return v == "nebula";
            }
        }
    }
    false
}

/// 给所有非空行统一加上 inner 层缩进。
fn web_prefix_indent(lines: &[String], inner: i32) -> Vec<String> {
    if inner <= 0 {
        return lines.to_vec();
    }
    let prefix = INDENT.repeat(inner as usize);
    lines
        .iter()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                prefix.clone() + line
            }
        })
        .collect()
}

/// 用 .n 的块结构规则排版脚本块正文（整段按头部初始化区处理）。
fn web_indent_nebula_body(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim();

        if trimmed.is_empty() {
            out.push(String::new());
            i += 1;
            continue;
        }

        if trimmed == "//@关闭缩进" {
            out.push("//@关闭缩进".to_string());
            i += 1;
            while i < lines.len() && lines[i].trim() != "//@启用缩进" {
                out.push(lines[i].clone());
                i += 1;
            }
            if i < lines.len() {
                out.push("//@启用缩进".to_string());
                i += 1;
            }
            continue;
        }

        if trimmed == "//@启用缩进" {
            out.push("//@启用缩进".to_string());
            i += 1;
            continue;
        }

        let (region, next) = format_region(lines, i);
        if region.is_empty() {
            out.push(trim_leading_blank(&lines[i]).to_string());
            i += 1;
            continue;
        }
        i = next;
        out.extend(format_indent(&region));
    }
    out
}

/// 把正文整体缩进到 inner 层：剥掉正文共有的最小缩进后统一补上目标层级， 行与行之间的相对缩进保持不变。JS 多行模板串（反引号跨行）内的行原样保留。
fn web_shift_indent(body: &[String], inner: i32) -> Vec<String> {
    let mut base: i32 = -1;
    let mut shift = vec![false; body.len()];
    let mut in_template = false;
    for (i, line) in body.iter().enumerate() {
        if !in_template && !line.trim().is_empty() {
            shift[i] = true;
            let n = (line.len() - trim_leading_blank(line).len()) as i32;
            if base < 0 || n < base {
                base = n;
            }
        }
        if web_backtick_count(line) % 2 == 1 {
            in_template = !in_template;
        }
    }
    if base <= 0 && inner <= 0 {
        return body.to_vec();
    }
    if base < 0 {
        base = 0;
    }
    let prefix = INDENT.repeat(inner.max(0) as usize);
    let mut out: Vec<String> = Vec::with_capacity(body.len());
    for (i, line) in body.iter().enumerate() {
        if !shift[i] {
            out.push(line.clone());
            continue;
        }
        out.push(prefix.clone() + &line[base as usize..]);
    }
    out
}

/// 统计一行里未被反斜杠转义的反引号数量，用于识别 JS 多行模板串。
fn web_backtick_count(line: &str) -> i32 {
    let b = line.as_bytes();
    let mut n = 0i32;
    for i in 0..b.len() {
        if b[i] != b'`' {
            continue;
        }
        let mut bs = 0usize;
        let mut j = i;
        while j > 0 && b[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs.is_multiple_of(2) {
            n += 1;
        }
    }
    n
}

/// 统计一行里的开始标签与结束标签数量，用于计算缩进层级。
fn web_count_tags(line: &str) -> (i32, i32) {
    let cleaned = WEB_INLINE_COMMENT_RE.replace_all(line, "");
    let mut opens = 0i32;
    let mut closes = 0i32;
    for m in WEB_TAG_RE.find_iter(&cleaned) {
        let raw = m.as_str();
        let caps = match WEB_TAG_NAME_RE.captures(raw) {
            Some(c) => c,
            None => continue,
        };
        if caps.get(1).map(|g| g.as_str()) == Some("/") {
            closes += 1;
            continue;
        }
        let name = caps.get(2).unwrap().as_str().to_lowercase();
        if WEB_VOID_TAGS.contains(&name.as_str()) || raw.trim().ends_with("/>") {
            continue;
        }
        opens += 1;
    }
    (opens, closes)
}

/// 判断一行是否开启了原样保留区，返回标签名。
fn web_raw_open_tag(line: &str) -> Option<String> {
    let caps = WEB_RAW_OPEN_RE.captures(line)?;
    let whole = caps.get(0).unwrap();
    let name = caps.get(1).unwrap().as_str().to_lowercase();
    let tail = &line[whole.end()..];
    if tail.to_lowercase().contains(&format!("</{}", name)) {
        return None;
    }
    if line[..whole.end()].trim_end().ends_with("/>") {
        return None;
    }
    Some(name)
}
