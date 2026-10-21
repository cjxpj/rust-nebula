//! 词库源码格式化。
//!
//! 只调整行首缩进，不改变词条/变量/函数的语义；`//@关闭缩进`…`//@启用缩进`
//! 之间的内容原样保留；多行块（`#{ ... }#`、`<?n ... ?>`）内部空行按代码行保留。

use std::sync::LazyLock;

use regex::Regex;

use crate::ast::{block_open, BlockKind};

/// 缩进单元，统一为 4 个空格。
const INDENT: &str = "    ";

/// 去掉行首空格与制表符。
fn trim_leading_blank(line: &str) -> &str {
    line.trim_start_matches(|c| c == ' ' || c == '\t')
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

// ---------------------------------------------------------------------------
// 框识别与缩进栈
// ---------------------------------------------------------------------------

/// 缩进栈中的一帧。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    If,
    Match,
    For,
    ForEach,
    Json,
    NewJson,
    VarNewJson,
    ValChain,
    ValText,
    ValTextr,
    Func,
    Try,
    /// Nebula2（默认语法）下的 `如果:` 缩进帧。
    IndentIf,
}

#[derive(Clone, Copy)]
struct FormatFrame {
    kind: FrameKind,
    /// 叶子框：内部只识别各自的关闭标记，不再嵌套其他框。
    leaf: bool,
    /// 仅新建 JSON 框使用：括号平衡深度。
    depth: i32,
    /// 仅 `IndentIf` 使用：`如果:` 行的行首缩进宽度。
    input_indent: usize,
}

fn frame_kind(k: BlockKind) -> FrameKind {
    match k {
        BlockKind::Func => FrameKind::Func,
        BlockKind::If => FrameKind::If,
        BlockKind::Match => FrameKind::Match,
        BlockKind::For => FrameKind::For,
        BlockKind::ForEach => FrameKind::ForEach,
        BlockKind::Json => FrameKind::Json,
        BlockKind::NewJson => FrameKind::NewJson,
        BlockKind::VarNewJson => FrameKind::VarNewJson,
        BlockKind::ValChain => FrameKind::ValChain,
        BlockKind::ValText => FrameKind::ValText,
        BlockKind::ValTextr => FrameKind::ValTextr,
        BlockKind::Try => FrameKind::Try,
    }
}

fn is_leaf(kind: FrameKind) -> bool {
    matches!(
        kind,
        FrameKind::Json
            | FrameKind::NewJson
            | FrameKind::VarNewJson
            | FrameKind::ValChain
            | FrameKind::ValText
            | FrameKind::ValTextr
    )
}

/// 识别「框开启」行。
///
/// 框识别复用引擎解析同源的 `crate::ast::block_open`，保证排版与解析口径一致。
fn open_frame(line: &str) -> Option<FormatFrame> {
    let kind = block_open(line)?;
    let fk = frame_kind(kind);
    Some(FormatFrame {
        kind: fk,
        leaf: is_leaf(fk),
        depth: 0,
        input_indent: 0,
    })
}

/// 行首缩进宽度（空格计 1，制表符计 4）。
fn leading_ws_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Nebula2（默认语法）下的分支行。
fn is_indent_if_branch(line: &str) -> bool {
    line.starts_with("否则如果:") || line.starts_with("elif:") || line == "否则" || line == "else"
}

/// 判断 line 是否为栈顶框的分支行（判断框的 >否则如果: / >否则，
/// 匹配框的 如果:值 / 否则，前导 > 可有可无）。
fn is_branch(f: &FormatFrame, line: &str) -> bool {
    match f.kind {
        FrameKind::If => line.starts_with(">否则如果:") || line == ">否则",
        FrameKind::Match => {
            let t = line.strip_prefix('>').unwrap_or(line);
            t.starts_with("如果:") || t == "否则"
        }
        _ => false,
    }
}

