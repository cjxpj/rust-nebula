//! 解析与预编译检测共用的行扫描 / JSON 结构类型工具。

use crate::lang::syntax::val_text_test;
use crate::lang::syntax::valid_import_alias;
use std::collections::HashMap;

/// 判断块头解析结果：关键字、初始化语句（可选）与条件文本。
pub(crate) struct IfHeader<'a> {
    pub kw: &'static str,
    pub init: Option<&'a str>,
    pub cond: &'a str,
}

/// 解析判断块头（`如果:条件` / `如果:赋值;条件` / `否则如果:条件`，兼容 `if:` / `elif:`）。
///
/// 只有首分支 `如果:` / `if:` 支持 `;` 初始化语句；返回的文本都是原字符串切片，可直接用于定位。
pub(crate) fn parse_if_header(t: &str) -> Option<IfHeader<'_>> {
    let t = t.trim();
    let (kw, rest) = ["如果:", "if:", "否则如果:", "elif:"]
        .iter()
        .find_map(|kw| t.strip_prefix(kw).map(|rest| (*kw, rest)))?;
    let rest = rest.trim();
    if rest.is_empty() || rest.ends_with(':') {
        return None;
    }
    if matches!(kw, "如果:" | "if:") {
        if let Some((init, cond)) = crate::lang::syntax::split_if_init(rest) {
            if cond.is_empty() || cond.ends_with(':') {
                return None;
            }
            return Some(IfHeader {
                kw,
                init: Some(init),
                cond,
            });
        }
    }
    Some(IfHeader {
        kw,
        init: None,
        cond: rest,
    })
}

/// 若该行开启文本框（""" / '''，可带变量名前缀），返回（定界符, 变量名）； 变量名为空表示无变量名的普通输出框。
pub(crate) fn text_box_open(line: &str) -> Option<(&'static str, String)> {
    if line.starts_with("\"\"\"") {
        return Some(("\"\"\"", String::new()));
    }
    if line.starts_with("'''") {
        return Some(("'''", String::new()));
    }
    let (op, vp, vs) = val_text_test(line);
    if op == Some(crate::lang::syntax::AssignOp::Value) {
        if vs.starts_with("\"\"\"") {
            return Some(("\"\"\"", vp));
        }
        if vs.starts_with("'''") {
            return Some(("'''", vp));
        }
    }
    None
}

/// 在代码文本中从 `from` 起查找第一个位于 `'''` / `"""` 文本框与注释之外的 `needle`。
/// `from_line_start` 为真时把 `from` 所在片段视为行首（内联块 / 脚本块正文开头）。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn find_marker_outside_text_boxes(
    code: &str,
    from: usize,
    needle: &str,
    from_line_start: bool,
) -> Option<usize> {
    if from > code.len() || needle.is_empty() {
        return None;
    }
    let mut pos = from;
    let mut line_start =
        from_line_start || from == 0 || code.as_bytes().get(from - 1) == Some(&b'\n');
    let mut text_delim: Option<&'static str> = None;
    let mut in_comment = false;
    loop {
        let line_end = code[pos..]
            .find('\n')
            .map(|r| pos + r)
            .unwrap_or(code.len());
        let line = &code[pos..line_end];
        if let Some(delim) = text_delim {
            if line.trim() == delim {
                text_delim = None;
            }
        } else if in_comment {
            if line.contains("*/") {
                in_comment = false;
            }
        } else {
            let t = line.trim();
            if line_start {
                if t.starts_with("/*") {
                    if !t.contains("*/") {
                        in_comment = true;
                    }
                } else if !t.starts_with("//") {
                    if let Some((delim, _)) = text_box_open(t) {
                        text_delim = Some(delim);
                    } else if let Some(rel) = line.find(needle) {
                        return Some(pos + rel);
                    }
                }
            } else if let Some(rel) = line.find(needle) {
                return Some(pos + rel);
            }
        }
        if line_end >= code.len() {
            return None;
        }
        pos = line_end + 1;
        line_start = true;
    }
}

/// 标记 `'''` / `"""` 文本框正文行与闭合定界符行（不参与代码检查）；
/// 开启行本身仍按代码行处理。行数与输入一一对应。
pub(crate) fn text_box_body_mask<'a, I>(lines: I) -> Vec<bool>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut mask = Vec::new();
    let mut open: Option<&'static str> = None;
    let mut in_comment = false;
    for raw in lines {
        let t = raw.trim();
        if let Some(delim) = open {
            mask.push(true);
            if t == delim {
                open = None;
            }
            continue;
        }
        mask.push(false);
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            continue;
        }
        if t.starts_with("//") {
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            open = Some(delim);
        }
    }
    mask
}

/// 遍历非原文文本框（`"""` 且未加 `r` / 非 `'''`）的正文行：其中 `%变量%` 会在运行期插值读取。
pub(crate) fn for_each_interpolated_text_line<F: FnMut(&str)>(lines: &[String], mut f: F) {
    let mut i = 0usize;
    let mut in_comment = false;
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
        let Some((delim, _)) = text_box_open(t) else {
            i += 1;
            continue;
        };
        let raw = delim == "'''"
            || crate::lang::syntax::text_block_modifiers(t, delim).is_some_and(|m| m.raw);
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim() != delim {
            if !raw {
                f(lines[j].as_str());
            }
            j += 1;
        }
        i = j + 1;
    }
}

