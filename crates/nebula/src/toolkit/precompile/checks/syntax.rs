//! 预编译检测：syntax 类规则。

use crate::runtime::core::model::BuildWarning;
use std::collections::{HashMap, HashSet};

use crate::lang::parser::shared::{
    data_block_closer, data_literal_value, for_each_code_line, text_box_open,
};
use super::data::plain_read_target;
use super::vars::{
    entry_bounds, entry_params, is_block_key, is_global_var, line_writes_var, module_scope_keys,
    var_base_name, var_refs,
};
pub(crate) fn check_unclosed_dollar(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut i = 0usize;
    let mut in_comment = false;
    // JSON / 结构块内部的 `$` 是数据（如 MongoDB 的 `$set`），不是调用，整块跳过。
    let mut data_blocks: Vec<char> = Vec::new();
    while i < lines.len() {
        let t = lines[i].trim();
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            i += 1;
            continue;
        }
        if t.starts_with("//") {
            i += 1;
            continue;
        }
        // 装饰器使用行是元数据：`@$名称 参数$` 内层不是调用，跳过 $ 配对检查。
        if t.starts_with("@$") {
            i += 1;
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        if let Some(&closer) = data_blocks.last() {
            if t.len() == 1 && t.starts_with(closer) {
                data_blocks.pop();
            } else if let Some(c) = data_block_closer(t) {
                data_blocks.push(c);
            }
            i += 1;
            continue;
        }
        if let Some(c) = data_block_closer(t) {
            data_blocks.push(c);
            i += 1;
            continue;
        }
        // 单行 JSON / 结构字面量（`体:{"$set":…}`、`体:@{"$set":…}`）整行是数据。
        if data_literal_value(t) {
            i += 1;
            continue;
        }
        if let Some(pos) = unclosed_dollar_at(t) {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::UNCLOSED_DOLLAR,
                "error",
                dic_path,
                (i + 1) as i64,
                crate::lang::diagnostic::indent_column(&lines[i])
                    + t[..pos].chars().count() as i64,
                "`$...$` 未闭合（缺少结尾 `$`）：该段会被当作普通文本原样输出、函数不会执行；请补上结尾 `$`",
            ));
        }
        i += 1;
    }
}

/// 文本里是否存在「未配对的 $」且其后紧跟疑似函数名首字符； 命中时返回该 $ 的字节下标（用于诊断列号）。
pub(crate) fn unclosed_dollar_at(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut count = 0usize;
    let mut callable = false;
    let mut last = 0usize;
    for i in 0..b.len() {
        if b[i] != b'$' {
            continue;
        }
        if i > 0 && b[i - 1] == b':' && b.get(i + 1) == Some(&b':') {
            continue;
        }
        let mut bs = 0usize;
        let mut j = i;
        while j > 0 && b[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if !bs.is_multiple_of(2) {
            continue;
        }
        count += 1;
        last = i;
        if let Some(&n) = b.get(i + 1) {
            if !n.is_ascii_whitespace() && !n.is_ascii_digit() && n != b'$' && n != b'\\' {
                callable = true;
            }
        }
    }
    if count % 2 == 1 && callable {
        Some(last)
    } else {
        None
    }
}

/// 判断条件里除 `$...$` 内部外不应出现空格：空格会参与文本判断，可能把条件拆成多段。
pub(crate) fn check_if_condition_spaces(
    lines: &[String],
    line_nums: &[i64],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |i, raw| {
        let t = raw.trim();
        let Some((head, rest)) = [
            "否则如果:",
            "如果:",
            "条件循环:",
            "匹配:",
            "遍历:",
            "循环:",
        ]
        .iter()
        .find_map(|h| t.strip_prefix(h).map(|rest| (*h, rest)))
        else {
            return;
        };
        // `如果:赋值;条件` 的初始化部分允许空格；只检查条件部分。
        if head == "如果:" {
            if let Some(h) = crate::lang::parser::shared::parse_if_header(t) {
                if h.init.is_some() {
                    let Some(rel) = first_space_outside_dollar(h.cond) else {
                        return;
                    };
                    let offset = h.cond.as_ptr() as usize - raw.as_ptr() as usize;
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::IF_CONDITION_SPACE,
                        "warning",
                        dic_path,
                        line_nums.get(i).copied().unwrap_or(0),
                        crate::lang::diagnostic::column_at(raw, offset + rel),
                        "`如果:` 的条件里不要写空格：空格会参与文本判断、变量名或表达式拆分；`$...$` 内的空格不受影响"
                            .to_string(),
                    ));
                    return;
                }
            }
        }
        let Some(rel) = first_space_outside_dollar(rest) else {
            return;
        };
        let offset = raw.len() - rest.len();
        let what = match head {
            "匹配:" => "待匹配表达式",
            "遍历:" => "键值变量与目标表达式",
            "循环:" => "循环变量与次数 / 区间",
            _ => "条件",
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::IF_CONDITION_SPACE,
            "warning",
            dic_path,
            line_nums.get(i).copied().unwrap_or(0),
            crate::lang::diagnostic::column_at(raw, offset + rel),
            format!(
                "`{head}` 的{what}里不要写空格：空格会参与文本判断、变量名或表达式拆分；`$...$` 内的空格不受影响"
            ),
        ));
    });
}

/// 条件里第一个 `$...$` 之外的空格 / 制表符字节位置。
pub(crate) fn first_space_outside_dollar(text: &str) -> Option<usize> {
    let mut in_dollar = false;
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if in_dollar => {
                chars.next();
            }
            '$' => in_dollar = !in_dollar,
            _ if !in_dollar && c.is_whitespace() => {
                // `in` 运算符必须写空格（如 `键 in 对象`），这两处空格不算条件拆分。
                if text[..i].ends_with(" in") {
                    continue;
                }
                if c == ' ' && text[i + 1..].starts_with("in ") {
                    continue;
                }
                return Some(i);
            }
            _ => {}
        }
    }
    None
}

/// 一行是否只是把 `name` 当空输出用：整行 `%name%`，或 `返回 %name%` / `return %name%`。
pub(crate) fn is_empty_output_line(t: &str, name: &str) -> bool {
    let bare = format!("%{name}%");
    if t == bare {
        return true;
    }
    let mut parts = t.split_whitespace();
    let head = parts.next();
    matches!(head, Some("返回") | Some("return"))
        && parts.next() == Some(bare.as_str())
        && parts.next().is_none()
}

/// 默认值赋值 + 同变量「非空覆盖」块（NEB0106）：
///
/// ```text
/// 变量:0
/// 如果:%源%!=
///     变量:%源%
/// 如果尾
/// ```
///
/// 这四行就是 `变量:[%源%?:0]`：源为空时保留默认值，非空时取源值。
/// 只认默认值恰好写成 `0`：elvis 把文本 `"0"` 也当假而回退到 0，与原写法输出一致；
/// 默认值是空文本 / 其它文本 / `0.0` / `00` 时，兜底值或原文展示可能不同，不提示。
/// 源值按文本取值——`[...]` 里的 elvis 不做结构复制，源值是对象 / 列表时保持原写法。
pub(crate) fn check_default_if_ternary(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let Some(a) = crate::lang::syntax::lex_assign(raw.trim()) else {
            return;
        };
        if a.op != crate::lang::syntax::AssignOp::Value {
            return;
        }
        let name = a.key.trim();
        let default = a.value.trim();
        if !plain_read_target(name) || !is_zero_literal(default) {
            return;
        }
        // 四行必须紧挨着，且默认值与 `如果:` 同缩进、块体更深、`如果尾` 回到同缩进。
        let (Some(if_line), Some(body_line), Some(close_line)) =
            (lines.get(idx + 1), lines.get(idx + 2), lines.get(idx + 3))
        else {
            return;
        };
        let Some(cond) = if_line.trim().strip_prefix("如果:") else {
            return;
        };
        let Some(src) = cond.trim().strip_suffix("!=").and_then(lone_percent_name) else {
            return;
        };
        if close_line.trim() != "如果尾" {
            return;
        }
        let Some(body) = crate::lang::syntax::lex_assign(body_line.trim()) else {
            return;
        };
        if body.op != crate::lang::syntax::AssignOp::Value
            || body.key.trim() != name
            || body.value.trim() != format!("%{src}%")
        {
            return;
        }
        let if_indent = crate::lang::diagnostic::indent_column(if_line);
        if crate::lang::diagnostic::indent_column(raw) != if_indent
            || crate::lang::diagnostic::indent_column(body_line) <= if_indent
            || crate::lang::diagnostic::indent_column(close_line) != if_indent
        {
            return;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::DEFAULT_IF_TERNARY,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            format!(
                "`{name}:{default}` 后紧跟 `如果:%{src}%!=` / `{name}:%{src}%` / `如果尾`：源为空时取默认值、非空时取源值，\
                 用 `[...]` 里的 elvis 可合并成 `{name}:[%{src}%?:{default}]`，四行变一行，源值按文本处理时两条路径结果一致"
            ),
        ));
    });
}