/// 返回框关闭标记对应的框类型。
/// 文本框与 JSON 框为叶子框，其关闭标记不在其中。
fn close_kind(line: &str) -> Option<FrameKind> {
    match line {
        "<函数" => Some(FrameKind::Func),
        "<如果" => Some(FrameKind::If),
        "<匹配" => Some(FrameKind::Match),
        "<循环" => Some(FrameKind::For),
        "<遍历" => Some(FrameKind::ForEach),
        "<测试" => Some(FrameKind::Try),
        _ => None,
    }
}

/// 判断叶子框内的当前行是否为该框的关闭行；新建 JSON 框会同步维护括号平衡深度。
fn format_leaf_closed(f: &mut FormatFrame, line: &str) -> bool {
    match f.kind {
        FrameKind::Json => line == "<JSON",
        FrameKind::NewJson | FrameKind::VarNewJson => {
            if line.ends_with('{') || line.ends_with('[') {
                f.depth += 1;
            }
            if line == "}" || line == "]" || line == "}," || line == "]," {
                f.depth -= 1;
                if f.depth == 0 && (line == "}" || line == "]") {
                    return true;
                }
            }
            false
        }
        FrameKind::ValChain => line == "<<<",
        FrameKind::ValText => line == "\"\"\"",
        FrameKind::ValTextr => line == "'''",
        _ => false,
    }
}

/// 判断是否为「未在本行闭合的跨行注释起始行」。
fn is_block_comment_open(t: &str) -> bool {
    let t = trim_leading_blank(t);
    t.starts_with("/*") && !t[2..].contains("*/")
}

/// 依据框层级为区域内的行加缩进。
fn format_indent(lines: &[String], indent_if: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut stack: Vec<FormatFrame> = Vec::with_capacity(8);

    // 跨行注释（/* ... */）内部行整体平移：按注释开启行的原始缩进作为基准，
    // 保留内部相对缩进与空行，避免逐行归零导致注释排版被抹平。
    let mut in_comment = false;
    let mut comment_base = String::new();

    // Nebula2（默认）：块边界完全由源码缩进决定，格式化只把缩进统一为 4 空格 / 层，
    // 保留 `try:` / `循环:` / `JSON:` / 函数块等任意块头的相对层级。
    let mut indent_levels: Vec<usize> = Vec::new();

    for raw in lines {
        let line = trim_leading_blank(raw);
        let indent_in = leading_ws_width(raw);
        let depth = stack.len();

        if in_comment {
            let rel = raw
                .strip_prefix(comment_base.as_str())
                .unwrap_or(raw.as_str());
            out.push(pad(depth, rel));
            if raw.trim().contains("*/") {
                in_comment = false;
            }
            continue;
        }

        if indent_if {
            if line.trim().is_empty() {
                out.push(line.to_string());
                continue;
            }
            if indent_in == 0 {
                indent_levels.clear();
                out.push(line.to_string());
                continue;
            }
            while matches!(indent_levels.last(), Some(&last) if last >= indent_in) {
                indent_levels.pop();
            }
            indent_levels.push(indent_in);
            out.push(pad(indent_levels.len(), line));
            continue;
        }

        if depth > 0 && stack[depth - 1].leaf {
            let closed = format_leaf_closed(&mut stack[depth - 1], line);
            if closed {
                stack.truncate(depth - 1);
                out.push(pad(depth - 1, line));
            } else {
                out.push(pad(depth, line));
            }
            continue;
        }

        // Nebula2（默认）：普通行缩进不大于 `如果:` 行时，该判断块结束。
        if indent_if {
            while let Some(top) = stack.last() {
                if top.kind != FrameKind::IndentIf {
                    break;
                }
                if is_indent_if_branch(line) {
                    if indent_in == top.input_indent {
                        break;
                    }
                    if indent_in > top.input_indent {
                        break;
                    }
                } else if indent_in > top.input_indent {
                    break;
                }
                stack.pop();
            }
            let depth = stack.len();

            // 分支行与所属 `如果:` 行同层。
            if depth > 0
                && stack[depth - 1].kind == FrameKind::IndentIf
                && indent_in == stack[depth - 1].input_indent
                && is_indent_if_branch(line)
            {
                out.push(pad(depth - 1, line));
                continue;
            }

            // 显式 `如果尾` 关闭最近一层缩进块。
            if line == "如果尾" || line == "end" {
                if let Some(pos) = stack.iter().rposition(|f| f.kind == FrameKind::IndentIf) {
                    stack.truncate(pos);
                    out.push(pad(pos, line));
                    continue;
                }
            }
        }
        let depth = stack.len();

        // 缩进模式模式下 `如果>` / `<如果` 失效，不按框排版。
        if !indent_if {
            if let Some(kind) = close_kind(line) {
                if depth > 0 && stack[depth - 1].kind == kind {
                    stack.truncate(depth - 1);
                    out.push(pad(depth - 1, line));
                    continue;
                }
            }

            // 分支行与所属框的开启行同层：按开启行的层级输出，且不改变栈。
            if depth > 0 && is_branch(&stack[depth - 1], line) {
                out.push(pad(depth - 1, line));
                continue;
            }
        }

        // Nebula2（默认）：`如果:` 开启一个缩进帧，正文多缩进一层。
        if indent_if && (line.starts_with("如果:") || line.starts_with("if:")) {
            out.push(pad(depth, line));
            stack.push(FormatFrame {
                kind: FrameKind::IndentIf,
                leaf: false,
                depth: 0,
                input_indent: indent_in,
            });
            continue;
        }

        if !indent_if {
            if let Some(mut f) = open_frame(line) {
                out.push(pad(depth, line));
                f.depth = 1;
                stack.push(f);
                continue;
            }
        }

        // 跨行注释开启行：按当前层级输出，并记录其原始缩进作为内部行平移基准。
        if is_block_comment_open(line) {
            out.push(pad(depth, line));
            comment_base = raw[..raw.len() - line.len()].to_string();
            in_comment = true;
            continue;
        }

        out.push(pad(depth, line));
    }
    out
}