/// 词库里真正会被执行的代码行（去掉注释块与 `"""` 文本框）。
pub(crate) fn code_lines(lines: &[String]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut in_comment = false;
    let mut text_delim: Option<String> = None;
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if let Some(delim) = text_delim.as_deref() {
            if t == delim {
                text_delim = None;
            }
            continue;
        }
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            continue;
        }
        if t.starts_with("//") || t.is_empty() {
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            text_delim = Some(delim.to_string());
            continue;
        }
        out.push((i, t.to_string()));
    }
    out
}

/// 合法的 `@` 目标名：与运行期一致，字母 / 数字 / 下划线（汉字也算字母数字）。
pub(crate) fn is_ref_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 一行里 `:@名称` 形式的引用（赋值右值位置）。跳过 `:=@结构`（JSON 字段类型声明）
/// 与 `%函数@名%`、广播调用 `广播 $名称 数据$` 这类 `@` 不处于值位置的写法。
pub(crate) fn struct_refs(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == ':' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            if j < chars.len() && chars[j] == '@' {
                let mut k = j + 1;
                let mut name = String::new();
                while k < chars.len() && (chars[k].is_alphanumeric() || chars[k] == '_') {
                    name.push(chars[k]);
                    k += 1;
                }
                if is_ref_name(&name) {
                    out.push(name);
                }
                i = k;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 收集词库里「可能被 `@名称` 引用到」的名字：`[JSON]` / `[公开JSON]` 结构体、
/// 赋值目标、函数参数、循环与错误绑定。宁多勿少——多收只会漏报，不会误报。
pub(crate) fn collect_ref_names(
    code: &[(usize, String)],
    out: &mut std::collections::HashSet<String>,
) {
    for (_, t) in code {
        if t.starts_with('[') {
            let (category, _class, param, name) = crate::lang::syntax::parse_trigger_prefix(t);
            match category.as_str() {
                "JSON" | "公开JSON" => {
                    out.insert(name);
                }
                "函数" | "公开函数" | "广播函数" | "装饰器" | "类型函数" | "公开类型函数"
                    if !param.is_empty() =>
                {
                    let spec = crate::runtime::core::inputs::parse_param_spec(&param);
                    for p in spec.names {
                        out.insert(p.name);
                    }
                    if let Some(rest) = spec.rest {
                        out.insert(rest.name);
                    }
                }
                _ => {}
            }
            continue;
        }
        // 遍历 / 循环 / 错误绑定：`遍历:i,项=%x%`、`循环:i=3`、`try=错:`、`回滚 错误:`
        if let Some(rest) = t.strip_prefix("遍历:") {
            let head = rest.split('=').next().unwrap_or("");
            for seg in head.split(',') {
                let seg = seg.trim();
                if is_ref_name(seg) {
                    out.insert(seg.to_string());
                }
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("循环:") {
            let head = rest.split('=').next().unwrap_or("").trim();
            if is_ref_name(head) {
                out.insert(head.to_string());
            }
            continue;
        }
        let bound = t
            .strip_prefix("try=")
            .or_else(|| t.strip_prefix("回滚").map(str::trim_start));
        if let Some(rest) = bound {
            let head = rest.split(':').next().unwrap_or("").trim();
            if is_ref_name(head) {
                out.insert(head.to_string());
            }
            continue;
        }
        // 普通赋值：`名:值`、`名+:%值%`、`let 名:@结构`
        if let Some(colon) = t.find(':') {
            let head = t[..colon].trim();
            let head = head.strip_prefix("let ").map(str::trim).unwrap_or(head);
            let head = head.trim_end_matches(['+', '-', '*', '/']).trim();
            if is_ref_name(head) {
                out.insert(head.to_string());
            }
        }
    }
}

/// 把整库（含兄弟子包）里可引用的名字都收进来：`@错误` 这类常声明在 `数据结构` 子包，
/// 只按单文件判断必然误报。任一文件读不出来就返回 false，调用方据此放弃检查。
pub(crate) fn collect_lib_ref_names(
    dir: &std::path::Path,
    out: &mut std::collections::HashSet<String>,
) -> bool {
    collect_lib_ref_names_at(dir, out, 0)
}

pub(crate) fn collect_lib_ref_names_at(
    dir: &std::path::Path,
    out: &mut std::collections::HashSet<String>,
    depth: usize,
) -> bool {
    if depth > 4 {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            // 资源 / 文档里的 `.n` 是示例，不参与运行期引用判断。
            if matches!(name.as_str(), "资源" | "文档" | "扩展" | "审计" | "备份") {
                continue;
            }
            if !collect_lib_ref_names_at(&path, out, depth + 1) {
                return false;
            }
        } else if name.ends_with(".n") {
            let Ok(text) = std::fs::read_to_string(&path) else {
                return false;
            };
            let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
            collect_ref_names(&code_lines(&lines), out);
        }
    }
    true
}

/// 收集全 `pkg` 下 `[公开JSON]` 的名字：这类常量对其他库公开，`@名称` 可跨库复制，
/// 只查本库会误报。代价是全盘扫描，所以只在「本库查不到」时才调用。
pub(crate) fn collect_public_json_names(
    dir: &std::path::Path,
    out: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if matches!(name.as_str(), "资源" | "文档" | "扩展" | "审计" | "备份") {
                continue;
            }
            collect_public_json_names(&path, out, depth + 1);
        } else if name.ends_with(".n") {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
            for (_, t) in code_lines(&lines) {
                if !t.starts_with('[') {
                    continue;
                }
                let (category, _class, param, struct_name) =
                    crate::lang::syntax::parse_trigger_prefix(&t);
                if category == "公开JSON" && param.is_empty() {
                    out.insert(struct_name);
                }
            }
        }
    }
}

/// 多行数据块的闭合符：结构块 / 结构体数组块。
pub(crate) fn data_block_closer(t: &str) -> Option<char> {
    if let Some(kind) = crate::lang::syntax::struct_block_open(t) {
        return Some(kind.closer());
    }
    if let Some(a) = crate::lang::syntax::lex_assign(t) {
        if a.value.trim() == "[" {
            return Some(']');
        }
    }
    let head = t
        .strip_prefix("返回 ")
        .or_else(|| t.strip_prefix("return "))
        .unwrap_or(t)
        .trim_start();
    (head == "@[").then_some(']')
}

/// 赋值值以 JSON / 结构字面量开头：整行是数据，不参与 `$...$` 配对检查。
pub(crate) fn data_literal_value(t: &str) -> bool {
    let Some(a) = crate::lang::syntax::lex_assign(t) else {
        return false;
    };
    let v = a.value.trim_start();
    v.starts_with('{') || v.starts_with('[') || v.starts_with("@{") || v.starts_with("@[")
}

/// 解析返回类型：先按类型表达式（含匿名结构 `@{名:类型}` / `@[类型]`），再按**先声明**的 `[JSON]` 结构体名。
pub(crate) fn parse_return_type(
    raw: &str,
    structs: &HashMap<String, (usize, crate::lang::types::Type)>,
    at: usize,
    vars: &[String],
) -> Result<crate::lang::types::Type, String> {
    let s = raw.trim();
    // 顶层逗号声明多值返回：`=> 文本, 整数`；每项各自支持内置类型 / 结构体名。
    let groups = crate::lang::types::split_type_top_level(s, ',');
    if groups.len() > 1 {
        let mut ts = Vec::with_capacity(groups.len());
        for group in groups {
            ts.push(parse_return_type(group, structs, at, vars)?);
        }
        return Ok(crate::lang::types::Type::Tuple(ts));
    }
    if s.is_empty() {
        return Err("类型为空".to_string());
    }
    // 返回类型后缀 `?` / `？`：可空（结构体名与指针类型同样适用）；先于 `*` 处理，
    // 与 `parse_type_in` 一致：`*文本?` 是可空指针。
    if let Some(inner) = crate::lang::types::strip_optional_mark(s) {
        let inner = inner.trim();
        if inner.is_empty() {
            return Err("类型为空".to_string());
        }
        return Ok(crate::lang::types::Type::Optional(Box::new(
            parse_return_type(inner, structs, at, vars)?,
        )));
    }
    // 顶层 `|` 联合：先于 `*` 拆分，联合成员各自声明指针（`=> *文本|数值` 是指针与数值的联合）。
    let parts = crate::lang::types::split_type_top_level(s, '|');
    if parts.len() > 1 {
        let mut ts = Vec::with_capacity(parts.len());
        for p in parts {
            ts.push(parse_return_type(p, structs, at, vars)?);
        }
        return crate::lang::types::make_union_type(ts);
    }
    // `*T` 指针返回类型：递归解析 `T`，同时允许 `T` 是已声明结构体名（`=> *用户`）。
    if let Some(rest) = s.strip_prefix('*') {
        let rest = rest.trim();
        if rest.is_empty() {
            return Ok(crate::lang::types::Type::Ptr(Box::new(
                crate::lang::types::Type::Any,
            )));
        }
        let inner = parse_return_type(rest, structs, at, vars)?;
        return crate::lang::types::make_ptr_type(inner);
    }
    let parse_err = match crate::lang::types::parse_type_in(s, vars) {
        Ok(t) => return Ok(t),
        Err(e) => e,
    };
    match structs.get(s) {
        Some((pos, ty)) if *pos < at => Ok(ty.clone()),
        Some(_) => Err(format!("结构体「{}」必须先声明（放在使用它的函数之前）", s)),
        None => Err(parse_err),
    }
}

/// `[JSON]` 正文解析结果：字段类型、要写入常量的正文行、非法行。
pub(crate) struct JsonStructParse {
    pub fields: Vec<(String, crate::lang::types::Type)>,
    /// 常量正文行：(相对正文首行的下标, 是否加 `名称.` 前缀, 重写后的行)。
    pub lines: Vec<(usize, bool, String)>,
    /// 非法行：(相对正文首行的下标, 错误说明)。
    pub errors: Vec<(usize, String)>,
}

/// 全文件 `[JSON]` 收集结果：结构体类型（附声明行号）与每段正文的解析结果。
pub(crate) struct JsonStructs {
    pub types: HashMap<String, (usize, crate::lang::types::Type)>,
    pub bodies: HashMap<String, JsonStructParse>,
}

/// 该行是否开启多行对象 / 数组 / 原样 JSON 块（块头以 `{` / `[` 结尾）。
pub(crate) fn json_block_open(t: &str) -> bool {
    let t = t.trim();
    (t.ends_with('{') && (t == "{" || t.contains('@') || t.ends_with(":{")))
        || (t.ends_with('[') && (t == "[" || t.contains('@') || t.ends_with(":[")))
}

/// 多行块的闭合符：对象 / 原样 JSON 块为 `}`，数组块为 `]`。
fn json_block_closer(t: &str) -> Option<char> {
    let t = t.trim();
    if t.ends_with('{') && (t == "{" || t.contains('@') || t.ends_with(":{")) {
        Some('}')
    } else if t.ends_with('[') && (t == "[" || t.contains('@') || t.ends_with(":[")) {
        Some(']')
    } else {
        None
    }
}

/// 解析 `[JSON]` 字段类型：支持 `?` 可缺省、`A|B` 联合、`@结构体`、`@[]结构体`、
/// `@{}`、`@[]`、`@[类型]`、`{名:类型}` 与内置类型名。
fn parse_json_type_expr(
    raw: &str,
    structs: &HashMap<String, (usize, crate::lang::types::Type)>,
) -> Result<crate::lang::types::Type, String> {
    use crate::lang::types::Type;
    let s = raw.trim();
    if s.is_empty() {
        return Ok(Type::Any);
    }
    // 逗号只用于分割多值返回：字段类型里不接受顶层逗号（`{}` / `@{}` / `[]` / `()` 内的字段或嵌套类型不受影响）。
    if crate::lang::types::split_type_top_level(s, ',').len() > 1 {
        return Err("逗号只用于分割多值返回，不能写在类型声明中".to_string());
    }
    // 类型后缀 `?` / `？`：可空、可缺省（与 `parse_type_in` 一致，支持 `@结构体?` 等组合类型）。
    if let Some(inner) = crate::lang::types::strip_optional_mark(s) {
        if !inner.trim().is_empty() {
            return Ok(Type::Optional(Box::new(parse_json_type_expr(
                inner, structs,
            )?)));
        }
    }
    if let Some(rest) = s.strip_prefix('?').or_else(|| s.strip_prefix('？')) {
        return Ok(Type::Optional(Box::new(parse_json_type_expr(
            rest, structs,
        )?)));
    }
    let parts = crate::lang::types::split_type_top_level(s, '|');
    if parts.len() > 1 {
        let mut ts = Vec::with_capacity(parts.len());
        for p in parts {
            ts.push(parse_json_type_expr(p, structs)?);
        }
        return crate::lang::types::make_union_type(ts);
    }
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        return parse_json_type_expr(&s[1..s.len() - 1], structs);
    }
    // `*T` 指针类型（单独 `*` 为任意指针）；`T` 可为已声明结构体名。
    if let Some(rest) = s.strip_prefix('*') {
        let rest = rest.trim();
        if rest.is_empty() {
            return Ok(Type::Ptr(Box::new(Type::Any)));
        }
        let inner = parse_json_type_expr(rest, structs)?;
        return crate::lang::types::make_ptr_type(inner);
    }
    // `@{名:类型, ...}`：匿名结构类型，固定按字段解析（不做映射判定）。
    if s.starts_with("@{") && s.ends_with('}') && s.len() >= 3 {
        return parse_json_record_expr(&s[2..s.len() - 1], structs, true);
    }
    // `@[类型]`：数组类型（`@[]` 表示任意对象数组）。
    if s.starts_with("@[") && s.ends_with(']') && s.len() >= 3 {
        let inner = s[2..s.len() - 1].trim();
        return Ok(Type::List(Box::new(if inner.is_empty() {
            Type::Record(Vec::new())
        } else if let Some(ty) = structs.get(inner) {
            ty.1.clone()
        } else {
            parse_json_type_expr(inner, structs)?
        })));
    }
    if let Some(rest) = s.strip_prefix("@[]") {
        let name = rest.trim();
        if name.is_empty() {
            return Ok(Type::List(Box::new(Type::Record(Vec::new()))));
        }
        let ty = structs
            .get(name)
            .map(|x| x.1.clone())
            .ok_or_else(|| format!("未知的结构体「{}」", name))?;
        return Ok(Type::List(Box::new(ty)));
    }
    if let Some(rest) = s.strip_prefix('@') {
        let name = rest.trim();
        if name == "{}" {
            return Ok(Type::Record(Vec::new()));
        }
        // `@结构体名[]` 与 `@[]结构体名` 等价：结构体数组。
        if let Some(name) = name.strip_suffix("[]") {
            let name = name.trim();
            let ty = structs
                .get(name)
                .map(|x| x.1.clone())
                .ok_or_else(|| format!("未知的结构体「{}」", name))?;
            return Ok(Type::List(Box::new(ty)));
        }
        if name.is_empty() || name == "{" {
            return Err("`@` 后缺少结构体名".to_string());
        }
        return structs
            .get(name)
            .map(|x| x.1.clone())
            .ok_or_else(|| format!("未知的结构体「{}」", name));
    }
    // `JSON{...}` / `JSON[...]`：显式声明 JSON 对象 / 数组类型；
    // `JSON{文本}` 是 `JSON{文本:文本}` 的简写（键固定为文本，括号内只写值类型）。
    for prefix in ["JSON", "json", "Json"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let rest = rest.trim_start();
            if rest.starts_with('{') && rest.ends_with('}') && rest.len() >= 2 {
                let inner = rest[1..rest.len() - 1].trim();
                if !inner.is_empty()
                    && crate::runtime::core::inputs::split_once_top_level(inner, ':').is_none()
                {
                    let val = parse_json_type_expr(inner, structs)?;
                    return Ok(Type::Map(Box::new(Type::Text), Box::new(val)));
                }
                return parse_json_type_expr(rest, structs);
            }
            if rest.starts_with('[') && rest.ends_with(']') && rest.len() >= 2 {
                let inner = rest[1..rest.len() - 1].trim();
                if inner.is_empty() {
                    return Ok(Type::List(Box::new(Type::Any)));
                }
                return Ok(Type::List(Box::new(parse_json_type_expr(inner, structs)?)));
            }
        }
    }
    if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
        return parse_json_record_expr(&s[1..s.len() - 1], structs, false);
    }
    crate::lang::types::parse_type(s)
}