/// `%名%` 形式且不含嵌套百分号时返回变量名。
pub(crate) fn lone_percent_name(s: &str) -> Option<&str> {
    let t = s.trim();
    let name = t.strip_prefix('%')?.strip_suffix('%')?;
    if name.is_empty() || name.contains('%') {
        None
    } else {
        Some(name)
    }
}

/// 默认值是否就是文本 `0`。
///
/// 赋值不带方括号时不求值，`0.0` / `00` / `0+1-1` / `"0"` 存下的都是原文，
/// 换成 elvis 兜底会变成 `0`，展示层可能出现差异；只认最标准的 `0`。
pub(crate) fn is_zero_literal(raw: &str) -> bool {
    raw.trim() == "0"
}

/// [...] 里的内容是否形如正则字符类（0-9 / 1-9 / ^0-9 等）。
pub(crate) fn looks_like_char_class(inner: &str) -> bool {
    let s = inner.strip_prefix('^').unwrap_or(inner).trim();
    if s.len() < 3 || !s.contains('-') {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && s.chars().any(|c| c.is_ascii_digit())
}

/// 词条首行（触发词 / 词条头）的源码下标集合。
///
/// 触发词按正则匹配、整行不参与 `[...]` 算术求值：`[1-6]` 这类正则触发词
/// 与 `[内部][1-6]` 回调名不应被当成算术输出行。
pub(crate) fn trigger_line_indices(lines: &[String]) -> HashSet<usize> {
    let head_end =
        crate::lang::syntax::first_blank_outside_block(lines).unwrap_or(lines.len());
    let mut out = HashSet::new();
    let mut tracker = crate::lang::syntax::BlockTracker::new();
    let mut at_entry_start = head_end < lines.len();
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if i < head_end {
            tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(lines, i + 1));
            continue;
        }
        if t.is_empty() {
            let next = crate::lang::syntax::next_code_line(lines, i + 1);
            if next.is_some() && !tracker.is_open_at_blank(next) {
                at_entry_start = true;
                tracker = crate::lang::syntax::BlockTracker::new();
            }
            continue;
        }
        if t.starts_with("//") || t.starts_with("/*") {
            continue;
        }
        if at_entry_start {
            at_entry_start = false;
            if !t.starts_with("@$") && !t.starts_with("[@") {
                out.insert(i);
            }
        }
        tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(lines, i + 1));
    }
    out
}

/// 正则字符类陷阱检查：[0-9] 这类内容会被 [...] 算术求值成 -9。
pub(crate) fn check_regex_char_class(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let trigger_lines = trigger_line_indices(lines);
    for_each_code_line(lines, |idx, raw| {
        if trigger_lines.contains(&idx) {
            return;
        }
        let t = raw.trim();
        if !t.contains('[') {
            return;
        }
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::RawText {
                return;
            }
        }
        let mut from = 0usize;
        while let Some(rel) = t[from..].find('[') {
            let open = from + rel;
            // `\[` 是字面方括号转义，不参与算术求值，不报这个陷阱。
            if open > 0 && t.as_bytes()[open - 1] == b'\\' {
                from = open + 1;
                continue;
            }
            let Some(close_rel) = t[open + 1..].find(']') else {
                break;
            };
            let close = open + 1 + close_rel;
            let inner = &t[open + 1..close];
            if looks_like_char_class(inner) && crate::runtime::num::count::is_string_or_arith_expr(inner) {
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::REGEX_CHAR_CLASS,
                    "warning",
                    dic_path,
                    (idx + 1) as i64,
                    crate::lang::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + open),
                    format!(
                        "`[{}]` 看起来是正则字符类，但方括号会被当作算术求值（结果是 `-9` 一类数值）；正则请写成 `模式::[{}]` 存成变量，或在 `$...$` 参数里用变量传入",
                        inner, inner
                    ),
                ));
            }
            from = close + 1;
        }
    });
}

/// NEB0044：`[...]` 表达式里写空格；字符串 / 原始字面量内的空格不算。
pub(crate) fn check_bracket_spaces(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains('[') {
            return;
        }
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::RawText {
                return;
            }
        }
        let base = raw.len() - raw.trim_start().len();
        let mut i = 0usize;
        while i < t.len() {
            match t.as_bytes()[i] {
                b'"' => i = skip_quoted_literal(t, i),
                b'r' => match crate::lang::syntax::parse_raw_literal_at(t, i) {
                    Some((_, end)) => i = end,
                    None => i += 1,
                },
                b'\\' => i += 2,
                b'[' => {
                    let Some(close) = bracket_close(t, i) else {
                        break;
                    };
                    let inner = &t[i + 1..close];
                    if !looks_like_char_class(inner) && crate::runtime::num::count::is_string_or_arith_expr(inner)
                    {
                        if let Some(space) = first_space_outside_literals(inner) {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::BRACKET_SPACE,
                                "warning",
                                dic_path,
                                (idx + 1) as i64,
                                crate::lang::diagnostic::column_at(raw, base + i + 1 + space),
                                "`[...]` 表达式里不要写空格：空格不参与运算，但会降低可读性；字符串与原始字面量内的空格不受影响",
                            ));
                        }
                    }
                    i = close + 1;
                }
                _ => i += 1,
            }
        }
    });
}

/// NEB0128：`$...$` 实参外层的双引号只用于把含空格的整段包成一个实参；
/// 参数里没有空格时双引号是多余的，推荐去掉。
pub(crate) fn check_redundant_quotes(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains('$')
            || text_box_open(t).is_some()
            || data_literal_value(t)
            || t.starts_with('"')
        {
            return;
        }
        let base = raw.len() - raw.trim_start().len();
        let b = t.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                b'r' => match crate::lang::syntax::parse_raw_literal_at(t, i) {
                    Some((_, end)) => i = end,
                    None => i += 1,
                },
                b'$' => {
                    let Some(close) = crate::runtime::exec::interp::find_call_close(t, i) else {
                        i += 1;
                        continue;
                    };
                    for (pos, content) in redundant_quote_args(&t[i + 1..close]) {
                        warnings.push(
                            BuildWarning::new(
                                crate::lang::diagnostic::code::REDUNDANT_QUOTES,
                                "warning",
                                dic_path,
                                (idx + 1) as i64,
                                crate::lang::diagnostic::column_at(raw, base + i + 1 + pos),
                                format!(
                                    "`\"{content}\"` 里没有空格，双引号没有意义：`$...$` 里的双引号只用于把含空格的整段包成一个实参，去掉后写 `{content}` 结果一致"
                                ),
                            )
                            .with_length(content.chars().count() as i64 + 2),
                        );
                    }
                    i = close + 1;
                }
                _ => i += 1,
            }
        }
    });
}