// ---------------------------------------------------------------------------
// 区域切分与多行块
// ---------------------------------------------------------------------------

/// 从 start 起取一段连续内容，遇空行或缩进开关标记即停。
/// 跨行注释内部允许空行：注释尚未收尾时空行不切断区域。
fn format_region(lines: &[String], start: usize) -> (Vec<String>, usize) {
    let mut region: Vec<String> = Vec::with_capacity(8);
    let mut i = start;
    let mut in_comment = false;
    // 块内空行属于块内容：只有块外的空行才切分区域。
    let mut tracker = crate::syntax::BlockTracker::new();
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if !in_comment && (trimmed == "//@关闭缩进" || trimmed == "//@启用缩进") {
            break;
        }
        if !in_comment
            && trimmed.is_empty()
            && !tracker.is_open_at_blank(crate::syntax::next_code_line(lines, i + 1))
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
            tracker.feed(&lines[i]);
        }
        i += 1;
    }
    (region, i)
}

/// 判断区域是否含多行块标记，命中则整段原样保留。
fn format_multiline(region: &[String]) -> bool {
    region.iter().any(|line| {
        let t = line.trim();
        t.ends_with(" #{") || t == "}#" || t == "<?n" || t == "?>"
    })
}

/// 返回多行块开启行对应的收尾标记，非开启行返回空串。
fn multiline_closer(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.ends_with(" #{") {
        return "}#".to_string();
    }
    if trimmed == "<?n" {
        return "?>".to_string();
    }
    String::new()
}

/// 返回区域内「开了但还没收」的多行块收尾标记；没有则返回空串。
fn multiline_pending(region: &[String]) -> String {
    let mut pending = String::new();
    for line in region {
        if pending.is_empty() {
            pending = multiline_closer(line);
            continue;
        }
        if line.trim() == pending {
            pending.clear();
        }
    }
    pending
}