/// 单行结构类型 `{名:类型, ...}`；`@{}` 强制按结构处理，裸 `{}` 只有一个键且键是类型名时按映射处理。
fn parse_json_record_expr(
    inner: &str,
    structs: &HashMap<String, (usize, crate::lang::types::Type)>,
    force_record: bool,
) -> Result<crate::lang::types::Type, String> {
    use crate::lang::types::Type;
    let parts = crate::lang::types::split_type_top_level(inner, ',');
    let non_empty: Vec<&str> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
    if !force_record && non_empty.len() == 1 {
        if let Some((k, v)) = crate::runtime::core::inputs::split_once_top_level(non_empty[0], ':')
        {
            if crate::lang::types::parse_type(k.trim()).is_ok() {
                return Ok(Type::Map(
                    Box::new(parse_json_type_expr(k, structs)?),
                    Box::new(parse_json_type_expr(v, structs)?),
                ));
            }
        }
    }
    let mut fields = Vec::new();
    for part in non_empty {
        // `名?` / `名？`：可缺省、任意类型（与 `parse_type_in` 的字段简写一致）。
        let part_trim = part.trim();
        if let Some(name) = crate::lang::types::strip_optional_mark(part_trim) {
            if crate::runtime::core::inputs::split_once_top_level(part, ':').is_none() {
                let name = name.trim();
                if name.is_empty() {
                    return Err("字段名不能为空".to_string());
                }
                fields.push((name.to_string(), Type::Optional(Box::new(Type::Any))));
                continue;
            }
        }
        let (name, ty) = crate::runtime::core::inputs::split_once_top_level(part, ':')
            .ok_or_else(|| format!("字段定义缺少冒号：{}", part.trim()))?;
        let name = name.trim();
        if name.is_empty() {
            return Err("字段名不能为空".to_string());
        }
        fields.push((name.to_string(), parse_json_type_expr(ty, structs)?));
    }
    Ok(Type::Record(fields))
}