/// 找出 `$...$` 内层里包住实参的多余双引号：返回（开引号在内层中的字节下标, 引号内容）。
fn redundant_quote_args(inner: &str) -> Vec<(usize, String)> {
    let b = inner.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'r' => match crate::lang::syntax::parse_raw_literal_at(inner, i) {
                Some((_, end)) => i = end,
                None => i += 1,
            },
            b'"' => {
                if crate::runtime::exec::interp::arg_value_start_at(inner, i) {
                    if let Some(end) = crate::runtime::exec::interp::quote_end_at(inner, i) {
                        let content = &inner[i + 1..end];
                        if redundant_quote_content(content) {
                            out.push((i, content.to_string()));
                        }
                        i = end + 1;
                        continue;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// 引号内容去掉引号后语义不变才提示：非空、不含空白，也不含去掉引号后会变解析的字符。
fn redundant_quote_content(content: &str) -> bool {
    if content.is_empty() || content.contains("r'") {
        return false;
    }
    !content
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '$' | '[' | ']'))
}

/// 从 `open`（指向 `[`）起找配对的 `]`，跳过字符串与原始字面量；返回 `]` 的字节下标。
pub(crate) fn bracket_close(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => i = skip_quoted_literal(s, i),
            b'r' => match crate::lang::syntax::parse_raw_literal_at(s, i) {
                Some((_, end)) => i = end,
                None => i += 1,
            },
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// 跳过从 `start`（指向双引号）起的字符串，返回闭合引号之后的下标。
pub(crate) fn skip_quoted_literal(s: &str, start: usize) -> usize {
    let b = s.as_bytes();
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    b.len()
}

/// 文本中第一个字符串 / 原始字面量之外的空格字节位置。
pub(crate) fn first_space_outside_literals(text: &str) -> Option<usize> {
    let mut i = 0usize;
    while i < text.len() {
        let c = text[i..].chars().next()?;
        match c {
            '"' => i = skip_quoted_literal(text, i),
            'r' => match crate::lang::syntax::parse_raw_literal_at(text, i) {
                Some((_, end)) => i = end,
                None => i += c.len_utf8(),
            },
            '\\' => {
                i += 1;
                if let Some(next) = text[i..].chars().next() {
                    i += next.len_utf8();
                }
            }
            _ if c.is_whitespace() => {
                // `in` 运算符必须写空格（如 `键 in 对象`），这两处空格不算可读性告警。
                if text[..i].ends_with(" in") {
                    i += c.len_utf8();
                    continue;
                }
                if c == ' ' && text[i + 1..].starts_with("in ") {
                    i += c.len_utf8();
                    continue;
                }
                return Some(i);
            }
            _ => i += c.len_utf8(),
        }
    }
    None
}

/// NEB0042：`变量:$计算 %变量% + 1$` / `$JSON追加` 这类写法可直接用复合赋值。
pub(crate) fn check_compound_shortcut(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some((key, op, operand)) = compound_shortcut_of(t) else {
            return;
        };
        let msg = if is_json_object_literal(&operand) {
            format!(
                "`{}` 是固定结构，可写成 `{}+:@{{ … }}` 块：字段一行一个，比单行 JSON 好读，也不受 `$...$` 实参切分影响",
                t, key
            )
        } else {
            format!("`{}` 可直接写 `{}{}{}`", t, key, op, operand)
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::CALC_SHORTCUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            msg,
        ));
    });
}

/// 整行是否是复合赋值简写目标（左值与右侧 `$计算` / `[...]` / `$JSON追加` 的第一个变量同名）。
fn compound_shortcut_of(t: &str) -> Option<(String, &'static str, String)> {
    let a = crate::lang::syntax::lex_assign(t)?;
    if a.op != crate::lang::syntax::AssignOp::Value {
        return None;
    }
    let key = a.key.trim();
    if key.is_empty() || key.contains('%') || key.contains(',') {
        return None;
    }
    let (name, op, operand) = parse_shortcut_value(a.value.trim())?;
    if name != key {
        return None;
    }
    Some((name, op, operand))
}

/// NEB0118：`$计算` 的运算符固定写死时，可直接写成 `[...]` 表达式。
pub(crate) fn check_calc_bracket_shortcut(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains("$计算") || t.starts_with('>') || text_box_open(t).is_some() {
            return;
        }
        // 同一行已经是 NEB0042 的复合赋值目标时交给它提示，避免重复告警。
        if compound_shortcut_of(t).is_some() {
            return;
        }
        let masked = mask_line_literals(t);
        let base = raw.len() - raw.trim_start().len();
        for (pos, masked_inner) in super::calls::dollar_spans(&masked) {
            let end = pos + 1 + masked_inner.len();
            if end > t.len() || !t.is_char_boundary(pos + 1) || !t.is_char_boundary(end) {
                continue;
            }
            let Some(suggestion) = calc_bracket_suggestion(&t[pos + 1..end]) else {
                continue;
            };
            let old = &t[pos..=end];
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::CALC_TO_BRACKET,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::column_at(raw, base + pos),
                format!(
                    "`{old}` 的运算符是固定写法，可直接写 `{suggestion}`：`[...]` 表达式更简洁，运算符优先级一致；运算符来自 `%变量%` 时才保留 `$计算$`"
                ),
            ));
        }
    });
}

/// 把行内双引号字符串 / 原始字面量替换成等长空格，避免把字符串里的 `$计算` 当调用。
fn mask_line_literals(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let end = skip_quoted_literal(line, i).min(bytes.len());
                for b in &mut out[i..end] {
                    *b = b' ';
                }
                i = end;
            }
            b'r' => {
                if let Some((_, end)) = crate::lang::syntax::parse_raw_literal_at(line, i) {
                    let end = end.min(bytes.len());
                    for b in &mut out[i..end] {
                        *b = b' ';
                    }
                    i = end;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| line.to_string())
}

/// 解析 `$...$` 内层：`计算` 且运算符固定时返回等价的 `[...]` 表达式。
fn calc_bracket_suggestion(inner: &str) -> Option<String> {
    let parts = crate::runtime::exec::interp::split_with_escape(inner);
    let (name, args) = parts.split_first()?;
    if name != "计算" || args.is_empty() {
        return None;
    }
    if args.len() == 1 {
        let s = args[0].trim();
        if s.is_empty() || s.contains('"') || s.contains('\'') || s.contains('$') {
            return None;
        }
        if !crate::runtime::num::count::is_string_or_arith_expr(s) {
            return None;
        }
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if mod_before_var(&compact) || !calc_expr_shape_ok(&compact) {
            return None;
        }
        if compact.starts_with('[') && bracket_close(&compact, 0) == Some(compact.len() - 1) {
            return Some(compact);
        }
        return Some(format!("[{compact}]"));
    }
    let (mut out, mut i) = if args[0] == "按位取反" {
        (format!("按位取反{}", calc_operand(args.get(1)?)?), 2)
    } else {
        (calc_operand(args.first()?)?, 1)
    };
    let mut steps: Vec<(&'static str, String)> = Vec::new();
    let mut sequence = false;
    while i < args.len() {
        let op = args[i].as_str();
        // 运算符来自 `%变量%` 时是动态运算，必须保留 `$计算$`。
        if is_plain_var_ref(op) {
            return None;
        }
        let (symbol, seq) = calc_binary_symbol(op)?;
        if seq {
            sequence = true;
        }
        let operand = calc_operand(args.get(i + 1)?)?;
        steps.push((symbol, operand));
        i += 2;
    }
    // 取模符号 `%` 与 `%变量%` 插值共用百分号：运算符后面还有变量时模板会错配，跳过提示。
    for k in 0..steps.len() {
        if steps[k].0 == "%" && steps[k..].iter().any(|(_, operand)| operand.contains('%')) {
            return None;
        }
    }
    if sequence {
        // 中文运算符在 `$计算$` 里从左到右求值，用嵌套 `[]` 保持同样的顺序。
        for (symbol, operand) in &steps {
            out = format!("[{out}{symbol}{operand}]");
        }
        return Some(out);
    }
    for (symbol, operand) in &steps {
        out.push_str(symbol);
        out.push_str(operand);
    }
    Some(format!("[{out}]"))
}

/// `%变量%` 是否是插值（不是取模）：名字非空、非纯数字、无空白与运算符。
fn is_interpolation_at(expr: &str, open: usize) -> Option<usize> {
    let rel = expr[open + 1..].find('%')?;
    let close = open + 1 + rel;
    let name = &expr[open + 1..close];
    let ok = !name.is_empty()
        && !name.chars().any(char::is_whitespace)
        && !name.chars().all(|c| c.is_ascii_digit() || c == '.')
        && !name.contains(['+', '-', '*', '/', '(', ')', '[', ']']);
    ok.then_some(close)
}

/// 表达式里是否先出现取模 `%`、后面又跟着 `%变量%` 插值（模板插值会错配百分号）。
fn mod_before_var(expr: &str) -> bool {
    let b = expr.as_bytes();
    let mut i = 0usize;
    let mut seen_mod = false;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(close) = is_interpolation_at(expr, i) {
                if seen_mod {
                    return true;
                }
                i = close + 1;
                continue;
            }
            seen_mod = true;
        }
        i += 1;
    }
    false
}

/// 把变量插值替换成 `1` 后交给表达式求值器校验，避免对残缺表达式给出错误建议。
fn calc_expr_shape_ok(expr: &str) -> bool {
    let b = expr.as_bytes();
    let mut probe = String::with_capacity(expr.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(close) = is_interpolation_at(expr, i) {
                probe.push('1');
                i = close + 1;
                continue;
            }
        }
        let ch = expr[i..].chars().next().unwrap();
        probe.push(ch);
        i += ch.len_utf8();
    }
    crate::runtime::num::count::count(&probe).is_ok()
}

/// 单个计算操作数：数字、`%变量%` 或完整的 `[...]` 表达式。
fn calc_operand(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.contains('"') || s.contains('\'') || s.contains('$') {
        return None;
    }
    if is_plain_var_ref(s) {
        return Some(s.to_string());
    }
    if s.starts_with('[') && s.ends_with(']') {
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() > 2 && bracket_close(&compact, 0) == Some(compact.len() - 1) {
            return Some(compact);
        }
        return None;
    }
    if s.parse::<f64>().is_ok()
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
    {
        return Some(s.to_string());
    }
    None
}

