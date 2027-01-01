use super::*;

/// 变量静态类型预测：`names` 是识别到的变量名，`types` 只放能确定类型的变量。
#[derive(Default)]
pub(super) struct VarTypes {
    pub(super) names: HashSet<String>,
    pub(super) types: HashMap<String, String>,
}

/// 静态预测当前文档里的变量类型。只做保守推断：赋值字面量、类型标注、函数参数、
/// 循环 / 错误绑定、已知返回类型；其余变量只登记名字，悬停时显示「任意」。
pub(super) fn infer_variables(text: &str) -> VarTypes {
    let mut names: HashSet<String> = HashSet::new();
    let mut declared: HashMap<String, String> = HashMap::new();
    let mut values: Vec<(String, String)> = Vec::new();
    let mut returns: HashMap<String, String> = HashMap::new();

    // 函数头：参数类型 + 返回类型（供 `$函数$` 返回值推断）。
    for raw in text.lines() {
        let t = raw.trim();
        if !t.starts_with('[') {
            continue;
        }
        let (head_text, ret) = crate::lang::syntax::split_return_annotation(t);
        let Some(head) = crate::lang::syntax::parse_entry_head(&head_text) else {
            continue;
        };
        if !matches!(
            head.category.as_str(),
            "函数" | "公开函数" | "广播函数" | "静态函数" | "类型函数" | "公开类型函数"
        ) {
            continue;
        }
        if !head.class.is_empty() {
            // 类型函数里 `本值` 是正在构造的实例；实例方法里类名指向当前对象。
            if matches!(head.category.as_str(), "类型函数" | "公开类型函数") {
                names.insert("本值".to_string());
                merge_declared(&mut declared, "本值", &head.class);
            } else {
                names.insert(head.class.clone());
                merge_declared(&mut declared, &head.class, "面对象");
            }
        }
        let spec = crate::runtime::core::inputs::parse_param_spec(&head.param);
        for p in spec.names {
            names.insert(p.name.clone());
            if let Some(ty) = p.ty {
                merge_declared(&mut declared, &p.name, &ty);
            }
        }
        if let Some(rest) = spec.rest {
            names.insert(rest.name.clone());
            if let Some(ty) = rest.ty {
                merge_declared(&mut declared, &rest.name, &ty);
            }
        }
        if head.category != "广播函数" {
            if let Some(ret) = ret.filter(|r| !r.trim().is_empty()) {
                for alias in head.name.split('|') {
                    let alias = alias.trim();
                    if !alias.is_empty() {
                        returns.insert(alias.to_string(), ret.trim().to_string());
                    }
                }
            }
        }
    }

    // 正文：赋值、循环 / 遍历 / 错误绑定。
    let mut in_text = false;
    // 原样 JSON 块（`变量:{` / `变量:[`）：正文是 JSON 原文，不登记变量。
    let mut json_depth: Option<i32> = None;
    for raw in text.lines() {
        let t = raw.trim();
        if let Some(depth) = json_depth.as_mut() {
            if t.ends_with('{') || t.ends_with('[') {
                *depth += 1;
            }
            if matches!(t, "}" | "]" | "}," | "],") {
                *depth -= 1;
            }
            let closed = *depth <= 0;
            if closed {
                json_depth = None;
            }
            continue;
        }
        if toggle_text_box(t, &mut in_text) {
            continue;
        }
        if in_text || t.is_empty() || t.starts_with("//") || t.starts_with('[') {
            continue;
        }
        // 网页词库里的 CSS / JS 行：不当作词库赋值。
        if t.ends_with(';') || t.contains("://") {
            continue;
        }
        let body = t.strip_prefix("let ").unwrap_or(t);
        if let Some(rest) = body.strip_prefix("循环:") {
            let name = rest.split('=').next().unwrap_or("").trim();
            add_binding(&mut names, &mut declared, name, "数值");
            continue;
        }
        if let Some(rest) = body.strip_prefix("遍历:") {
            let head = rest.split('=').next().unwrap_or("");
            for seg in head.split(',') {
                add_binding(&mut names, &mut declared, seg.trim(), "任意");
            }
            continue;
        }
        if let Some(rest) = body.strip_prefix("try=") {
            let name = rest.split(':').next().unwrap_or("").trim();
            add_binding(&mut names, &mut declared, name, "错误");
            continue;
        }
        if let Some(rest) = body.strip_prefix("回滚") {
            let name = rest.trim_start().split(':').next().unwrap_or("").trim();
            add_binding(&mut names, &mut declared, name, "错误");
            continue;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        // 网页词库里的 CSS 选择器行（`a:hover {`）：不当作词库赋值。
        if t.ends_with('{') && a.value.trim() != "{" {
            continue;
        }
        // 原样 JSON 块开启：`变量:{` / `变量:[`，正文直到配对的 `}` / `]`。
        if a.op == crate::lang::syntax::AssignOp::Value
            && !a.key.contains('.')
            && !a.key.contains(',')
            && valid_identifier(a.key.trim())
            && matches!(a.value.trim(), "{" | "[")
        {
            let name = a.key.trim();
            let ty = if a.value.trim() == "{" { "对象" } else { "列表" };
            names.insert(name.to_string());
            merge_declared(&mut declared, name, ty);
            json_depth = Some(1);
            continue;
        }
        if is_reserved_var(&a.key) {
            continue;
        }
        // `[JSON]` 正文的字段声明不是变量赋值。
        if a.value.trim_start().starts_with('=') {
            continue;
        }
        let multi = a.key.contains(',');
        for key in a.key.split(',') {
            let key = key.trim();
            if !valid_identifier(key) {
                continue;
            }
            names.insert(key.to_string());
            if let Some(ty) = a.ty.as_deref() {
                // 类型标注即新的绑定声明：后声明的同名绑定覆盖先前类型（阴影 / 任意解除约束）。
                declared.insert(key.to_string(), normalize_display_type(ty));
                continue;
            }
            if multi {
                continue;
            }
            match a.op {
                crate::lang::syntax::AssignOp::New => merge_declared(&mut declared, key, "面对象"),
                crate::lang::syntax::AssignOp::RawText | crate::lang::syntax::AssignOp::IncRawText => {
                    merge_declared(&mut declared, key, "文本");
                }
                crate::lang::syntax::AssignOp::Value => {
                    values.push((key.to_string(), a.value.trim().to_string()));
                }
                _ => {}
            }
        }
    }

    // 固定点推断：`a:1` / `b:%a%` 这类链式引用需要多轮才能拿到类型。
    let annotated: HashSet<String> = declared.keys().cloned().collect();
    let mut resolved = declared;
    for _ in 0..8 {
        let mut changed = false;
        for (name, value) in &values {
            if annotated.contains(name) {
                continue;
            }
            let inferred = infer_value_type(value, &resolved, &returns);
            match resolved.get(name) {
                None => {
                    if let Some(ty) = inferred {
                        resolved.insert(name.clone(), ty);
                        changed = true;
                    }
                }
                Some(old) if old == "任意" => {}
                Some(old) => match inferred {
                    // 推断不出的赋值（未知来源）保留已知类型，不让一条未知赋值把类型降级。
                    None => {}
                    Some(ty) if &ty == old => {}
                    _ => {
                        resolved.insert(name.clone(), "任意".to_string());
                        changed = true;
                    }
                },
            }
        }
        if !changed {
            break;
        }
    }

    VarTypes {
        names,
        types: resolved,
    }
}

/// 合并类型标注：同名标注冲突时退化为「任意」，避免给出错误结论。
pub(super) fn merge_declared(map: &mut HashMap<String, String>, name: &str, ty: &str) {
    let raw = ty.trim();
    if name.is_empty() || raw.is_empty() {
        return;
    }
    let ty = normalize_display_type(raw);
    match map.get(name) {
        None => {
            map.insert(name.to_string(), ty);
        }
        Some(old) if *old == ty => {}
        Some(_) => {
            map.insert(name.to_string(), "任意".to_string());
        }
    }
}

/// 悬停显示用的类型名：数值别名的英文写法归一成 `数值`，其余保留原标注文本。
pub(super) fn normalize_display_type(raw: &str) -> String {
    let raw = raw.trim();
    match crate::lang::types::parse_type(raw) {
        Ok(crate::lang::types::Type::Number) => "数值".to_string(),
        Ok(crate::lang::types::Type::Integer) => "整数".to_string(),
        _ => raw.to_string(),
    }
}

pub(super) fn add_binding(
    names: &mut HashSet<String>,
    declared: &mut HashMap<String, String>,
    name: &str,
    ty: &str,
) {
    if valid_identifier(name) {
        names.insert(name.to_string());
        merge_declared(declared, name, ty);
    }
}

pub(super) fn is_reserved_var(name: &str) -> bool {
    matches!(
        name,
        "如果" | "否则如果" | "匹配" | "条件循环" | "循环" | "遍历" | "finally"
    )
}

/// 单行文本框开关：返回 true 表示本行属于文本框（不参与类型预测）。
pub(super) fn toggle_text_box(line: &str, in_text: &mut bool) -> bool {
    for quote in ["\"\"\"", "'''"] {
        let Some(rest) = line.strip_prefix(quote) else {
            continue;
        };
        if rest.ends_with(quote) && rest.len() >= quote.len() {
            return true;
        }
        *in_text = !*in_text;
        return true;
    }
    false
}

/// 从赋值右值预测类型；推断不出返回 None（最终显示「任意」）。
pub(super) fn infer_value_type(
    expr: &str,
    known: &HashMap<String, String>,
    returns: &HashMap<String, String>,
) -> Option<String> {
    let e = expr.trim();
    if e.is_empty() || e == "?" {
        return None;
    }
    if let Some(inner) = e.strip_prefix('$').and_then(|s| s.strip_suffix('$')) {
        let head = inner.split_whitespace().next().unwrap_or("");
        if head == "new" {
            return Some("面对象".to_string());
        }
        match head {
            "创建JSON" => return Some("对象".to_string()),
            "创建函数" => return Some("函数".to_string()),
            "创建任务" | "创建定时任务" => return Some("任务".to_string()),
            "创建错误" => return Some("错误".to_string()),
            _ => {}
        }
        if let Some((recv, method)) = head.split_once('.') {
            let recv_ty = known.get(recv)?;
            let ty = match (recv_ty.as_str(), method) {
                ("文本", "长度") => "数值",
                ("列表", "数量") | ("列表", "长度") | ("对象", "长度") => "数值",
                ("对象", "键列表") | ("对象", "键") => "列表",
                ("文本" | "字节", "转PNG" | "转JPG" | "转JPEG" | "转ICO") => "字节",
                ("文本", "大写" | "小写" | "取") => "文本",
                _ => return None,
            };
            return Some(ty.to_string());
        }
        if let Some(ret) = returns.get(head) {
            return Some(ret.clone());
        }
        // 内置函数 `=> 返回类型` 元数据：本文件未声明同名函数时按声明返回类型预测。
        if let Some(ret) = crate::builtins::find_meta(head).and_then(|m| m.ret) {
            return Some(normalize_display_type(ret));
        }
        return None;
    }
    if e == "true" || e == "false" {
        return Some("布尔".to_string());
    }
    if is_integer_literal(e) || is_float_literal(e) {
        return Some("数值".to_string());
    }
    if (e.starts_with('"') && e.ends_with('"') && e.len() >= 2)
        || (e.starts_with('\'') && e.ends_with('\'') && e.len() >= 2)
    {
        return Some("文本".to_string());
    }
    if e.starts_with("new ") {
        return Some("面对象".to_string());
    }
    if let Some(inner) = e.strip_prefix('%').and_then(|s| s.strip_suffix('%')) {
        let mut name = inner.trim();
        if let Some(pos) = name.rfind('@') {
            name = &name[pos + 1..];
        }
        name = name.trim_start_matches('!').trim();
        let root = name.split('.').next().unwrap_or(name).trim();
        // `%变量.字段%` 的字段类型未知：不能把根变量的类型当成字段类型。
        if root.len() != name.len() {
            return None;
        }
        return known.get(root).cloned();
    }
    if e.starts_with('[') && e.ends_with(']') {
        return Some("列表".to_string());
    }
    if (e.starts_with('{') && e.ends_with('}')) || e.starts_with('@') {
        return Some("对象".to_string());
    }
    // 动态语言里裸值默认按文本存：`a:abc` 就是文本。
    Some("文本".to_string())
}

pub(super) fn is_integer_literal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

pub(super) fn is_float_literal(s: &str) -> bool {
    (s.contains('.') || s.contains('e') || s.contains('E')) && s.parse::<f64>().is_ok()
}

/// 光标是否明确落在变量位置：`%变量%`、赋值目标、`$变量.方法$` 的接收者。
pub(super) fn is_variable_position(
    line: &str,
    start: usize,
    end: usize,
    token: &str,
    vars: &VarTypes,
) -> bool {
    let chars: Vec<char> = line.chars().collect();
    if let Some((open, close)) = percent_span_at(&chars, start) {
        let inner: String = chars[open + 1..close].iter().collect();
        if percent_root(&inner) == token {
            return true;
        }
    }
    if is_assign_target(&chars, start, end, token) {
        return true;
    }
    if chars.get(end) == Some(&'.') && vars.names.contains(token) {
        let before: String = chars[..start].iter().collect();
        if before.trim_end().ends_with('$') {
            return true;
        }
    }
    false
}

pub(super) fn variable_doc(vars: &VarTypes, name: &str) -> String {
    let ty = vars.types.get(name).map(String::as_str).unwrap_or("任意");
    format!("**变量 `{name}`**\n\n类型：{ty}")
}

/// 成对的 `%...%` 区间（按出现顺序两两配对，避免把两个插值之间的文本当成变量）。
pub(super) fn percent_span_at(chars: &[char], idx: usize) -> Option<(usize, usize)> {
    let mut open: Option<usize> = None;
    for (i, &c) in chars.iter().enumerate() {
        if c != '%' {
            continue;
        }
        match open {
            None => open = Some(i),
            Some(o) => {
                if idx > o && idx < i {
                    return Some((o, i));
                }
                open = None;
            }
        }
    }
    None
}

/// `%变量.键%` / `%TYPE@变量%` / `%!变量%` 归一化成根变量名。
pub(super) fn percent_root(inner: &str) -> &str {
    let mut name = inner.trim();
    if let Some(pos) = name.rfind('@') {
        name = &name[pos + 1..];
    }
    name = name.trim_start_matches('!');
    name.split('.').next().unwrap_or(name).trim()
}

/// 赋值目标：`名:值` / `let 名=类型:值` 里的 `名`。
pub(super) fn is_assign_target(chars: &[char], start: usize, end: usize, token: &str) -> bool {
    if is_reserved_var(token) {
        return false;
    }
    let mut j = end;
    while j < chars.len() && chars[j] == ' ' {
        j += 1;
    }
    if chars.get(j) != Some(&':') || matches!(chars.get(j + 1), Some(&':') | Some(&'=')) {
        return false;
    }
    let prefix: String = chars[..start].iter().collect();
    let p = prefix.trim();
    if p.is_empty() {
        return true;
    }
    ["let ", "const "].iter().any(|kw| {
        p.strip_prefix(kw)
            .map(|rest| {
                let rest = rest.trim();
                rest.ends_with('=') && rest.len() > 1
            })
            .unwrap_or(false)
    })
}

pub(super) fn collect_variables(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let t = line.trim_start();
        for kw in ["let ", "const "] {
            if let Some(rest) = t.strip_prefix(kw) {
                let name = rest.split([':', ' ', '=']).next().unwrap_or("").trim();
                if !name.is_empty() && name.chars().all(is_word_char) {
                    out.insert(name.to_string());
                }
            }
        }
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '%' {
                if let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '%') {
                    let token: String = chars[i + 1..end].iter().collect();
                    if !token.is_empty() && token.chars().all(is_word_char) {
                        out.insert(token);
                    }
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 可作为新标识符的文本：不能为空、不能以数字开头、只含字母/数字/下划线（含中文）。
pub(super) fn valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if !c.is_numeric() && is_word_char(c) => chars.all(is_word_char),
        _ => false,
    }
}

/// 在单行里按词边界查找 token 的所有出现位置（字符下标）。
pub(super) fn word_occurrences(line: &str, token: &[char]) -> Vec<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    if token.is_empty() || chars.len() < token.len() {
        return out;
    }
    let mut i = 0;
    while i + token.len() <= chars.len() {
        let boundary_start = i == 0 || !is_word_char(chars[i - 1]);
        let boundary_end = i + token.len() == chars.len() || !is_word_char(chars[i + token.len()]);
        if boundary_start && boundary_end && chars[i..i + token.len()] == *token {
            out.push((i, i + token.len()));
            i += token.len();
        } else {
            i += 1;
        }
    }
    out
}