/// 补齐跨空行的多行块：在已收集区域内开启标记未配对收尾、且后方确实存在配对收尾行时，
/// 把空行与中间内容一并吞入直到收尾行，让整块原样保留。
fn extend_multiline_block(
    lines: &[String],
    region: Vec<String>,
    start: usize,
) -> (Vec<String>, usize) {
    let pending = multiline_pending(&region);
    if pending.is_empty() {
        return (region, start);
    }
    let mut close_idx: Option<usize> = None;
    for (j, line) in lines.iter().enumerate().skip(start) {
        if line.trim() == pending {
            close_idx = Some(j);
            break;
        }
    }
    match close_idx {
        None => (region, start),
        Some(ci) => {
            let mut region = region;
            region.extend_from_slice(&lines[start..=ci]);
            (region, ci + 1)
        }
    }
}

// ---------------------------------------------------------------------------
// 头部判定
// ---------------------------------------------------------------------------

/// 判断一行是否为头部内容：预编译指令（//@）、$引入 导入行、赋值行或函数调用行。
/// 实现统一在 [`crate::syntax::is_head_line`]。
pub fn is_head_line(line: &str) -> bool {
    crate::syntax::is_head_line(line)
}

/// 判断「全文无空行」的文件是否应按头部初始化脚本解析。
/// 实现统一在 [`crate::syntax::first_head_like_line`]。
pub fn first_head_like_line(lines: &[String]) -> bool {
    crate::syntax::first_head_like_line(lines)
}

// ---------------------------------------------------------------------------
// 主体排版
// ---------------------------------------------------------------------------

/// 执行主体排版。
fn format_body(lines: &[String]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    // Nebula2 缩进语法是默认；头部写 `//@Nebula` 时按旧语法排版。
    let indent_if = !lines
        .iter()
        .any(|l| crate::syntax::is_legacy_syntax_directive(l));

    // 存在头部：首个空行位于文件中间（下标大于 0）
    let mut in_head = false;
    let mut has_blank = false;
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            has_blank = true;
            in_head = i > 0;
            break;
        }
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

        // //@关闭缩进 到 //@启用缩进 之间行首空白有语义，原样透传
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

        // 单独的 //@启用缩进（没有配对的 //@关闭缩进）也原样透传并前进，避免死循环。
        if trimmed == "//@启用缩进" {
            out.push("//@启用缩进".to_string());
            i += 1;
            continue;
        }

        let (region, next) = format_region(lines, i);
        if region.is_empty() {
            // 防御：区域为空说明首行是停止标记（正常情况下已在上方分支处理），
            // 原样输出并前进，避免下标不前进造成死循环。
            out.push(trim_leading_blank(&lines[i]).to_string());
            i += 1;
            continue;
        }
        i = next;

        if format_multiline(&region) {
            // 多行块可能跨空行，补齐后再整段原样保留（见 extend_multiline_block）
            let prev = i;
            let (region, next) = extend_multiline_block(lines, region, i);
            i = next;
            // 块内空行在原文里会结束「头部」判定；这里按同样口径重置。
            for j in prev..i {
                if lines[j].trim().is_empty() {
                    in_head = false;
                    break;
                }
            }
            out.extend(region);
            continue;
        }

        if in_head {
            out.extend(format_indent(&region, indent_if));
            continue;
        }

        // 正文首行为词条（触发词/函数名），保持顶格；其余行按其所属框层级排版。
        out.push(trim_leading_blank(&region[0]).to_string());
        out.extend(format_indent(&region[1..], indent_if));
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
            b'\r' => {
                if i + 1 >= b.len() || b[i + 1] != b'\n' {
                    cr += 1;
                }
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
/// 换行符保持原文风格，并保留原文末尾是否有换行。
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

/// 读取词库文件并返回格式化结果，以及格式化后内容是否与原文不同。
pub fn format_dic_file(path: &str) -> std::io::Result<(String, bool)> {
    let data = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&data);
    let formatted = format_dic(&text);
    let changed = formatted.as_bytes() != data.as_slice();
    Ok((formatted, changed))
}

