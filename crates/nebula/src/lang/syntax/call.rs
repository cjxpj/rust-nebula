
/// 原始字面量：整段必须恰好是一个 `r"..."` / `r'...'`。
///
/// 内容不做 `%变量%` / `$函数$` / `[...]` 求值，也不参与三目拆分。
/// 只还原 `\<定界符>` 与 `\\`，其它反斜杠原样保留（正则 `\d` 不需要改写）。
pub fn parse_raw_literal(text: &str) -> Option<String> {
    let t = text.trim();
    let (content, end) = parse_raw_literal_at(t, 0)?;
    (end == t.len()).then_some(content)
}

/// 从 `start`（指向 `r`）解析原始字面量，返回（内容，结束后的字节下标）。
pub fn parse_raw_literal_at(s: &str, start: usize) -> Option<(String, usize)> {
    if s.as_bytes().get(start) != Some(&b'r') {
        return None;
    }
    let quote = s[start + 1..].chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut i = start + 1 + quote.len_utf8();
    let mut out = String::new();
    while i < s.len() {
        let ch = s[i..].chars().next()?;
        if ch == '\\' {
            if let Some(next) = s[i + 1..].chars().next() {
                if next == quote || next == '\\' {
                    out.push(next);
                    i += 1 + next.len_utf8();
                    continue;
                }
            }
            out.push('\\');
            i += 1;
            continue;
        }
        if ch == quote {
            return Some((out, i + ch.len_utf8()));
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

/// 判断整行是否为一个 $函数 … $ 调用（形如 $执行词库 xxx main$）。
pub fn is_call_line(line: &str) -> bool {
    line.len() > 2 && line.starts_with('$') && line.ends_with('$')
}

/// 解析触发词行首的 [] 前缀。
pub fn parse_trigger_prefix(line: &str) -> (String, String, String, String) {
    if !line.starts_with('[') {
        return (
            String::new(),
            String::new(),
            String::new(),
            line.to_string(),
        );
    }
    let end = match line.find(']') {
        Some(e) => e,
        None => {
            return (
                String::new(),
                String::new(),
                String::new(),
                line.to_string(),
            )
        }
    };
    if end <= 1 {
        return (
            String::new(),
            String::new(),
            String::new(),
            line.to_string(),
        );
    }
    let tag = &line[1..end];
    let rest = &line[end + 1..];

    let (mut category, class) = match tag.split_once(':') {
        Some((b, a)) => (b.to_string(), a.to_string()),
        None => (tag.to_string(), String::new()),
    };
    match category.as_str() {
        "F" | "f" => category = "函数".to_string(),
        "G" | "g" => category = "公开函数".to_string(),
        "L" | "l" => category = "内部".to_string(),
        "@" => category = "装饰器".to_string(),
        _ => {}
    }
    let (name, param) = if matches!(
        category.as_str(),
        "函数"
            | "公开函数"
            // 显式私有函数已移除；保留拆分只为让旧写法被识别并报一条「已移除」错误。
            | "私有函数"
            | "广播函数"
            | "装饰器"
            // `[变量]名`：读取 `%名%` 时执行正文的惰性变量。
            | "变量"
            | "公开变量"
            // `[静态函数]` 已移除；保留拆分只为让旧写法被识别并报一条「已移除」错误。
            | "静态函数"
            | "类型函数"
            | "公开类型函数"
            | "测试"
            | "JSON"
            | "公开JSON"
    ) {
        split_param_suffix(rest)
    } else {
        (rest.to_string(), String::new())
    };
    (category, class, param, name)
}

/// 找到函数头尾部 `=> 类型` 标注里 `=>` 的字节区间。
///
/// 只认顶层（引号、圆括号、方括号、花括号之外）的 `=>`：参数默认值里的
/// `=>`、`>=` 与单个 `=` 都不会被当成返回类型标注。
pub(super) fn find_return_annotation(s: &str) -> Option<(usize, usize)> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if let Some(q) = quote {
            if c == '\\' {
                it.next();
                continue;
            }
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' | '（' | '【' | '｛' => depth += 1,
            ')' | ']' | '}' | '）' | '】' | '｝' => depth -= 1,
            '=' if depth == 0 => {
                if let Some((_, '>')) = it.peek() {
                    return Some((i, i + 2));
                }
            }
            _ => {}
        }
    }
    None
}

/// 拆分函数头尾部的返回类型标注 `=> 类型`。
///
/// 返回（去掉标注的函数头, 类型原文）。没有标注时类型为 `None`；
/// `=>` 后为空时返回 `Some("")`，由调用方报「缺少返回类型」。
pub fn split_return_annotation(line: &str) -> (String, Option<String>) {
    let trimmed = line.trim_end();
    match find_return_annotation(trimmed) {
        Some((i, j)) => {
            let head = trimmed[..i].trim_end();
            let ty = trimmed[j..].trim();
            (head.to_string(), Some(ty.to_string()))
        }
        None => (trimmed.to_string(), None),
    }
}

/// 拆分函数名尾部的泛型声明：`取首<T, U>` → (`取首`, [`T`, `U`])。
///
/// 只有完整闭合、每项都是合法类型变量时才拆；否则原样返回，保持旧名称语义。
pub fn split_type_params(name: &str) -> (String, Vec<String>) {
    let t = name.trim_end();
    let Some(head) = t.strip_suffix('>') else {
        return (name.to_string(), Vec::new());
    };
    let Some(open) = head.rfind('<') else {
        return (name.to_string(), Vec::new());
    };
    let base = head[..open].trim_end();
    if base.is_empty() {
        return (name.to_string(), Vec::new());
    }
    let mut vars: Vec<String> = Vec::new();
    for part in head[open + 1..].split(',') {
        let p = part.trim();
        if !crate::lang::types::valid_type_var(p) {
            return (name.to_string(), Vec::new());
        }
        if !vars.iter().any(|v| v == p) {
            vars.push(p.to_string());
        }
    }
    if vars.is_empty() {
        return (name.to_string(), Vec::new());
    }
    (base.to_string(), vars)
}

/// 拆出函数头里的名称与参数：名称是第一个词，其余空格分隔的词是参数。
///
/// 参数列表不用括号；`名称(参数)` 会被当成名称的一部分。
pub(crate) fn split_param_suffix(rest: &str) -> (String, String) {
    let (rest_clean, _) = split_return_annotation(rest);
    let body = rest_clean.trim_start();
    // 泛型声明可以带空格：`名称<T, U> 参数`。只在 `<` 属于名称时整体并入名称。
    if let Some(open) = body.find('<') {
        if !body[..open].contains(char::is_whitespace) {
            if let Some(close) = body[open + 1..].find('>') {
                let end = open + 1 + close + 1;
                return (
                    body[..end].trim_end().to_string(),
                    body[end..].trim().to_string(),
                );
            }
        }
    }
    let mut parts = body.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("").trim_end();
    let param = parts.next().unwrap_or("").trim();
    (name.to_string(), param.to_string())
}