/// 把没有类型声明的默认值推断成字段类型（解析不出 JSON 时按文本处理）。
pub(crate) fn json_default_type(value: &str) -> crate::lang::types::Type {
    use crate::lang::types::Type;
    match serde_json::from_str::<serde_json::Value>(value.trim()) {
        Ok(serde_json::Value::Null) => Type::Null,
        Ok(serde_json::Value::Bool(_)) => Type::Bool,
        Ok(serde_json::Value::Number(_)) => Type::Number,
        Ok(serde_json::Value::String(_)) => Type::Text,
        Ok(serde_json::Value::Array(_)) => Type::List(Box::new(Type::Any)),
        Ok(serde_json::Value::Object(_)) => Type::Map(Box::new(Type::Text), Box::new(Type::Any)),
        Err(_) => Type::Text,
    }
}

pub(crate) fn insert_struct_field(
    fields: &mut Vec<(String, crate::lang::types::Type)>,
    path: &[&str],
    ty: crate::lang::types::Type,
) {
    use crate::lang::types::Type;
    let Some(first) = path.first() else {
        return;
    };
    if path.len() == 1 {
        fields.retain(|(n, _)| n != first);
        fields.push(((*first).to_string(), ty));
        return;
    }
    if let Some(pos) = fields.iter().position(|(n, _)| n == first) {
        if let Type::Record(sub) = &mut fields[pos].1 {
            insert_struct_field(sub, &path[1..], ty);
            return;
        }
        fields.remove(pos);
    }
    let mut sub = Vec::new();
    insert_struct_field(&mut sub, &path[1..], ty);
    fields.push(((*first).to_string(), Type::Record(sub)));
}