/// `$计算$` 参数序列里的运算符对应的方括号表达式符号；`bool` 表示原写法按参数顺序求值。
fn calc_binary_symbol(op: &str) -> Option<(&'static str, bool)> {
    Some(match op {
        "+" => ("+", false),
        "-" => ("-", false),
        "*" => ("*", false),
        "/" => ("/", false),
        "%" => ("%", false),
        "^" => ("^", false),
        "&" => ("&", false),
        "|" => ("|", false),
        "<<" => ("<<", false),
        ">>" => (">>", false),
        "==" => ("==", false),
        "!=" => ("!=", false),
        ">" => (">", false),
        ">=" => (">=", false),
        "<" => ("<", false),
        "<=" => ("<=", false),
        "&&" => ("&&", false),
        "||" => ("||", false),
        "异或" => ("异或", false),
        "加" => ("+", true),
        "减" => ("-", true),
        "乘" => ("*", true),
        "除" => ("/", true),
        "除余" => ("%", true),
        "按位与" => ("&", true),
        "按位或" => ("|", true),
        "按位异或" => ("异或", true),
        "左移" => ("<<", true),
        "右移" => (">>", true),
        "幂" | "次方" => ("^", true),
        _ => return None,
    })
}

/// 行首空白宽度（空格 / TAB 都按字节计），用于判断赋值与读取是否在同一次运行里。
pub(crate) fn leading_width(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// `%名%` → `名`。
pub(crate) fn var_ref(s: &str) -> Option<&str> {
    s.strip_prefix('%')?
        .strip_suffix('%')
        .filter(|x| !x.is_empty())
}

/// 拆 `$计算 %名% <op> 操作数$`、`[%名% <op> 操作数]` 与 `$JSON追加[字符] %名% 值$`；只认单个变量。
///
/// `$JSON追加文本` 按文本追加，对应 `+::`；`$JSON追加` 会解析右值结构，对应 `+:`。
pub(crate) fn parse_shortcut_value(v: &str) -> Option<(String, &'static str, String)> {
    if let Some(inner) = v.strip_prefix("$计算") {
        return parse_arith_shortcut(inner.trim_start().strip_suffix('$')?);
    }
    // `i:[%i%+1]` 与 `i:$计算 %i% + 1$` 等价：整段方括号里只有一元算术。
    if let Some(inner) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return parse_arith_shortcut(inner);
    }
    let (rest, op) = if let Some(rest) = v.strip_prefix("$JSON追加文本") {
        (rest, "+::")
    } else {
        (v.strip_prefix("$JSON追加")?, "+:")
    };
    let inner = rest.strip_suffix('$')?.trim();
    let rest = inner.strip_prefix('%')?;
    let end = rest.find('%')?;
    let name = &rest[..end];
    if name.is_empty() || name.contains('%') {
        return None;
    }
    let operand = rest[end + 1..].trim();
    if operand.is_empty() || operand.contains(|c: char| c.is_whitespace() || c == '$') {
        return None;
    }
    // 含双引号的值只在「完整 JSON 对象」时放行：这种固定结构推荐改写成 `+:@{}` 块。
    // 其余带引号的片段（半截 JSON、带引号的纯文本）改写成 `+:` 后语义可能变，保持沉默。
    if operand.contains('"') && !is_json_object_literal(operand) {
        return None;
    }
    Some((name.to_string(), op, operand.to_string()))
}

/// 拆 `%名% <op> 操作数`（+ - * /）；操作数只认数字或单个变量引用。
fn parse_arith_shortcut(inner: &str) -> Option<(String, &'static str, String)> {
    let rest = inner.trim().strip_prefix('%')?;
    let end = rest.find('%')?;
    let name = &rest[..end];
    if name.is_empty() || name.contains('%') {
        return None;
    }
    let tail = rest[end + 1..].trim_start();
    let op = match tail.chars().next()? {
        '+' => "+:",
        '-' => "-:",
        '*' => "*:",
        '/' => "/:",
        _ => return None,
    };
    let operand = tail[1..].trim();
    if operand.is_empty() {
        return None;
    }
    let number = operand.chars().all(|c| c.is_ascii_digit() || c == '.');
    let var = operand.len() > 2
        && operand.starts_with('%')
        && operand.ends_with('%')
        && !operand[1..operand.len() - 1].contains('%');
    if !number && !var {
        return None;
    }
    Some((name.to_string(), op, operand.to_string()))
}

/// 是否是完整的 JSON 对象字面量：以 `{` 开头且能解析成对象。
pub(crate) fn is_json_object_literal(s: &str) -> bool {
    s.starts_with('{')
        && serde_json::from_str::<serde_json::Value>(s)
            .map(|v| v.is_object())
            .unwrap_or(false)
}

/// 右值是否是单个变量引用：`%名%`（中间不再有 `%`，名非空）。
pub(crate) fn is_plain_var_ref(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('%').and_then(|x| x.strip_suffix('%')) else {
        return false;
    };
    !inner.trim().is_empty() && !inner.contains('%')
}