// ---------------------------------------------------------------------------
// 网页词库（.wn）格式化
// ---------------------------------------------------------------------------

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

/// HTML 空元素，不参与缩进层级。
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

/// 读取网页词库文件并返回格式化结果，以及是否与原文不同。
pub fn format_web_dic_file(path: &str) -> std::io::Result<(String, bool)> {
    let data = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&data);
    let formatted = format_web_dic(&text);
    let changed = formatted.as_bytes() != data.as_slice();
    Ok((formatted, changed))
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

        // <?n ... ?> 内联执行块的正文是 Nebula 语句，按 .n 的块结构排版后再整体缩进到块层级。
        if in_nebula {
            if let Some(idx) = trimmed.find(WEB_NEBULA_CLOSE) {
                let body = &trimmed[..idx];
                if !body.trim().is_empty() {
                    nebula_body.push(body.to_string());
                }
                out.extend(web_prefix_indent(
                    &web_indent_nebula_body(&nebula_body),
                    nebula_indent + 1,
                ));
                // 结束标记与它后面的 HTML 一起输出在开启行的层级上。
                let tail = &trimmed[idx + WEB_NEBULA_CLOSE.len()..];
                out.push(indent_str(nebula_indent) + WEB_NEBULA_CLOSE + tail);
                let (opens, closes) = web_count_tags(tail);
                depth = (depth + opens - closes).max(0);
                in_nebula = false;
                nebula_body.clear();
                nebula_indent = 0;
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
                // 关闭标签单独成行：先排版正文，再输出关闭标签。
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
                // 关闭标签与正文同行：该行原样输出，正文照常排版后再补回这一行。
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

        // 本行开启了原样保留区（且未在同一行闭合）时，后续行交给保留区排版。
        if let Some(name) = web_raw_open_tag(trimmed) {
            raw_tag = name;
            raw_open = trimmed.to_string();
            raw_body.clear();
        } else if let Some(m) = WEB_NEBULA_OPEN_RE.find(trimmed) {
            let m_end = m.end();
            if !trimmed[m_end..].contains(WEB_NEBULA_CLOSE) {
                if !web_has_nebula_close(&lines[i + 1..]) {
                    // <?n 缺少结束标记：运行时不会执行这一块，排版也原样保留剩余内容。
                    out.extend(lines[i + 1..].iter().cloned());
                    break;
                }
                // <?n 与 ?> 不同行：<?n 之后的部分与后续行都是该块的 Nebula 正文。
                in_nebula = true;
                nebula_body.clear();
                nebula_indent = indent;
                let rest = trimmed[m_end..].trim();
                if !rest.is_empty() {
                    nebula_body.push(rest.to_string());
                    let last = out.len() - 1;
                    out[last] = indent_str(indent) + &trimmed[..m_end];
                }
            }
        }
        // 本行开始了未闭合的 HTML 注释
        if let Some(idx) = trimmed.find("<!--") {
            if !trimmed[idx..].contains("-->") {
                in_comment = true;
            }
        }
        i += 1;
    }

    out.join("\n")
}

/// 判断后续行里是否还有 ?> 结束标记。
fn web_has_nebula_close(lines: &[String]) -> bool {
    lines.iter().any(|line| line.contains(WEB_NEBULA_CLOSE))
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
        out.extend(format_indent(&region, false));
    }
    out
}

/// 把正文整体缩进到 inner 层：剥掉正文共有的最小缩进后统一补上目标层级，
/// 行与行之间的相对缩进保持不变。JS 多行模板串（反引号跨行）内的行原样保留。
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
        if bs % 2 == 0 {
            n += 1;
        }
    }
    n
}

/// 统计一行里的开始标签与结束标签数量，用于计算缩进层级。
/// 空元素与自闭合标签不计入开始标签。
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
/// 同一行内已闭合或自闭合时返回 None。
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