/// `[JSON]` 正文里的键路径：`a.b.c` 拆成路径段；`[]` 段忽略。
fn json_field_path(key: &str) -> Vec<&str> {
    key.split('.')
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "[]")
        .collect()
}

/// 键名是否合法：字母 / 数字 / 下划线，可带 `.` 路径段与 `[]` 段。
fn json_key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.split('.').all(|seg| {
            let seg = seg.trim();
            seg == "[]" || (!seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || c == '_'))
        })
}

/// 字段类型是否按纯文本写入默认值（`文本` / `?文本`）。
fn json_text_field(ty: &crate::lang::types::Type) -> bool {
    match ty {
        crate::lang::types::Type::Text => true,
        crate::lang::types::Type::Optional(inner) => json_text_field(inner),
        _ => false,
    }
}

/// 消费多行块：返回块内原样行与块结束后的下标。
fn consume_json_block(
    lines: &[String],
    header_at: usize,
    end: usize,
    header: &str,
) -> (Vec<(usize, String)>, usize) {
    let mut stack: Vec<char> = Vec::new();
    if let Some(c) = json_block_closer(header) {
        stack.push(c);
    }
    let mut out = Vec::new();
    let mut i = header_at + 1;
    while i < end && !stack.is_empty() {
        let t = lines[i].trim();
        if t == "}" || t == "]" {
            let c = if t == "}" { '}' } else { ']' };
            if stack.last() == Some(&c) {
                stack.pop();
            }
        } else if let Some(c) = json_block_closer(t) {
            stack.push(c);
        }
        out.push((i, lines[i].clone()));
        i += 1;
    }
    (out, i)
}