/// 光标所在的 `$...$` 区间：返回 `$` 之后的起点与结束 `$` 的下标。
pub(super) fn dollar_span(line: &str, char_idx: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let i = char_idx.min(chars.len());
    let open = (0..i).rev().find(|&j| chars[j] == '$')?;
    let close = (i..chars.len()).find(|&j| chars[j] == '$')?;
    if close <= open + 1 {
        return None;
    }
    Some((open + 1, close))
}

pub(super) fn word_prefix(line: &str, char_idx: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    let i = char_idx.min(chars.len());
    let mut start = i;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    chars[start..i].iter().collect()
}

pub(super) fn token_bounds(line: &str, char_idx: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut i = char_idx.min(chars.len());
    if i == chars.len() {
        i -= 1;
    }
    if !is_word_char(chars[i]) {
        if i > 0 && is_word_char(chars[i - 1]) {
            i -= 1;
        } else {
            return None;
        }
    }
    let mut start = i;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = i + 1;
    while end < chars.len() && is_word_char(chars[end]) {
        end += 1;
    }
    let token: String = chars[start..end].iter().collect();
    Some((start, end, token))
}

/// 在一段文本里找 `token` 的全词出现，追加到引用列表（按 uri + range 去重）。
/// 与 `token_bounds` 用同一套词字符规则，避免把「取令牌」匹配进「取令牌缓存」。
pub(super) fn collect_reference_hits(
    out: &mut Vec<Value>,
    seen: &mut HashSet<String>,
    uri: &str,
    text: &str,
    token: &str,
) {
    let needle: Vec<char> = token.chars().collect();
    if needle.is_empty() {
        return;
    }
    for (line_idx, text_line) in text.lines().enumerate() {
        let chars: Vec<char> = text_line.chars().collect();
        if chars.len() < needle.len() {
            continue;
        }
        for i in 0..=chars.len() - needle.len() {
            if i > 0 && is_word_char(chars[i - 1]) {
                continue;
            }
            let end = i + needle.len();
            if end < chars.len() && is_word_char(chars[end]) {
                continue;
            }
            if chars[i..end] != needle[..] {
                continue;
            }
            let start_u = utf16_offset(text_line, i);
            let end_u = utf16_offset(text_line, end);
            if !seen.insert(format!("{uri}:{line_idx}:{start_u}:{end_u}")) {
                continue;
            }
            out.push(json!({
                "uri": uri,
                "range": range(line_idx, start_u, line_idx, end_u)
            }));
        }
    }
}