/// 右值是否是单个 `[JSON]` 结构体复制：`@名称`（不带参数、不带块）。
pub(crate) fn is_plain_struct_ref(s: &str) -> bool {
    let Some(name) = s.strip_prefix('@') else {
        return false;
    };
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `@结构体名 参数...`：首段是当前可见的结构体名，且后面还有参数。
pub(crate) fn struct_ref_with_args(
    s: &str,
    structs: &HashMap<String, Vec<(String, crate::lang::types::Type)>>,
) -> bool {
    let Some(rest) = s.trim().strip_prefix('@') else {
        return false;
    };
    if rest.contains(['{', '}']) {
        return false;
    }
    let Some(name) = rest.split_whitespace().next() else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && rest.split_whitespace().nth(1).is_some()
        && structs.contains_key(name)
}

/// 是否是终止当前分支的 `返回` / `return`（含带值写法 `返回 @{ … }`）。
pub(crate) fn is_terminal_return(line: &str) -> bool {
    let t = line.trim();
    t == "返回" || t == "return" || t.starts_with("返回 ") || t.starts_with("return ")
}

/// NEB0092：`a:$函数$` 紧跟 `%a%` 只是把同一份结果输出，可合并成一行 `$函数$`。
///
/// `$函数$` 单写一行就会输出返回值，赋值只是中转：本词条里前面没读过 `%a%`、
/// 后面到 `a` 再次赋值之前也没再读，才说明这份结果只用于输出。右值带前后缀时
/// 合并后写法不同，也不报。
///
/// 单行结构体复制 `a:@名` 没有「省略变量名就输出实例」的写法，只有 `%a%` 后紧跟
/// `返回` 时分支已结束，才能合并成 `返回 @名{}`。
pub(crate) fn check_redundant_assign_output(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::lang::types::Type)>>,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 2 {
        return;
    }
    let code_set: HashSet<usize> = code.iter().copied().collect();
    // 词条内先读后赋值（累加、循环里复用同名变量）时，删掉赋值会影响前面那处输出。
    let mut entry_start = 0usize;
    for (pos, &idx) in code.iter().enumerate() {
        if !lines[idx].starts_with([' ', '\t'])
            && crate::lang::syntax::parse_entry_head(lines[idx].trim()).is_some()
        {
            entry_start = idx;
        }
        // 三种写法：整行 `键:$函数$`、整行 `键:%变量%`；或结构块 `键:@名{ … }` / `键:@{ … }`。
        let (key, value, out_idx, is_block, is_var, is_struct, struct_args) =
            if let Some(close) = struct_block_close(lines, idx) {
                let Ok(cpos) = code.binary_search(&close) else {
                    continue;
                };
                let Some(&out) = code.get(cpos + 1) else {
                    continue;
                };
                match crate::lang::syntax::struct_block_header(lines[idx].trim()) {
                    Some(crate::lang::syntax::StructHead::Struct { target, name }) => (
                        target.trim().to_string(),
                        format!("@{name}{{ … }}"),
                        out,
                        true,
                        false,
                        false,
                        false,
                    ),
                    Some(crate::lang::syntax::StructHead::Object { target }) => (
                        target.trim().to_string(),
                        "@{ … }".to_string(),
                        out,
                        true,
                        false,
                        false,
                        false,
                    ),
                    _ => continue,
                }
            } else {
                let Some(&out_idx) = code.get(pos + 1) else {
                    break;
                };
                let Some(a) = crate::lang::syntax::lex_assign(lines[idx].trim()) else {
                    continue;
                };
                if a.op != crate::lang::syntax::AssignOp::Value {
                    continue;
                }
                let value = a.value.trim();
                let is_call = crate::lang::syntax::is_call_line(value);
                let is_var = is_plain_var_ref(value);
                let is_struct = is_plain_struct_ref(value);
                let struct_args = !is_struct && struct_ref_with_args(value, structs);
                if !is_call && !is_var && !is_struct && !struct_args {
                    continue;
                }
                (
                    a.key.trim().to_string(),
                    value.to_string(),
                    out_idx,
                    false,
                    is_var,
                    is_struct,
                    struct_args,
                )
            };
        let key = key.as_str();
        if key.is_empty()
            || key.contains('%')
            || key.contains(',')
            || key.contains('.')
            || key.starts_with('*')
            || key == "_"
            || key == "忽"
            || key.chars().all(|c| c.is_ascii_digit())
            // 这里按原始源码行判断，不会出现展开期生成的 `_结构1`；用户自己写的
            // `_体` 之类下划线变量照常提示（全局变量只按保留名过滤）。
            || (is_global_var(key) && !key.starts_with('_') && !key.ends_with('_'))
            || is_block_key(key)
        {
            continue;
        }
        if lines[out_idx].trim() != format!("%{}%", key) {
            continue;
        }
        if key_used_before(lines, entry_start, idx, key) {
            continue;
        }
        // 输出行后面紧跟 `返回` 时这条分支已经结束，后面即使再读 `key` 也到不了，
        // 可以安全合并成 `返回 @{ … }` / `返回 $函数$` / `返回 %变量%`。
        let tail_return = crate::lang::syntax::next_code_line(lines, out_idx + 1)
            .map(is_terminal_return)
            .unwrap_or(false);
        if !tail_return && key_used_after(lines, &code_set, out_idx + 1, key) {
            continue;
        }
        let text = if tail_return {
            if is_block {
                format!(
                    "`{}` 结构块赋值后只用于下一行 `%{}%` 输出，且该分支随后 `返回`：可直接写 `返回 @{{ … }}`",
                    key, key
                )
            } else if struct_args {
                format!(
                    "`{}` 赋值后只用于下一行 `%{}%` 输出：可直接写 `{}`（裸行结构体实例会直接输出），后面的 `返回` 可删",
                    key, key, value
                )
            } else if is_struct {
                format!(
                    "`{}` 赋值后只用于下一行 `%{}%` 输出，且该分支随后 `返回`：可直接写 `返回 {}{{}}`",
                    key, key, value
                )
            } else {
                format!(
                    "`{}` 赋值后只用于下一行 `%{}%` 输出，且该分支随后 `返回`：可直接写 `返回 {}`",
                    key, key, value
                )
            }
        } else if is_struct {
            // 单行 `@名` 没有「省略变量名就会输出实例」的等价写法，只有紧跟 `返回` 时才能合并。
            continue;
        } else if struct_args {
            format!(
                "`{}` 赋值后只用于下一行 `%{}%` 输出：可直接写 `{}`（裸行结构体实例会直接输出）",
                key, key, value
            )
        } else if is_block {
            format!(
                "`{}` 赋值后只用于下一行 `%{}%` 输出：可直接写 `{}`（省略变量名的结构块会在 `}}` 处输出实例），要复用这个值时才保留赋值",
                key, key, value
            )
        } else if is_var {
            format!(
                "`{}` 赋值后只用于下一行 `%{}%` 输出：输出行可直接写 `{}`；赋值若同时写库状态或供后面复用，保留不动",
                key, key, value
            )
        } else {
            format!(
                "`{}` 赋值后只用于下一行 `%{}%` 输出：可直接写一行 `{}`（`$…$` 单写一行就会输出返回值），要复用这个值时才保留赋值",
                key, key, value
            )
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::REDUNDANT_ASSIGN_OUTPUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            text,
        ));
    }
}

/// 判断块头：返回（关键字, 条件文本）；只认 `如果:` / `否则如果:` / `条件循环:`。
/// 带初始化语句的 `如果:赋值;条件` 不做条件替换提示，返回 None。
fn cond_header_of(t: &str) -> Option<(&'static str, &str)> {
    if let Some(h) = crate::lang::parser::shared::parse_if_header(t) {
        if h.init.is_some() {
            return None;
        }
        if matches!(h.kw, "如果:" | "否则如果:" | "if:" | "elif:") {
            return Some((h.kw, h.cond));
        }
    }
    for kw in ["如果:", "否则如果:", "条件循环:"] {
        if let Some(rest) = t.strip_prefix(kw) {
            let cond = rest.trim();
            if !cond.is_empty() && !cond.ends_with(':') {
                return Some((kw, cond));
            }
        }
    }
    None
}

/// NEB0120：`差:[%今%-%刷%]` 只用于下一行 `如果:%差%<120` 时，算式可直接写进条件。
///
/// 只认单行 `[…]` 算术表达式（不含 `$` 调用、不是单个变量引用）、下一行是同缩进的
/// 判断块头且 `%变量%` 在条件里恰好读一次并参与比较。变量在本词条里前面写过 / 读过、
/// 条件之后还会被读取、声明在模块作用域时不提示。
pub(crate) fn check_redundant_cond_assign(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 2 {
        return;
    }
    let module_keys = module_scope_keys(lines);
    for (pos, &idx) in code.iter().enumerate() {
        let Some(&cond_idx) = code.get(pos + 1) else {
            continue;
        };
        let t = lines[idx].trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || a.ty.is_some() || a.lib_scope {
            continue;
        }
        let key = a.key.trim();
        if !plain_read_target(key) || module_keys.contains(key) {
            continue;
        }
        let value = a.value.trim();
        let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) else {
            continue;
        };
        if value.len() <= 2
            || value.contains('$')
            || is_plain_var_ref(value)
            || !crate::runtime::num::count::is_string_or_arith_expr(inner.trim())
        {
            continue;
        }
        // 右值引用同名变量（读旧值）：删掉赋值后条件拿到的值会变。
        if var_refs(value)
            .iter()
            .any(|(_, seg)| var_base_name(seg) == Some(key))
        {
            continue;
        }
        if crate::toolkit::precompile::lint::indent_width(&lines[cond_idx])
            != crate::toolkit::precompile::lint::indent_width(&lines[idx])
        {
            continue;
        }
        let Some((kw, cond)) = cond_header_of(lines[cond_idx].trim()) else {
            continue;
        };
        let refs = var_refs(cond);
        let hits: Vec<&str> = refs
            .iter()
            .filter(|(_, seg)| var_base_name(seg) == Some(key))
            .map(|(_, seg)| seg.as_str())
            .collect();
        // `%key%` 在条件里必须恰好读一次、就是它本身（`%key.x%` 不能直接替换）。
        if hits.len() != 1 || hits[0] != key {
            continue;
        }
        let token = format!("%{key}%");
        let rest = cond.replacen(&token, "", 1);
        // 裸 `%key%` 判断改成 `[算式]` 会被当成整条件方括号分组，语义可能不同；只提示参与比较的写法。
        if !rest.contains(['<', '>', '=']) {
            continue;
        }
        let (start, end) = entry_bounds(lines, idx);
        // 条件之后只要还出现同名变量（含夹取时的条件改写）就不能把赋值删掉：
        // 例如 `差:[...]` / `如果:%差%<0` / `差:0` / 后续用 `%差%`。
        let key_used_after = lines[cond_idx + 1..end].iter().any(|raw| {
            let t = raw.trim();
            !t.is_empty() && (line_reads_key(t, key) || line_writes_var(t, key))
        });
        if lines[start..idx]
            .iter()
            .any(|raw| line_writes_var(raw.trim(), key))
            || key_used_before(lines, start, idx, key)
            || key_used_after
        {
            continue;
        }
        let new_cond = cond.replacen(&token, value, 1);
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::REDUNDANT_COND_ASSIGN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{key}` 只用于下一行判断：可删掉这行赋值，直接写 `{kw}{new_cond}`"
            ),
        ));
    }
}

/// NEB0104：`别名:%参数%` 只是把函数参数原样复制一份。
///
/// 只认右侧是所在词条声明的参数名。参数与别名在词条里都不再被重新赋值时，
/// 后面每次读 `%别名%` 与直接读 `%参数%` 完全等价，这行赋值就是多余的。
/// 别名在模块顶层已经定义时，这行改写的是模块状态，保留；
/// 别名在嵌套块里赋值（不一定执行）时也保留。
/// 下一行恰好是裸 `%别名%` 输出时交给 NEB0092；别名后面没有任何读取时交给 NEB0019。
pub(crate) fn check_redundant_alias_assign(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.is_empty() {
        return;
    }
    // 模块顶层（第一个词条前）与 `[f]初始化` 里建立的是模块状态。
    let module_keys = module_scope_keys(lines);
    for &idx in &code {
        let t = lines[idx].trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value {
            continue;
        }
        let key = a.key.trim();
        if !plain_read_target(key) {
            continue;
        }
        let value = a.value.trim();
        if !is_plain_var_ref(value) {
            continue;
        }
        let Some(src) = var_ref(value) else {
            continue;
        };
        if src == key || !src.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let (start, end) = entry_bounds(lines, idx);
        let params = entry_params(&lines[start]);
        if !params.iter().any(|p| p == src) {
            continue;
        }
        // 别名在嵌套块里赋值时不一定执行，后面读取不能直接换成参数。
        let body_indent = (start + 1..end)
            .filter(|&k| !lines[k].trim().is_empty() && k != idx)
            .map(|k| crate::toolkit::precompile::lint::indent_width(&lines[k]))
            .min()
            .unwrap_or(0);
        if crate::toolkit::precompile::lint::indent_width(&lines[idx]) > body_indent {
            continue;
        }
        // 别名是模块状态（`[f]初始化` / 顶层已建立），且不是本词条参数：
        // 这行在改模块变量，删掉后其它词条会读到旧值，不能按「纯别名」处理。
        if !params.iter().any(|p| p == key) && module_keys.contains(key) {
            continue;
        }
        // 参数被重新赋值、或别名还要继续修改（含字段写入 / JSON 函数改写）时，
        // 后面的读取与直接读参数不等价，保留。
        if (start..end).any(|k| line_writes_var(lines[k].trim(), src)) {
            continue;
        }
        if (start..end).any(|k| k != idx && line_writes_var(lines[k].trim(), key)) {
            continue;
        }
        // 下一行就是 `%别名%` 输出时交给 NEB0092。
        if crate::lang::syntax::next_code_line(lines, idx + 1)
            .is_some_and(|l| l.trim() == format!("%{key}%"))
        {
            continue;
        }
        // 后面没有任何读取：属于未使用变量（NEB0019）。
        if !(idx + 1..end).any(|k| line_reads_key(lines[k].trim(), key)) {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::REDUNDANT_ALIAS_ASSIGN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{t}` 只是把参数 `{value}` 原样复制成 `{key}`：`{src}` 在本词条里没有再赋值，后面读取 `%{key}%` 的地方直接写 `{value}` 即可，这行可以删掉；若后面还要单独修改 `{key}`，保留不动"
            ),
        ));
    }
}