/// 把多行默认值块展开成常量正文行：`键:@名{ … }` 先展开成
/// `键:@名` + `键.子键:值`，再统一交给调用方加结构体名前缀。
fn push_expanded_value_block(
    out: &mut JsonStructParse,
    local: usize,
    header: String,
    block: Vec<(usize, String)>,
) {
    let mut raw = Vec::with_capacity(block.len() + 1);
    raw.push(header);
    for (_, line) in block {
        raw.push(line);
    }
    let (expanded, _) = crate::lang::syntax::expand_end_blocks(&raw, &[]);
    for line in expanded {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        out.lines.push((local, true, line.to_string()));
    }
}

/// 去掉 `[JSON]` 字段行尾的 `//` 注释：只认空白后的 `//`，URL / 引号 / 括号里的不算。
pub(crate) fn strip_json_line_comment(t: &str) -> &str {
    let bytes = t.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = t[i..].chars().next().unwrap();
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '[' | '{' | '(' => depth += 1,
                ']' | '}' | ')' => depth = (depth - 1).max(0),
                '/' if depth == 0 && bytes.get(i + 1) == Some(&b'/') => {
                    let prev_ws = i == 0 || bytes[i - 1].is_ascii_whitespace();
                    if prev_ws {
                        return t[..i].trim_end();
                    }
                }
                _ => {}
            }
        }
        i += c.len_utf8();
    }
    t
}