pub(super) fn qualified_token(line: &str, start: usize, token: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    if start == 0 || chars[start - 1] != '.' {
        return token.to_string();
    }
    let mut i = start - 1;
    while i > 0 && is_word_char(chars[i - 1]) {
        i -= 1;
    }
    let class: String = chars[i..start - 1].iter().collect();
    if class.is_empty() {
        token.to_string()
    } else {
        format!("{class}.{token}")
    }
}

/// 请求范围（可缺省）是否覆盖诊断所在行。
pub(super) fn range_hits(want: Option<&Value>, diag: &Value) -> bool {
    let Some(want) = want else { return true };
    let Some(line) = diag
        .get("range")
        .and_then(|r| r.get("start"))
        .and_then(|p| p.get("line"))
        .and_then(Value::as_u64)
    else {
        return false;
    };
    let edge = |k: &str| {
        want.get(k)
            .and_then(|p| p.get("line"))
            .and_then(Value::as_u64)
    };
    match (edge("start"), edge("end")) {
        (Some(a), Some(b)) => line >= a && line <= b,
        _ => true,
    }
}

pub(super) fn line_at(text: &str, line: usize) -> Option<&str> {
    text.lines().nth(line)
}

pub(super) fn line_range(line: usize, text: &str) -> Value {
    range(line, 0, line, utf16_len(text))
}

pub(super) fn range(start_line: usize, start_char: usize, end_line: usize, end_char: usize) -> Value {
    json!({
        "start": {"line": start_line, "character": start_char},
        "end": {"line": end_line, "character": end_char}
    })
}

pub(super) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(super) fn utf16_offset(s: &str, char_idx: usize) -> usize {
    s.chars().take(char_idx).map(char::len_utf16).sum()
}

pub(super) fn utf16_to_char(s: &str, units: usize) -> usize {
    let mut used = 0;
    for (i, c) in s.chars().enumerate() {
        let n = c.len_utf16();
        if used + n > units {
            return i;
        }
        used += n;
        if used == units {
            return i + 1;
        }
    }
    s.chars().count()
}

pub(super) fn document_end(text: &str) -> (usize, usize) {
    let line = text.matches('\n').count();
    if text.ends_with('\n') {
        (line, 0)
    } else {
        let last = text.rsplit('\n').next().unwrap_or("");
        (line, utf16_len(last.trim_end_matches('\r')))
    }
}