/// 条件里的 `==true` / `!=true`：左值是 `$函数$` 调用时，结果本来就是布尔。
///
/// `如果:X` 与 `如果:X==true` 只在 X 是布尔时等价：裸 `如果:%变量%` 只把 `true` / `1` 当真，
/// 其余文本 / 数字（`abc`、`2`）都是假，和 `==true` 的字符串比较不是一回事。
/// 所以只认左值收尾是 `$…$` 的写法（函数结果是 true / false），`%变量%==true` 一律不报。
/// `!=true` 同理，等价写法是单目 `!`（NEB0102）。
pub(crate) fn check_true_compare(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    const HEADS: [&str; 3] = ["否则如果:", "条件循环:", "如果:"];
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some((head, rest)) = HEADS
            .iter()
            .find_map(|h| t.strip_prefix(h).map(|rest| (*h, rest)))
        else {
            return;
        };
        // `如果:赋值;条件`：初始化前缀原样保留，只对条件部分做 `==true` 改写提示。
        let (prefix, cond): (String, &str) = if head == "如果:" {
            match crate::lang::syntax::split_if_init(rest.trim()) {
                Some((_, cond)) => {
                    let start = cond.as_ptr() as usize - rest.as_ptr() as usize;
                    (format!("{head}{}", &rest[..start]), cond)
                }
                None => (head.to_string(), rest.trim_end()),
            }
        } else {
            (head.to_string(), rest.trim_end())
        };
        let Some(value) = cond.strip_suffix("true") else {
            return;
        };
        let value = value.trim_end();
        let (negate, value) = if let Some(v) = value.strip_suffix("!=") {
            (true, v.trim_end())
        } else if let Some(v) = value.strip_suffix("==") {
            (false, v.trim_end())
        } else {
            return;
        };
        // 只认 `$…$` 收尾：结果类型由函数保证是布尔；变量可能是文本 / 数字。
        if value.is_empty() || !value.ends_with('$') {
            return;
        }
        let (code, text) = if negate {
            (
                crate::lang::diagnostic::code::NEGATED_TRUE_COMPARE,
                format!(
                    "`{prefix}{value}!=true` 可以写成 `{prefix}!{value}`：`$函数$` 的结果本来就是 `true` / `false`，\
                     `!=true` 与单目 `!` 等价，直接写 `{prefix}!{value}` 即可，两条路径结果一致"
                ),
            )
        } else {
            (
                crate::lang::diagnostic::code::REDUNDANT_TRUE_COMPARE,
                format!(
                    "`{prefix}{value}==true` 的 `==true` 是多余的：`$函数$` 的结果本来就是 `true` / `false`，\
                     直接写 `{prefix}{value}` 即可，两条路径结果一致"
                ),
            )
        };
        warnings.push(BuildWarning::new(
            code,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            text,
        ));
    });
}

/// 条件整体被一对 `[]` 包住、括号里又没有三目 / 按位 / 逻辑运算：`[]` 不是逻辑分组。
///
/// 运行期 `interp::pd` 会先用 `strip_cond_brackets` 剥掉最外层这对括号，再按普通条件求值，
/// 所以 `如果:[%a%==1]` 与 `如果:%a%==1` 完全等价（两条路径都是 `cond_eval`）；写成方括号
/// 只会让人误以为在分组逻辑。
///
/// 三种情况不报：
/// - 括号里有三目（`?` … `:`）：算术求值器支持三目，摊平后条件解析器不认；
/// - 括号里有 `&` / `|`（含 `&&` / `||`）：那一路交给算术表达式求值器，按位语义与条件解析不同；
/// - 括号里有逻辑 `!`（`!=` 不算）：同样走表达式求值器，真值规则与条件解析不完全等价。
///
/// 另外方括号没有包到条件末尾（`如果:[%a%]>0`）或括号里再套方括号时不报：前者括号确实参与求值，
/// 后者运行期的剥离是纯深度计数、与静态判断可能不一致。
pub(crate) fn check_cond_bracket_group(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    const HEADS: [&str; 3] = ["否则如果:", "条件循环:", "如果:"];
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some((head, tail)) = HEADS
            .iter()
            .find_map(|h| t.strip_prefix(h).map(|rest| (*h, rest)))
        else {
            return;
        };
        // `如果:赋值;条件`：初始化前缀原样保留，只检查条件部分的方括号。
        let (prefix, rest): (String, &str) = if head == "如果:" {
            match crate::lang::syntax::split_if_init(tail.trim()) {
                Some((_, cond)) => {
                    let start = cond.as_ptr() as usize - tail.as_ptr() as usize;
                    (format!("{head}{}", &tail[..start]), cond)
                }
                None => (head.to_string(), tail.trim_start()),
            }
        } else {
            (head.to_string(), tail.trim_start())
        };
        if !rest.starts_with('[') {
            return;
        }
        let Some(close) = bracket_close(rest, 0) else {
            return;
        };
        if close + 1 != rest.len() {
            return;
        }
        let inner = rest[1..close].trim();
        if inner.is_empty() || inner.contains('[') || inner.contains(']') {
            return;
        }
        if inner.contains('?') || inner.contains(':') {
            return;
        }
        if inner.contains('&') || inner.contains('|') {
            return;
        }
        if crate::runtime::exec::interp::bracket_logical_op(inner).is_some() {
            return;
        }
        // 行首缩进 + 行内相对位置：`t` 是 raw 去掉首尾空白后的主体，`rest` 是它的后缀。
        let bracket_at = rest.as_ptr() as usize - raw.as_ptr() as usize;
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::COND_BRACKET_GROUP,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::column_at(raw, bracket_at),
            format!(
                "`{prefix}[{inner}]` 的方括号不参与逻辑分组：整对 `[]` 会被先剥掉再按普通条件求值，\
                 与 `{prefix}{inner}` 完全等价；直接去掉方括号即可"
            ),
        ));
    });
}