/// 解析一段 `[JSON]` 正文。
///
/// * `键=类型[:默认值]`：带类型声明；`键?=类型` / `键?` 表示可缺省（`?` 紧跟键名，
///   `键?` 等价 `键?=任意`，`键?=` 亦可）。
/// * `键:默认值`：不声明类型，按默认值推断。
/// * `键=@{ … }` / `键?=@{ … }`：内联结构声明块（只声明类型，不产生值）。
/// * 默认值可写成多行块：`键=@结构体:@结构体{ … }` / `键:@结构体{ … }`。
/// * `键:@结构体` / `键:@结构体{}`：默认值复制该结构体常量，字段类型按结构体推断。
fn parse_json_struct_body(
    lines: &[String],
    start: usize,
    end: usize,
    structs: &HashMap<String, (usize, crate::lang::types::Type)>,
    in_shape: bool,
) -> (JsonStructParse, usize) {
    use crate::lang::types::Type;
    let mut out = JsonStructParse {
        fields: Vec::new(),
        lines: Vec::new(),
        errors: Vec::new(),
    };
    let mut i = start;
    while i < end {
        let raw = &lines[i];
        let t = strip_json_line_comment(raw.trim());
        let local = i - start;
        if t.is_empty() {
            i += 1;
            continue;
        }
        if t == "}" {
            if in_shape {
                return (out, i + 1);
            }
            out.errors.push((local, "多余的 `}`".to_string()));
            i += 1;
            continue;
        }
        if t.starts_with("//") {
            i += 1;
            continue;
        }
        // `键=类型[:默认值]`：`=` 前必须是键名（可带 `.` 路径，前面不能再出现顶层冒号）。
        if let Some((lhs, rhs)) = crate::runtime::core::inputs::split_once_top_level(t, '=') {
            // `键?=类型` / `键？=类型`：可选标记紧跟键名表示可缺省（原 `键=?` 写法已移除）。
            let (optional, key) = match crate::lang::types::strip_optional_mark(lhs.trim_end()) {
                Some(k) => (true, k.trim()),
                None => (false, lhs.trim()),
            };
            let typed = json_key_ok(key)
                && crate::runtime::core::inputs::split_once_top_level(key, ':').is_none();
            if typed {
                let spec = rhs.trim();
                if crate::lang::types::starts_with_optional_prefix(spec) {
                    out.errors.push((
                        local,
                        format!(
                            "可缺省字段写 `{}?=类型`（`?` / `？` 紧跟键名，不再写 `{}=?类型`）",
                            key, key
                        ),
                    ));
                    i += 1;
                    continue;
                }
                // 内联结构声明块：`键=@{ … }` / `键?=@{ … }`
                if spec == "@{" {
                    let (sub, next) = parse_json_struct_body(lines, i + 1, end, structs, true);
                    let base = Type::Record(sub.fields);
                    let ty = if optional {
                        Type::Optional(Box::new(base))
                    } else {
                        base
                    };
                    insert_struct_field(&mut out.fields, &json_field_path(key), ty);
                    i = next;
                    continue;
                }
                let (type_raw, default) =
                    match crate::runtime::core::inputs::split_once_top_level(spec, ':') {
                        Some((ty, d)) => (ty.trim(), Some(d)),
                        None => (spec, None),
                    };
                let parsed = if type_raw.is_empty() && optional {
                    Type::Any
                } else {
                    match parse_json_type_expr(type_raw, structs) {
                        Ok(t) => t,
                        Err(e) => {
                            out.errors.push((
                                local,
                                format!(
                                    "{}；无类型默认值写 `{}:值`，带类型写 `{}=类型:值`",
                                    e, key, key
                                ),
                            ));
                            i += 1;
                            continue;
                        }
                    }
                };
                let ty = if optional {
                    Type::Optional(Box::new(parsed))
                } else {
                    parsed
                };
                match default {
                    Some(d) => {
                        let d_trim = d.trim();
                        if json_block_closer(d_trim).is_some() {
                            let (block, next) = consume_json_block(lines, i, end, d_trim);
                            push_expanded_value_block(
                                &mut out,
                                local,
                                format!("{}:{}", key, d_trim),
                                block,
                            );
                            i = next;
                        } else {
                            let rewritten = if json_text_field(&ty) {
                                format!("{}::{}", key, d)
                            } else {
                                format!("{}:{}", key, d)
                            };
                            out.lines.push((local, true, rewritten));
                            i += 1;
                        }
                    }
                    None => i += 1,
                }
                insert_struct_field(&mut out.fields, &json_field_path(key), ty);
                continue;
            }
        }
        // `键?` / `键？`：可缺省、任意类型的字段声明（`键?=类型` 省略空类型的简写）。
        if let Some(name) = crate::lang::types::strip_optional_mark(t) {
            let key = name.trim();
            if json_key_ok(key)
                && crate::runtime::core::inputs::split_once_top_level(key, ':').is_none()
                && !key.contains('=')
            {
                insert_struct_field(
                    &mut out.fields,
                    &json_field_path(key),
                    Type::Optional(Box::new(Type::Any)),
                );
                i += 1;
                continue;
            }
        }
        // `键:默认值`：不声明类型，按默认值推断。
        let Some((key, value)) = crate::runtime::core::inputs::split_once_top_level(t, ':') else {
            out.errors.push((local, format!("无法解析的字段行：{}", t)));
            i += 1;
            continue;
        };
        let key = key.trim();
        let value_trim = value.trim();
        if value.starts_with(':')
            || value.starts_with('=')
            || value_trim.starts_with("?@")
            || value_trim.starts_with("？@")
        {
            out.errors.push((local, format!("无法解析的字段行：{}", t)));
            i += 1;
            continue;
        }
        if json_block_closer(value_trim).is_some() {
            let ty = value_trim
                .strip_prefix('@')
                .and_then(|name| structs.get(name.trim_end_matches('{').trim()))
                .map(|x| x.1.clone())
                .unwrap_or(Type::Any);
            let (block, next) = consume_json_block(lines, i, end, value_trim);
            push_expanded_value_block(&mut out, local, t.to_string(), block);
            i = next;
            insert_struct_field(&mut out.fields, &json_field_path(key), ty);
            continue;
        }
        if value_trim.starts_with('@') {
            // `键:@结构体名`：默认值复制该结构体常量（写 `@结构体名{}` 等价）。
            let name = value_trim
                .strip_prefix('@')
                .map(|rest| rest.trim().strip_suffix("{}").unwrap_or(rest.trim()).trim())
                .unwrap_or("");
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                // 后声明的结构体在类型收敛首轮还是 `任意`，交由第二轮解析更新。
                let ty = structs.get(name).map(|x| x.1.clone()).unwrap_or(Type::Any);
                out.lines.push((local, true, format!("{}:@{}", key, name)));
                insert_struct_field(&mut out.fields, &json_field_path(key), ty);
                i += 1;
                continue;
            }
            out.errors.push((
                local,
                "无法解析的默认值：`@` 后请写结构体名（`键:@结构体名`），只声明类型写 `键=@结构体名`"
                    .to_string(),
            ));
            i += 1;
            continue;
        }
        out.lines.push((local, true, t.to_string()));
        insert_struct_field(
            &mut out.fields,
            &json_field_path(key),
            json_default_type(value),
        );
        i += 1;
    }
    (out, i)
}

/// `[JSON]` 正文结束位置：顶层空行或下一个词条头；块内空行不算。
fn json_body_end(lines: &[String], start: usize) -> usize {
    let mut stack: Vec<char> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let t = lines[i].trim();
        if stack.is_empty() {
            if t.is_empty() {
                return i;
            }
            if t.starts_with('[') && t.contains(']') {
                return i;
            }
        }
        if t == "}" || t == "]" {
            let c = if t == "}" { '}' } else { ']' };
            if stack.last() == Some(&c) {
                stack.pop();
            }
        } else if let Some(c) = json_block_closer(t) {
            stack.push(c);
        }
        i += 1;
    }
    i
}

