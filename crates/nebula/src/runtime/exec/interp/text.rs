use super::*;

pub(crate) struct FuncSeg {
    pub(super) is_func: bool,
    pub(super) text: String,
    pub(super) args: Vec<String>,
    pub(super) start: usize,
}

/// 原始字面量在实参里的私有前缀：切分后仍能区分“不要再求值”的参数。
pub(super) const RAW_ARG_MARK: &str = "\u{1}r\u{1}";

/// 实参是否带原始字面量标记；`@r"..."` 这类前缀也整体按字面量返回。
pub(crate) fn raw_arg_text(text: &str) -> Option<String> {
    if let Some(raw) = text.strip_prefix(RAW_ARG_MARK) {
        return Some(raw.to_string());
    }
    let pos = text.find(RAW_ARG_MARK)?;
    let mut out = String::with_capacity(text.len() - RAW_ARG_MARK.len());
    out.push_str(&text[..pos]);
    out.push_str(&text[pos + RAW_ARG_MARK.len()..]);
    Some(out)
}

pub(super) fn find_unescaped(s: &str, sub: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut from = start;
    loop {
        let idx = s[from..].find(sub)? + from;
        let mut bs = 0;
        let mut j = idx;
        while j > 0 && bytes[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs % 2 == 0 {
            return Some(idx);
        }
        from = idx + sub.len();
    }
}

/// 是否处于实参值的起点：串首、空白之后、`(` 之后、`名=` 之后（用于识别引号实参）。
pub(super) fn arg_value_start_at(s: &str, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    matches!(s.as_bytes()[i - 1], b' ' | b'\t' | b'(' | b'=')
}

/// 缓冲内容是否停在具名实参的空值起点（`名=`）。
pub(super) fn named_value_start(cur: &str) -> bool {
    match cur.rsplit_once('=') {
        Some((key, value)) if value.is_empty() => {
            !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// 未转义结束引号的位置：其后为空白、`)` 或结尾。
pub(super) fn quote_end_at(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut j = open + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => {
                let next = b.get(j + 1).copied();
                if next.is_none()
                    || next == Some(b' ')
                    || next == Some(b'\t')
                    || next == Some(b')')
                    || next == Some(b'$')
                {
                    return Some(j);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// 从 `open`（指向 `$`）起找调用的结束 `$`；跳过转义、`[...]`、引号与原始字面量。
/// 实参不支持嵌套调用：遇到未转义的 `$` 即视为本次调用结束。
pub(crate) fn find_call_close(s: &str, open: usize) -> Option<usize> {
    if s.as_bytes().get(open) != Some(&b'$') {
        return None;
    }
    let b = s.as_bytes();
    let mut j = open + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'[' => {
                if let Some(end) = find_bracket_end(s, j) {
                    j = end;
                } else {
                    j += 1;
                }
            }
            b'"' if arg_value_start_at(s, j) => {
                if let Some(end) = quote_end_at(s, j) {
                    j = end + 1;
                } else {
                    j += 1;
                }
            }
            b'r' => {
                if let Some((_, end)) = crate::lang::syntax::parse_raw_literal_at(s, j) {
                    j = end;
                } else {
                    j += 1;
                }
            }
            b'$' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// 在 $...$ 内部按空格切分，支持转义、引号与方括号。
pub fn split_with_escape(s: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut b = String::new();
    let mut in_quote = false;
    let mut i = 0usize;
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        let raw_here = b.is_empty() || named_value_start(&b) || b.ends_with('@');
        if raw_here {
            if let Some((content, end)) = crate::lang::syntax::parse_raw_literal_at(s, i) {
                b.push_str(RAW_ARG_MARK);
                b.push_str(&content);
                i = end;
                continue;
            }
        }
        match ch {
            '\\' => {
                i += 1;
                match s[i..].chars().next() {
                    Some('\\') => {
                        b.push('\\');
                        i += 1;
                    }
                    Some('$') => {
                        b.push('$');
                        i += 1;
                    }
                    Some('"') => {
                        b.push('"');
                        i += 1;
                    }
                    Some('(') => {
                        b.push('(');
                        i += 1;
                    }
                    Some(')') => {
                        b.push(')');
                        i += 1;
                    }
                    Some('n') if in_quote => {
                        b.push('\n');
                        i += 1;
                    }
                    Some(other) => {
                        b.push('\\');
                        b.push(other);
                        i += other.len_utf8();
                    }
                    None => b.push('\\'),
                }
            }
            '"' => {
                if in_quote {
                    let next = s[i + 1..].chars().next();
                    if next.is_none()
                        || next == Some(' ')
                        || next == Some('\t')
                        || next == Some(')')
                        || next == Some('$')
                    {
                        in_quote = false;
                    } else {
                        b.push('"');
                    }
                } else if (b.is_empty() || named_value_start(&b)) && quote_end_at(s, i).is_some() {
                    in_quote = true;
                } else {
                    b.push('"');
                }
                i += 1;
            }
            '[' if s[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| c == '$' || is_call_char(c)) =>
            {
                if let Some(end) = find_bracket_end(s, i) {
                    b.push_str(&s[i..end]);
                    i = end;
                } else {
                    b.push_str(&s[i..]);
                    i = s.len();
                }
            }
            ' ' if !in_quote => {
                if !b.is_empty() {
                    args.push(std::mem::take(&mut b));
                }
                i += 1;
            }
            other => {
                b.push(other);
                i += other.len_utf8();
            }
        }
    }
    if !b.is_empty() {
        args.push(b);
    }
    args
}

/// 普通实参文本求值：先 `[...]` 算术，再 `%变量%` 插值。
pub(super) fn eval_arg_text(ctx: &ExecCtx, text: &str) -> Value {
    if let Some(raw) = raw_arg_text(text) {
        return Value::Str(raw);
    }
    // 纯 `%变量%` 实参：保留 List / Map / Func / 类实例等结构化值，避免文本化后再解析导致
    // 含空格 / 引号 / 方括号的值被切碎或整行退化。标量仍保持原有文本语义。
    if text.starts_with('%') && text.ends_with('%') && text.len() > 2 {
        let name = &text[1..text.len() - 1];
        if crate::runtime::core::value::is_plain_render_name(name) {
            if let Some(
                v @ (Value::List(_)
                | Value::Tuple(_)
                | Value::Map(_)
                | Value::Func(_)
                | Value::Bytes(_)
                | Value::Class(_)
                | Value::Ptr(_)
                | Value::Task(_)),
            ) = ctx.val.get(name)
            {
                return v.clone();
            }
        }
    }
    if !text.contains('[') && !text.contains('%') {
        return Value::Str(text.to_string());
    }
    let expanded = if text.contains('[') {
        expand_brackets(ctx, text)
    } else {
        text.to_string()
    };
    let counted = count::run_count_text(&ctx.val, &Value::Str(expanded), None);
    val_text(&ctx.val.scope, Some(&ctx.val.root()), &counted)
}

/// s[i] 是否被反斜杠转义（前置连续反斜杠为奇数）。
pub(super) fn is_escaped_at(s: &str, i: usize) -> bool {
    let b = s.as_bytes();
    let mut n = 0usize;
    let mut j = i;
    while j > 0 && b[j - 1] == b'\\' {
        n += 1;
        j -= 1;
    }
    n % 2 == 1
}

/// [ 后面首字符是否像函数名（非数字、非空白、非运算符）。
pub(super) fn is_call_char(c: char) -> bool {
    !c.is_ascii_digit() && !c.is_whitespace() && !"+-*/%()[]!<>=&|^~?:,;.$\\".contains(c)
}

/// 从 i（指向 [）起找配对的 ]，返回其后的字节下标。
pub(super) fn find_bracket_end(s: &str, i: usize) -> Option<usize> {
    let b = s.as_bytes();
    if i >= b.len() || b[i] != b'[' {
        return None;
    }
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        if b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == b'r' {
            if let Some((_, end)) = crate::lang::syntax::parse_raw_literal_at(s, j) {
                j = end;
                continue;
            }
        }
        if b[j] == b'[' {
            depth += 1;
        } else if b[j] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(j + 1);
            }
        }
        j += 1;
    }
    None
}

/// 顶层（不在字符串/括号内）的 `??` 位置。
pub(super) fn top_level_coalesce(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut depth = 0i32;
    while i + 1 < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => depth -= 1,
            b'?' if b[i + 1] == b'?' && depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// `%变量%` 形式且不含嵌套百分号时返回变量名。
pub(super) fn lone_percent_var(s: &str) -> Option<&str> {
    let t = s.trim();
    let name = t.strip_prefix('%')?.strip_suffix('%')?;
    if name.is_empty() || name.contains('%') {
        None
    } else {
        Some(name)
    }
}

/// 方括号内的 `??`：左侧是单个 `%变量%` 时才走这里，以保留 Null 与空文本的区别。
pub(super) fn eval_bracket_coalesce(ctx: &ExecCtx, inner: &str) -> Option<String> {
    let at = top_level_coalesce(inner)?;
    let left = inner[..at].trim();
    let right = inner[at + 2..].trim();
    if lone_percent_var(left).is_none() || right.is_empty() {
        return None;
    }
    let value = crate::runtime::render::template::dic_val_text(&ctx.val, &Value::Str(left.to_string()));
    let missing = matches!(&value, Value::Str(s) if s == left);
    if matches!(value, Value::Null) || missing {
        return Some(eval_bracket_expr(ctx, right));
    }
    Some(any_to_string(&value))
}

/// 求值一个 [...] 段：按算术表达式求值（不再执行内部的 `$...$`）。
pub(super) fn eval_bracket_expr(ctx: &ExecCtx, inner: &str) -> String {
    if let Some(v) = eval_bracket_coalesce(ctx, inner) {
        return v;
    }
    let expr = format!("[{}]", inner);
    let v = any_to_string(&count_text(ctx, &expr));
    if v == expr {
        // 求值器原样返回说明不是合法表达式（`[^=]` / `[1+]` 这类正则字符类会被误判成算术）：
        // 保留原方括号，不能只留里面的内容。
        expr
    } else {
        v
    }
}

/// 把文本里的 [...] 段替换为求值结果（只处理“含 $ / 安全算术”的段）。
pub(super) fn expand_brackets(ctx: &ExecCtx, text: &str) -> String {
    if !text.contains('[') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut i = 0usize;
    while i < text.len() {
        // `\[` / `\]` 是字面方括号的转义：原样保留、不参与求值，
        // 由输出文本 / 赋值文本阶段还原成 `[` / `]`（`$...$` 实参里的反斜杠保持不动，正则安全）。
        if text.as_bytes()[i] == b'\\' {
            if let Some(&next) = text.as_bytes().get(i + 1) {
                if next == b'[' || next == b']' {
                    out.push('\\');
                    out.push(next as char);
                    i += 2;
                    continue;
                }
            }
        }
        if text.as_bytes()[i] == b'$' && !is_escaped_at(text, i) {
            if let Some(close) = find_call_close(text, i) {
                out.push_str(&text[i..=close]);
                i = close + 1;
                continue;
            }
        }
        if text.as_bytes()[i] == b'[' {
            if let Some(end) = find_bracket_end(text, i) {
                let inner = &text[i + 1..end - 1];
                if should_eval_bracket(inner) {
                    out.push_str(&eval_bracket_expr(ctx, inner));
                } else {
                    out.push_str(&text[i..end]);
                }
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 一个 [...] 段是否值得求值：只接受算术 / 字符串表达式（`$...$` 不能嵌套在方括号里）。
pub(super) fn should_eval_bracket(inner: &str) -> bool {
    crate::runtime::num::count::is_string_or_arith_expr(inner)
}

/// 把文本切成「普通文本段 + $...$ 调用段」。
pub(super) fn parse_func_segments(s: &str) -> Vec<FuncSeg> {
    if !s.contains('$') {
        return vec![FuncSeg {
            is_func: false,
            text: s.to_string(),
            args: Vec::new(),
            start: 0,
        }];
    }
    let mut segs = Vec::new();
    let mut start = 0usize;
    loop {
        let Some(open) = find_unescaped(s, "$", start) else {
            break;
        };
        let Some(close) = find_call_close(s, open) else {
            break;
        };
        if open > start {
            segs.push(FuncSeg {
                is_func: false,
                text: s[start..open].to_string(),
                args: Vec::new(),
                start,
            });
        }
        segs.push(FuncSeg {
            is_func: true,
            text: String::new(),
            args: split_with_escape(&s[open + 1..close]),
            start,
        });
        start = close + 1;
    }
    if start < s.len() {
        segs.push(FuncSeg {
            is_func: false,
            text: s[start..].to_string(),
            args: Vec::new(),
            start,
        });
    }
    segs
}

/// 返回文本中每个 $...$ 函数段内层的字节区间 (start, end)（不含两侧 $）。
pub(crate) fn func_spans(s: &str) -> Vec<(usize, usize)> {
    for i in 0..s.len() {
        if s.as_bytes()[i] == b'[' {
            if let Some(end) = find_bracket_end(s, i) {
                if s[i + 1..end - 1].contains('$') {
                    return Vec::new();
                }
            }
        }
    }
    let mut spans = Vec::new();
    let mut start = 0usize;
    loop {
        let Some(open) = find_unescaped(s, "$", start) else {
            break;
        };
        let Some(close) = find_call_close(s, open) else {
            break;
        };
        spans.push((open + 1, close));
        start = close + 1;
    }
    spans
}

pub(super) const FUNC_SEG_CACHE_CAP: usize = 4096;

pub(super) fn func_seg_cache() -> &'static Mutex<HashMap<String, Arc<Vec<FuncSeg>>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Vec<FuncSeg>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 若整段文本恰好是一个 $...$ 调用，返回其按原有规则切分好的参数（含函数名）。
pub(crate) fn whole_call_args(text: &str) -> Option<Vec<String>> {
    if !text.starts_with('$') || !text.ends_with('$') {
        return None;
    }
    let segs = parse_func_segments(text);
    if segs.len() == 1 && segs[0].is_func {
        Some(segs[0].args.clone())
    } else {
        None
    }
}

/// 为整段调用的每个实参（不含函数名）预计算「单个 %变量%」的静态槽 ID。
pub(crate) fn call_arg_slots(args: &Args) -> Vec<Option<u32>> {
    args.list
        .iter()
        .skip(1)
        .map(|v| match v {
            Value::Str(s) => s
                .strip_prefix('%')
                .and_then(|x| x.strip_suffix('%'))
                .filter(|inner| {
                    !inner.is_empty()
                        && !inner.starts_with('&')
                        && !inner.contains('\\')
                        && crate::runtime::core::value::is_plain_render_name(inner)
                })
                .map(crate::runtime::core::value::intern),
            _ => None,
        })
        .collect()
}

/// 带缓存的 $...$ 分段：同一调用文本在循环中反复执行时只切分一次。
pub(super) fn parse_func_segments_cached(s: &str) -> Arc<Vec<FuncSeg>> {
    if let Some(v) = func_seg_cache().lock().unwrap().get(s) {
        return v.clone();
    }
    let segs = Arc::new(parse_func_segments(s));
    let mut c = func_seg_cache().lock().unwrap();
    if c.len() < FUNC_SEG_CACHE_CAP {
        c.insert(s.to_string(), segs.clone());
    }
    segs
}

pub(crate) fn build_func_str<F1, F2>(s: &str, mut process: F1, mut process2: F2) -> String
where
    F1: FnMut(&[String]) -> (String, bool),
    F2: FnMut(&str) -> (String, bool),
{
    if !s.contains('$') {
        let (out, _) = process2(s);
        return out;
    }
    let segs = parse_func_segments_cached(s);
    let mut result = String::new();
    for (i, seg) in segs.iter().enumerate() {
        if !seg.is_func {
            let (out, stop) = process2(&seg.text);
            if stop {
                if i == segs.len() - 1 {
                    result.push_str(&out);
                } else {
                    let (tail, _) = process2(&s[seg.start..]);
                    result.push_str(&tail);
                }
                return result;
            }
            result.push_str(&out);
            continue;
        }
        let (inn, stop) = process(&seg.args);
        if stop {
            if i == segs.len() - 1 {
                return result;
            }
            let (tail, _) = process2(&s[seg.start..]);
            result.push_str(&tail);
            return result;
        }
        result.push_str(&inn);
    }
    result
}

/// 文本里是否完全没有求值段（%变量% / $...$ / [...]）。
#[inline]
pub(super) fn is_plain_text(s: &str) -> bool {
    !s.contains('$') && !s.contains('%') && !s.contains('[')
}