/// 触发词自带 `^` / `$` 锚点：引擎本来按整条消息匹配，锚点纯属冗余。
///
/// `interp::run_for` / `run_for_indexed` 的正则分支统一写成 `format!("^{}$", 触发词)`，
/// 纯文本触发词（`model::is_plain_trigger`）走全等比较——两条路径都以「整条消息」为准，
/// 所以 `^开猜$` 与 `开猜` 命中范围完全相同。
///
/// 锚点还不只是冗余：触发词里带 `|` 交替时，`^{}$` 包装会把 `^甲|乙$` 拼成 `^^甲|乙$$`，
/// 两侧分支各自贴边，前缀 / 后缀也都能命中，和写触发词的本意相反。
pub(crate) fn check_trigger_anchor(
    trigger: &str,
    line: i64,
    raw: &str,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let t = trigger.trim();
    let head = t.starts_with('^');
    // 结尾的 `$` 若是 `\$` 转义出来的字面美元符，就不是锚点（`a\\$` 这种成对反斜杠除外）。
    let has_dollar = t.ends_with('$');
    let escaped = has_dollar && {
        let before = &t[..t.len() - 1];
        before.ends_with('\\') && !before.ends_with("\\\\")
    };
    let tail = has_dollar && !escaped;
    if !head && !tail {
        return;
    }
    // 只剥最外层这一对：`[^abc]`、`a$b` 里的 `^` / `$` 是正则本体，不动。
    let bare = t.strip_prefix('^').unwrap_or(t);
    let bare = bare.strip_suffix('$').unwrap_or(bare);
    if bare.is_empty() {
        return;
    }
    let what = match (head, tail) {
        (true, true) => "开头有 `^`、结尾有 `$`",
        (true, false) => "开头有 `^`",
        _ => "结尾有 `$`",
    };
    warnings.push(BuildWarning::new(
        crate::lang::diagnostic::code::TRIGGER_ANCHOR,
        "warning",
        dic_path,
        line,
        crate::lang::diagnostic::indent_column(raw),
        format!(
            "触发词「{t}」{what}：匹配以整条消息为准（正则分支由引擎包成 `^…$`，\
             纯文本触发词直接全等比较），锚点是多余的，去掉后写 `{bare}` 命中范围一致"
        ),
    ));
}

/// 匿名结构块（`@{ … }` / `@名{ … }`）的闭合行；带变量名、内联 JSON、块内混控制流时返回 None。
pub(crate) fn anonymous_block_close(lines: &[String], idx: usize) -> Option<usize> {
    match crate::lang::syntax::struct_block_header(lines[idx].trim())? {
        crate::lang::syntax::StructHead::Struct { target, .. }
        | crate::lang::syntax::StructHead::Object { target }
            if target.is_empty() => {}
        _ => return None,
    }
    let mut depth = 1usize;
    for (j, raw) in lines.iter().enumerate().skip(idx + 1) {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if t == "}" {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
            continue;
        }
        if crate::lang::syntax::struct_block_header(t).is_some() {
            depth += 1;
            continue;
        }
        // 块里混进控制流 / 词条头 / 数组块：不是纯结构块，交给其它诊断。
        if t.starts_with('[')
            || crate::lang::syntax::block_open(t).is_some()
            || crate::lang::syntax::block_close(t).is_some()
        {
            return None;
        }
    }
    None
}

/// `循环:i=0~%上%` 若以 `%上%` 收尾，返回把终点换成 `inner` 后的整行。
///
/// 起点是字面 0 时顺手写成次数写法（`循环:i=%上%`）—— `0~N` 与 `N` 等价，
/// 否则改完又会被 NEB0096 提醒一遍。
pub(crate) fn loop_bound_with(t: &str, var_text: &str, inner: &str) -> Option<String> {
    if !t.starts_with("循环:") {
        return None;
    }
    let prefix = t.strip_suffix(var_text)?.trim_end().strip_suffix('~')?;
    match prefix.rsplit_once('=') {
        Some((head, start)) if start.trim() == "0" => Some(format!("{head}={inner}")),
        _ => Some(format!("{prefix}~{inner}")),
    }
}

/// 结构块 `键:@名{ … }` / `键:@{ … }` 的闭合行 `}` 下标；匿名块与内联 JSON 块不算。
pub(crate) fn struct_block_close(lines: &[String], idx: usize) -> Option<usize> {
    let head = crate::lang::syntax::struct_block_header(lines[idx].trim())?;
    let target = match &head {
        crate::lang::syntax::StructHead::Struct { target, .. }
        | crate::lang::syntax::StructHead::Object { target } => *target,
        crate::lang::syntax::StructHead::Json { .. } => return None,
    };
    if target.is_empty() {
        // 匿名块本来就在块结束处输出实例，不存在多余赋值。
        return None;
    }
    let mut depth = 1usize;
    for (j, raw) in lines.iter().enumerate().skip(idx + 1) {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if t == "}" {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
            continue;
        }
        if crate::lang::syntax::struct_block_header(t).is_some() {
            depth += 1;
            continue;
        }
        // 块里混进控制流 / 词条头：不是纯结构块，交给其它诊断。
        if t.starts_with('[')
            || crate::lang::syntax::block_open(t).is_some()
            || crate::lang::syntax::block_close(t).is_some()
        {
            return None;
        }
    }
    None
}

/// 词条内 `entry_start..idx` 之间是否读过 `%key%`：读过说明这份结果不是唯一来源。
pub(crate) fn key_used_before(lines: &[String], entry_start: usize, idx: usize, key: &str) -> bool {
    lines[entry_start..idx]
        .iter()
        .any(|raw| line_reads_key(raw.trim(), key))
}

/// 一行是否读取 `key`：`%key%` 插值、`key.字段:值`（先读再写）、复合赋值（`key+:值`）。
pub(crate) fn line_reads_key(t: &str, key: &str) -> bool {
    if t.is_empty() {
        return false;
    }
    if var_refs(t)
        .iter()
        .any(|(_, seg)| var_base_name(seg) == Some(key))
    {
        return true;
    }
    if crate::lang::syntax::json_member_write_path(t).is_some_and(|(base, ..)| base == key) {
        return true;
    }
    if crate::lang::syntax::json_member_append_path(t).is_some_and(|(base, ..)| base == key) {
        return true;
    }
    match crate::lang::syntax::lex_assign(t) {
        Some(a) => {
            a.key.trim() == key
                && !matches!(
                    a.op,
                    crate::lang::syntax::AssignOp::Value
                        | crate::lang::syntax::AssignOp::RawText
                        | crate::lang::syntax::AssignOp::New
                )
        }
        None => false,
    }
}

/// `from` 之后的代码里，`%key%` 是否在重新赋值前又被读取：读到说明这份结果确实要复用。
///
/// 复合赋值（`key+:值`）与 `key.字段:值` 都会先读旧值，同样算读取；文本框内容按
/// 原样扫描（里面的 `%key%` 也是插值读取），但其中的 `键:值` 只是文本，不算重新赋值。
pub(crate) fn key_used_after(
    lines: &[String],
    code: &HashSet<usize>,
    from: usize,
    key: &str,
) -> bool {
    key_used_in(lines, code, from, lines.len(), key)
}