/// 收集 `[JSON]名称` / `[公开JSON]名称` 定义的结构体类型与正文解析结果。
pub(crate) fn collect_json_structs(lines: &[String]) -> JsonStructs {
    use crate::lang::types::Type;
    let mut types: HashMap<String, (usize, Type)> = HashMap::new();
    let mut bodies: HashMap<String, JsonStructParse> = HashMap::new();
    // 先登记全部结构体名：正文里的字段类型 / 默认值可以引用后面声明的结构体。
    let mut defs: Vec<(String, usize, usize, usize)> = Vec::new();
    let mut i = 0usize;
    let mut in_comment = false;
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
        if t.starts_with("//") || t.is_empty() {
            i += 1;
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            i += 1;
            while i < lines.len() && lines[i].trim() != delim {
                i += 1;
            }
            i += 1;
            continue;
        }
        let (category, class, param, name) = crate::lang::syntax::parse_trigger_prefix(t);
        if !matches!(category.as_str(), "JSON" | "公开JSON")
            || !class.is_empty()
            || !param.is_empty()
        {
            i += 1;
            continue;
        }
        let body_start = i + 1;
        let end = json_body_end(lines, body_start);
        let name = name.trim().to_string();
        types.insert(name.clone(), (i, Type::Any));
        defs.push((name, i, body_start, end));
        i = end;
    }
    // 字段类型可能依赖后声明的结构体：反复解析到类型不再变化。
    for _ in 0..=defs.len() {
        let mut changed = false;
        for (name, def_line, body_start, end) in defs.iter() {
            let (parsed, _) = parse_json_struct_body(lines, *body_start, *end, &types, false);
            let ty = Type::Record(parsed.fields.clone());
            if types.get(name).map(|x| &x.1) != Some(&ty) {
                changed = true;
                types.insert(name.clone(), (*def_line, ty));
            }
            bodies.insert(name.clone(), parsed);
        }
        if !changed {
            break;
        }
    }
    JsonStructs { types, bodies }
}

pub(crate) const MAX_INDENT_ISSUES: usize = 20;

/// 逐行遍历参与执行的源码行：跳过块注释、行注释与文本框内容。
pub(crate) fn for_each_code_line<F: FnMut(usize, &str)>(lines: &[String], mut f: F) {
    let mut i = 0usize;
    let mut in_comment = false;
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
        // `@$装饰器 参数...$` 是词条前的元数据行，不参与代码行检查（避免被当成函数调用）。
        if t.starts_with("@$") {
            i += 1;
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            f(i, lines[i].as_str());
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        f(i, lines[i].as_str());
        i += 1;
    }
}

/// 是否为全局库目录（<程序目录>/pkg/<库名>/...）内的词库：库依赖宿主 / 引擎注入的变量较多， 未定义变量检查只在普通词库启用，避免大量误报。
pub(crate) fn is_library_path(path: &str) -> bool {
    // 库根目录名统一由 layout 维护（内置 pkg + 可选库 cloud-pkg），
    // 也按程序目录解析出的库属主判定。
    crate::base::paths::is_library_path(path)
        || crate::runtime::dict::imports::lib_owner_from_path(path).is_some()
        || crate::base::paths::is_extra_library_path(path)
}

/// WS 会话词库由引擎注入 `%ws%` / `%访问数据%`（见 `inject_ws_context`），静态检查看不到：
/// 会话词库按约定放在 `websocket/` 目录下，跳过未定义变量检查，避免默认模板误报。
pub(crate) fn is_websocket_session_path(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|seg| seg == "websocket")
}

/// 未写值的 `$引入 目标$` 的自动模块名：取目标末段并去掉 `.n`。
pub(crate) fn auto_import_alias(target: &str) -> Option<String> {
    let raw = target.trim();
    if raw.is_empty() || raw.ends_with("/*") {
        return None;
    }
    let t = raw.trim_end_matches(['/', '\\']);
    let seg = t.rsplit(['/', '\\']).next()?;
    let seg = seg.strip_suffix(".n").unwrap_or(seg);
    if valid_import_alias(seg) {
        Some(seg.to_string())
    } else {
        None
    }
}

/// 被引入库根是否落在当前词库所属库根之内（即库内文件引入本库子包）。
/// 库内互调依赖裸函数名，这类引入保持全平铺，不改成只绑定模块名。
pub(crate) fn same_library_root(root: &str, target: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    let target = target.replace('\\', "/");
    let target = target.trim_end_matches('/');
    target == root || target.starts_with(&format!("{}/", root))
}

/// 词条正文是否属于「代码词条」（函数 / 类 / JSON / 测试…）。
///
/// 触发词词条与机器人事件词条（`[系统]` / `[群事件]` / `[按钮事件]` / `[菜单事件]`）
/// 的变量由 `$执行词库文件` 的调用方注入，本词库静态看不到，跳过未定义变量检查。
pub(crate) fn is_code_entry(head: &crate::lang::syntax::EntryHead) -> bool {
    matches!(
        head.category.as_str(),
        "函数"
            | "公开函数"
            | "广播函数"
            | "内部"
            | "装饰器"
            | "测试"
            | "JSON"
            | "公开JSON"
            | "变量"
            | "公开变量"
    )
}
