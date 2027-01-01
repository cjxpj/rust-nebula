use super::plain_ident;

/// 多行匿名结构类型块头：`a=@{` / `a?=@{` / `let a=@{` / `const a?=@{` / `pub .a=@{`。
///
/// `?` 紧跟变量名表示可空（原 `=?@{` 写法已移除）；块内按 `键=类型` / `键?=类型` 声明字段
/// （与 `[JSON]` 正文一致，可嵌套 `键=@{ … }`），闭合行 `}`；
/// 展开阶段折叠成单行类型表达式 `a=@{键:类型, ...}`。
pub(crate) struct TypeBlockHead {
    /// `=` 之前的文本（含 `let` / `const` / `pub .` 前缀）。
    pub prefix: String,
    /// `?=@{` 的可空写法：展开到类型尾部 `?`。
    pub optional: bool,
    /// 省略 `let` / `const` 且非 `pub` 前缀：没有值时补 `:` 才会按类型声明解析。
    pub implicit_let: bool,
}

/// 识别多行匿名结构类型块头。
pub(crate) fn typed_struct_block_head(line: &str) -> Option<TypeBlockHead> {
    let t = line.trim();
    let head = t.strip_suffix('{')?.trim_end();
    let before_at = head.strip_suffix('@')?;
    let before_eq = before_at.strip_suffix('=')?;
    let (before_eq, optional) = match crate::lang::types::strip_optional_mark(before_eq) {
        Some(rest) => (rest, true),
        None => (before_eq, false),
    };
    let prefix = before_eq.trim();
    if prefix.is_empty() {
        return None;
    }
    let (body, implicit_let) = if let Some(rest) = prefix.strip_prefix("pub const ") {
        (rest.trim_start().strip_prefix('.')?, false)
    } else if let Some(rest) = prefix.strip_prefix("pub ") {
        (rest.trim_start().strip_prefix('.')?, false)
    } else if let Some(rest) = prefix.strip_prefix("const ") {
        (rest, false)
    } else if let Some(rest) = prefix.strip_prefix("let ") {
        (rest, false)
    } else {
        (prefix, true)
    };
    let lhs = body.trim();
    if lhs.is_empty() || !lhs.split('.').all(|seg| plain_ident(seg.trim())) {
        return None;
    }
    Some(TypeBlockHead {
        prefix: prefix.to_string(),
        optional,
        implicit_let,
    })
}

/// 多行匿名结构返回类型块头：`[函数]取 => @{`（`=>` 前是函数头文本）。
pub(crate) fn return_type_block_head(line: &str) -> Option<String> {
    let t = line.trim();
    if !t.starts_with('[') {
        return None;
    }
    let head = t.strip_suffix('{')?.trim_end();
    let head = head.strip_suffix('@')?.trim_end();
    let prefix = head.strip_suffix("=>")?.trim_end();
    if !prefix.contains(']') {
        return None;
    }
    Some(prefix.to_string())
}

/// 多行匿名结构类型块的解析结果。
pub(crate) struct TypeBlockParse {
    /// 字段串：`键:类型, ...`。
    pub fields: String,
    /// 闭合行 `}` 的下标（缺少闭合时为 `lines.len()`）。
    pub close_idx: usize,
    /// 闭合行 `}` 后的文本（如 `:值`）。
    pub suffix: String,
    /// 解析问题：（行下标, 说明）。
    pub errors: Vec<(usize, String)>,
}

/// 解析多行匿名结构类型块正文（从块头下一行开始）。
pub(crate) fn parse_typed_struct_block(lines: &[String], start: usize) -> TypeBlockParse {
    let mut errors = Vec::new();
    let (fields, close_idx, suffix) = parse_fields(lines, start, false, &mut errors);
    TypeBlockParse {
        fields,
        close_idx,
        suffix,
        errors,
    }
}

fn parse_fields(
    lines: &[String],
    start: usize,
    nested: bool,
    errors: &mut Vec<(usize, String)>,
) -> (String, usize, String) {
    let mut fields: Vec<String> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let raw_line = lines[i].trim();
        if raw_line.starts_with("//") || raw_line.starts_with("/*") {
            if raw_line.starts_with("/*") && !raw_line.contains("*/") {
                i += 1;
                while i < lines.len() && !lines[i].contains("*/") {
                    i += 1;
                }
            }
            i += 1;
            continue;
        }
        let t = crate::lang::parser::shared::strip_json_line_comment(raw_line);
        if t.is_empty() {
            i += 1;
            continue;
        }
        if t == "}" || (t.starts_with('}') && t[1..].trim_start().starts_with(':')) {
            return (fields.join(", "), i, t[1..].trim().to_string());
        }
        let Some((name, rhs)) = crate::runtime::core::inputs::split_once_top_level(t, '=') else {
            // `键?` / `键？`：可缺省、任意类型（`键?=类型` 省略空类型的简写）。
            if let Some(n) = crate::lang::types::strip_optional_mark(t) {
                let n = n.trim();
                if !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    fields.push(format!("{}:任意?", n));
                    i += 1;
                    continue;
                }
            }
            errors.push((
                i,
                format!("匿名结构类型块内的字段必须写成 `键=类型`：{}", t),
            ));
            i += 1;
            continue;
        };
        // `键?=类型` / `键？=类型`：可选标记紧跟键名表示可缺省（原 `键=?` 写法已移除）。
        let (optional, name) = match crate::lang::types::strip_optional_mark(name.trim_end()) {
            Some(n) => (true, n.trim()),
            None => (false, name.trim()),
        };
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            errors.push((i, format!("匿名结构类型块的字段名无效：{}", t)));
            i += 1;
            continue;
        }
        let rhs = rhs.trim();
        if crate::lang::types::starts_with_optional_prefix(rhs) {
            errors.push((
                i,
                format!(
                    "可缺省字段写 `{}?=类型`（`?` / `？` 紧跟键名，不再写 `{}=?类型`）",
                    name, name
                ),
            ));
            i += 1;
            continue;
        }
        if rhs == "@{" {
            let (nested_fields, close_idx, nested_suffix) =
                parse_fields(lines, i + 1, true, errors);
            if !nested_suffix.is_empty() {
                errors.push((close_idx, "嵌套结构类型块闭合行后不能再写内容".to_string()));
            }
            let base = format!("@{{{}}}", nested_fields);
            let ty = if optional {
                format!("({})?", base)
            } else {
                base
            };
            fields.push(format!("{}:{}", name, ty));
            i = close_idx + 1;
            continue;
        }
        if rhs.is_empty() {
            if !optional {
                errors.push((i, format!("字段「{}」缺少类型：写成 `{}=类型`", name, name)));
                i += 1;
                continue;
            }
            fields.push(format!("{}:任意?", name));
            i += 1;
            continue;
        }
        let ty = if optional {
            format!("({})?", rhs)
        } else {
            rhs.to_string()
        };
        fields.push(format!("{}:{}", name, ty));
        i += 1;
    }
    let _ = nested;
    errors.push((
        lines.len().saturating_sub(1),
        "结构类型块缺少 `}` 闭合行".to_string(),
    ));
    (fields.join(", "), lines.len(), String::new())
}