/// 同上，但只扫 `from..to`：按词条边界收窄，同名变量在别的词条里互不相干。
pub(crate) fn key_used_in(
    lines: &[String],
    code: &HashSet<usize>,
    from: usize,
    to: usize,
    key: &str,
) -> bool {
    let to = to.min(lines.len());
    for (i, raw) in lines.iter().enumerate().skip(from).take(to.saturating_sub(from)) {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if var_refs(t)
            .iter()
            .any(|(_, seg)| var_base_name(seg) == Some(key))
        {
            return true;
        }
        if !code.contains(&i) {
            continue;
        }
        if crate::lang::syntax::json_member_write_path(t).is_some_and(|(base, ..)| base == key) {
            return true;
        }
        if crate::lang::syntax::json_member_append_path(t).is_some_and(|(base, ..)| base == key) {
            return true;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.key.trim() != key {
            continue;
        }
        match a.op {
            crate::lang::syntax::AssignOp::Value
            | crate::lang::syntax::AssignOp::RawText
            | crate::lang::syntax::AssignOp::New => return false,
            _ => return true,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::runtime::core::model::BuildWarning;

    /// 以固定测试词库名构建并返回预编译警告。
    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        crate::lang::parser::build_dic(
            "测试.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings
    }

    fn has_code(warnings: &[BuildWarning], code: &str) -> bool {
        warnings.iter().any(|w| w.code == code)
    }

    /// 数据块 / 数据字面量里的 `$` 是 JSON 键（如 MongoDB 的 `$set`），不当成未闭合调用。
    #[test]
    fn unclosed_dollar_ignores_json_data() {
        let src = r#"[f]main
体:@{
$set:{"年龄":19}
}
体2:{
"$set":{"年龄":19}
}
体3:{"$set":{"年龄":19}}
体4::{"$set":{"$inc":1}}
"#;
        let w = build(src);
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::UNCLOSED_DOLLAR),
            "{:?}",
            w.iter()
                .map(|x| (x.line, &x.code, &x.text))
                .collect::<Vec<_>>()
        );
        // 真正的漏结尾 $ 仍然要报。
        let bad = build("[f]main\n$世界.提示 %玩家名% \"坏\"\n");
        assert!(has_code(&bad, crate::lang::diagnostic::code::UNCLOSED_DOLLAR));
    }

    /// 上传图片的 image_key 直接作为输出行，不再经过 `像` 中转。
    #[test]
    fn feishu_upload_image_has_no_temp_output_var() {
        let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cloud-pkg")
            });
        let path = cloud_dir.join("飞书机器人/接口/入口.n");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        crate::init();
        let warnings = crate::runtime::dict::runner::check_dic(&path.to_string_lossy(), &text).unwrap();
        let hits: Vec<&BuildWarning> = warnings
            .iter()
            .filter(|w| {
                w.code == crate::lang::diagnostic::code::REDUNDANT_ASSIGN_OUTPUT
                    && w.text.contains("%像%")
            })
            .collect();
        assert!(hits.is_empty(), "{hits:?}");
    }

    /// `$计算` / `$JSON追加` 可用复合赋值简写；右值不是简单值时不提示。
    #[test]
    fn compound_assign_shortcut_suggests() {
        let hits = |src: &str| -> Vec<String> {
            build(src)
                .into_iter()
                .filter(|w| w.code == crate::lang::diagnostic::code::CALC_SHORTCUT)
                .map(|w| w.text)
                .collect()
        };
        let calc = hits(
            "[f]main\nn:0\nn:$计算 %n% - 1$\nn:$计算 %n% * 2$\nn:$计算 %n% / 2$\nn:$计算 %n% + %步%$\n",
        );
        assert_eq!(calc.len(), 4, "{:?}", calc);
        assert!(calc[0].contains("n-:1"), "{}", calc[0]);
        assert!(calc[1].contains("n*:2"), "{}", calc[1]);
        assert!(calc[2].contains("n/:2"), "{}", calc[2]);
        assert!(calc[3].contains("n+:%步%"), "{}", calc[3]);
        let json =
            hits("[函数]入口\n列:[]\n列:$JSON追加文本 %列% %值%$\n列:$JSON追加 %列% %条%$\n");
        assert_eq!(json.len(), 2, "{:?}", json);
        assert!(json[0].contains("列+::%值%"), "{}", json[0]);
        assert!(json[1].contains("列+:%条%"), "{}", json[1]);
        let bracket = hits("[函数]入口\ni:0\n条件循环:%i%<3\n    i:[%i%+1]\n结尾\n");
        assert_eq!(bracket.len(), 1, "{:?}", bracket);
        assert!(bracket[0].contains("i+:1"), "{}", bracket[0]);
        let bracket_var = hits("[f]main\ni:0\n步:1\ni:[%i% + %步%]\n");
        assert_eq!(bracket_var.len(), 1, "{:?}", bracket_var);
        assert!(bracket_var[0].contains("i+:%步%"), "{}", bracket_var[0]);
        // 不是同一变量、操作数不是简单值、或方括号不止一段时不提示。
        assert!(hits("[f]main\ni:0\nj:[%i%+1]\n").is_empty());
        assert!(hits("[f]main\ni:0\ni:[%i%+%步%+1]\n").is_empty());
        assert!(hits("[f]main\ni:0\ni:[%i%+1][x]\n").is_empty());
        assert!(hits("[f]main\nm:0\nn:$计算 %m% + 1$\n").is_empty());
    }

    /// 块展开会折叠 `@{…}` 正文、改写 `结尾`，行号必须仍按原始源码行报出。
    #[test]
    fn compound_assign_shortcut_reports_raw_line_after_block() {
        let src = "[函数]入口\n体:@{\n    a:1\n    b:2\n}\ni:0\ni:[%i%+1]\n";
        let warning = build(src)
            .into_iter()
            .find(|w| w.code == crate::lang::diagnostic::code::CALC_SHORTCUT)
            .expect("应有复合赋值提示");
        assert_eq!(warning.line, 7, "{warning:?}");
    }

    /// `$计算` 运算符固定时推荐 `[...]`；动态运算符、不可等价写法与字符串内调用不提示。
    #[test]
    fn calc_bracket_shortcut_suggests_fixed_ops() {
        let hits = |src: &str| -> Vec<String> {
            build(src)
                .into_iter()
                .filter(|w| w.code == crate::lang::diagnostic::code::CALC_TO_BRACKET)
                .map(|w| w.text)
                .collect()
        };
        let fixed = hits(
            "[f]main\n一:$计算 1 + 2$\n二:$计算 %a% * %b% + 1$\n三:$计算 5%2$\n四:$计算 1 加 2$\n五:$计算 10 除 2 加 3 乘 4$\n六:$计算 按位取反 0$\n七:$计算 %a% 除余 128$\n",
        );
        assert_eq!(fixed.len(), 7, "{fixed:?}");
        assert!(fixed[0].contains("`[1+2]`"), "{}", fixed[0]);
        assert!(fixed[1].contains("`[%a%*%b%+1]`"), "{}", fixed[1]);
        assert!(fixed[2].contains("`[5%2]`"), "{}", fixed[2]);
        assert!(fixed[3].contains("`[1+2]`"), "{}", fixed[3]);
        assert!(fixed[4].contains("`[[[10/2]+3]*4]`"), "{}", fixed[4]);
        assert!(fixed[5].contains("`[按位取反0]`"), "{}", fixed[5]);
        assert!(fixed[6].contains("`[%a%%128]`"), "{}", fixed[6]);

        // 动态运算符（来自 %变量%）、无运算符、无等价方括号写法、取模右侧跟变量（百分号会错配）、
        // `$!` 捕获调用都不提示。
        let skip = "[f]main\n甲:$计算 %a% %op% %b%$\n乙:$计算 %a%$\n丙:$计算 5 整除 2$\n丁:$计算 4 根号$\n戊:$计算 1 四舍五入 1$\n己:$!计算 1 + 1$\n庚:$计算 %a% 除余 %b%$\n提示:\"$计算 1 + 1$\"\n// $计算 1 + 1$\n";
        assert!(hits(skip).is_empty(), "{:?}", hits(skip));
        // 赋值自增已由 NEB0042 提示复合赋值，不重复报 NEB0118。
        assert!(hits("[f]main\nn:0\nn:$计算 %n% + 1$\n").is_empty());
    }

    /// `$...$` 实参里的双引号不含空格时多余：含空格、空引号、特殊字符与 JSON 数据不提示。
    #[test]
    fn redundant_quotes_warns_only_for_spaceless_args() {
        let hits = |src: &str| -> Vec<BuildWarning> {
            build(src)
                .into_iter()
                .filter(|w| w.code == crate::lang::diagnostic::code::REDUNDANT_QUOTES)
                .collect()
        };
        let warn = hits("[f]main\n$输出 \"abc\"$\n$函数 甲:\"值\" 乙:\"x y\"$\n");
        assert_eq!(warn.len(), 2, "{:?}", warn.iter().map(|w| &w.text).collect::<Vec<_>>());
        assert!(warn[0].text.contains("`\"abc\"`"), "{}", warn[0].text);
        assert!(warn[0].text.contains("写 `abc`"), "{}", warn[0].text);
        assert!(warn[1].text.contains("`\"值\"`"), "{}", warn[1].text);
        assert_eq!(warn[0].line, 2);
        assert_eq!(warn[0].column, 5, "列号应指向开引号：{:?}", warn[0]);
        assert_eq!(warn[0].length, 5, "高亮范围应只覆盖 `\"abc\"`：{:?}", warn[0]);
        assert_eq!(warn[1].length, 3, "高亮范围应只覆盖 `\"值\"`：{:?}", warn[1]);

        // 含空格、空引号、引号内特殊字符、原始字面量、JSON 数据都不提示。
        let skip = "[f]main\n甲:\"带 空格\"\n乙:{\"a\":\"b\"}\n$函数 \"a b\" \"\" r\"abc\" \"a$b\" \"a[0]\" \"含\\\"引号\" \"a\\\\b\"$\n@{\n    \"a\":\"b\"\n}\n\"\"\"\n$输出 \"abc\"$\n\"\"\"\n";
        assert!(hits(skip).is_empty(), "{:?}", hits(skip));
    }
}
