//! 解析与预编译检测共用的行扫描 / JSON 结构类型工具。

use crate::syntax::valid_import_alias;
use crate::util::val_text_test;
use std::collections::HashMap;
/// 若该行开启文本框（""" / '''，可带变量名前缀），返回（定界符, 变量名）； 变量名为空表示无变量名的普通输出框。
pub(crate) fn text_box_open(line: &str) -> Option<(&'static str, String)> {
    if line.starts_with("\"\"\"") {
        return Some(("\"\"\"", String::new()));
    }
    if line.starts_with("'''") {
        return Some(("'''", String::new()));
    }
    let (op, vp, vs) = val_text_test(line);
    if op == Some(crate::syntax::AssignOp::Value) {
        if vs.starts_with("\"\"\"") {
            return Some(("\"\"\"", vp));
        }
        if vs.starts_with("'''") {
            return Some(("'''", vp));
        }
    }
    None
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
            let (category, _class, param, name) = crate::syntax::parse_trigger_prefix(t);
            match category.as_str() {
                "JSON" | "公开JSON" => {
                    out.insert(name);
                }
                "函数" | "公开函数" | "广播函数" | "装饰器" | "类型函数" | "公开类型函数" => {
                    if !param.is_empty() {
                        let spec = crate::inputs::parse_param_spec(&param);
                        for p in spec.names {
                            out.insert(p.name);
                        }
                        if let Some(rest) = spec.rest {
                            out.insert(rest.name);
                        }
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
                    crate::syntax::parse_trigger_prefix(&t);
                if category == "公开JSON" && param.is_empty() {
                    out.insert(struct_name);
                }
            }
        }
    }
}

/// 多行数据块的闭合符：结构块 / 结构体数组块。
pub(crate) fn data_block_closer(t: &str) -> Option<char> {
    if let Some(kind) = crate::syntax::struct_block_open(t) {
        return Some(kind.closer());
    }
    if let Some(a) = crate::syntax::lex_assign(t) {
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
    let Some(a) = crate::syntax::lex_assign(t) else {
        return false;
    };
    let v = a.value.trim_start();
    v.starts_with('{') || v.starts_with('[') || v.starts_with("@{") || v.starts_with("@[")
}

/// 解析返回类型：先按内置类型，再按**先声明**的 `[JSON]` 结构体名。
///
/// 返回类型不再接受内联 `{...}`：结构化返回写 `=> 结构体名`，只校验 JSON 写 `=> JSON`。
pub(crate) fn parse_return_type(
    raw: &str,
    structs: &HashMap<String, (usize, crate::types::Type)>,
    at: usize,
    vars: &[String],
) -> Result<crate::types::Type, String> {
    let s = raw.trim();
    // 顶层逗号声明多值返回：`=> 文本, 整数`；每项各自支持内置类型 / 结构体名。
    let groups = crate::inputs::split_top_level(s, ',');
    if groups.len() > 1 {
        let mut ts = Vec::with_capacity(groups.len());
        for group in groups {
            ts.push(parse_return_type(group, structs, at, vars)?);
        }
        return Ok(crate::types::Type::Tuple(ts));
    }
    if s.is_empty() {
        return Err("类型为空".to_string());
    }
    if s.starts_with('{') {
        return Err(
            "返回类型不再支持内联 `{...}`；请用 `[JSON]` 结构体名（`=> 用户`）或 `=> JSON`"
                .to_string(),
        );
    }
    if let Ok(t) = crate::types::parse_type_in(s, vars) {
        return Ok(t);
    }
    match structs.get(s) {
        Some((pos, ty)) if *pos < at => Ok(ty.clone()),
        Some(_) => Err(format!("结构体「{}」必须先声明（放在使用它的函数之前）", s)),
        None => Err(format!("未知类型：{}", s)),
    }
}

/// `[JSON]` 正文的字段分隔：`键::值` 按字符串写入，`键:值` 按类型写入。
/// 返回（键, 值, 是否字符串）。
pub(crate) fn split_json_field(line: &str) -> Option<(&str, &str, bool)> {
    let colon = line.find(':')?;
    if line[colon..].starts_with("::") {
        Some((&line[..colon], &line[colon + 2..], true))
    } else {
        Some((&line[..colon], &line[colon + 1..], false))
    }
}

/// `[JSON]` 正文是否还在用旧写法：`键=值` / `键:=值`（已统一为 `键::值` / `键:值`）。
pub(crate) fn json_field_uses_old_syntax(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.starts_with("//") {
        return false;
    }
    match (t.find(':'), t.find('=')) {
        (Some(c), Some(e)) => e < c || e == c + 1,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// `[JSON]` 正文里的字段类型声明：`键:@结构体` / `键:@[]结构体` / `键:@{}` / `键:@[]`，
/// 以及可缺省写法 `键:?@…`（只声明类型，不产生值）。
pub(crate) fn json_struct_type_decl(line: &str) -> bool {
    let t = line.trim();
    let Some(colon) = t.find(':') else {
        return false;
    };
    if t[colon..].starts_with("::") {
        return false;
    }
    let value = t[colon + 1..].trim();
    let value = value.strip_prefix('?').map(str::trim_start).unwrap_or(value);
    value.starts_with('@')
}

/// `[JSON]` 正文里的可缺省字段声明：`键:?`（只声明键，不产生值；未赋值时不出现）。
pub(crate) fn json_optional_field_decl(line: &str) -> bool {
    let t = line.trim();
    let Some(colon) = t.find(':') else {
        return false;
    };
    if t[colon..].starts_with("::") {
        return false;
    }
    t[colon + 1..].trim() == "?"
}

/// 解析 `@结构体` / `@[]结构体` 声明，返回该字段对应的结构体 / 结构体数组类型。
pub(crate) fn json_struct_ref_type(
    value: &str,
    structs: &HashMap<String, (usize, crate::types::Type)>,
) -> Option<crate::types::Type> {
    use crate::types::Type;
    let v = value.trim();
    let (is_list, name) = match v.strip_prefix("@[]") {
        Some(rest) => (true, rest.trim()),
        None => (false, v.strip_prefix('@')?.trim()),
    };
    if name.is_empty() {
        return None;
    }
    let ty = structs.get(name)?.1.clone();
    Some(if is_list {
        Type::List(Box::new(ty))
    } else {
        ty
    })
}

/// 把 `键=值` / `键:=值` 的默认值推断成字段类型（`=` 视为文本，`:=` 按 JSON 值）。
pub(crate) fn json_default_type(value: &str, as_string: bool) -> crate::types::Type {
    use crate::types::Type;
    if as_string {
        return Type::Text;
    }
    match serde_json::from_str::<serde_json::Value>(value.trim()) {
        Ok(serde_json::Value::Null) => Type::Null,
        Ok(serde_json::Value::Bool(_)) => Type::Bool,
        Ok(serde_json::Value::Number(n)) => {
            if n.is_i64() || n.is_u64() {
                Type::Int
            } else {
                Type::Float
            }
        }
        Ok(serde_json::Value::String(_)) => Type::Text,
        Ok(serde_json::Value::Array(_)) => Type::List(Box::new(Type::Any)),
        Ok(serde_json::Value::Object(_)) => Type::Map(Box::new(Type::Text), Box::new(Type::Any)),
        Err(_) => Type::Text,
    }
}

pub(crate) fn insert_struct_field(
    fields: &mut Vec<(String, crate::types::Type)>,
    path: &[&str],
    ty: crate::types::Type,
) {
    use crate::types::Type;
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

/// 解析一段 `[JSON]` 字段声明；`nested` 为真时读到单独的 `}` 为止。
///
/// 值写法：`键:?` 可缺省；`键:@{}` / `键:?@{}` 内联对象结构（可换行写成 `键:?@{ … }`）；
/// `键:@[]` 对象数组；`键:@名称` / `键:@[]名称` 引用已声明结构体；其余按默认值推断。
fn parse_json_field_block(
    lines: &[String],
    i: &mut usize,
    structs: &HashMap<String, (usize, crate::types::Type)>,
    nested: bool,
) -> Vec<(String, crate::types::Type)> {
    use crate::types::Type;
    let mut fields: Vec<(String, Type)> = Vec::new();
    while *i < lines.len() {
        let body = lines[*i].trim();
        if body.is_empty() {
            if nested {
                *i += 1;
                continue;
            }
            break;
        }
        if nested && body == "}" {
            *i += 1;
            break;
        }
        if body.starts_with("//") {
            *i += 1;
            continue;
        }
        let Some((key, value, as_string)) = split_json_field(body) else {
            *i += 1;
            continue;
        };
        let path: Vec<&str> = key
            .trim()
            .split('.')
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != "[]")
            .collect();
        if path.is_empty() {
            *i += 1;
            continue;
        }
        if as_string {
            insert_struct_field(&mut fields, &path, Type::Text);
            *i += 1;
            continue;
        }
        let (optional, rest) = match value.trim().strip_prefix('?') {
            Some(r) => (true, r.trim_start()),
            None => (false, value.trim()),
        };
        let mut consumed = false;
        let base = if rest.is_empty() {
            Type::Any
        } else if rest == "@{}" {
            Type::Record(Vec::new())
        } else if rest == "@{" {
            // 多行内联结构块：递归读取字段声明，闭合行 `}` 由递归消耗。
            *i += 1;
            consumed = true;
            Type::Record(parse_json_field_block(lines, i, structs, true))
        } else if rest == "@[]" {
            // 对象数组：元素必须是对象，但不细校验对象里的字段。
            Type::List(Box::new(Type::Record(Vec::new())))
        } else {
            json_struct_ref_type(rest, structs).unwrap_or_else(|| json_default_type(rest, false))
        };
        let ty = if optional {
            Type::Optional(Box::new(base))
        } else {
            base
        };
        insert_struct_field(&mut fields, &path, ty);
        if !consumed {
            *i += 1;
        }
    }
    fields
}

/// 收集 `[JSON]名称` 定义的结构体字段类型（附定义行号），供 `=> 名称` 返回类型引用。
pub(crate) fn collect_json_struct_types(
    lines: &[String],
) -> HashMap<String, (usize, crate::types::Type)> {
    use crate::types::Type;
    let mut out: HashMap<String, (usize, Type)> = HashMap::new();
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
        let (category, class, param, name) = crate::syntax::parse_trigger_prefix(t);
        if !matches!(category.as_str(), "JSON" | "公开JSON")
            || !class.is_empty()
            || !param.is_empty()
        {
            i += 1;
            continue;
        }
        let def_line = i;
        i += 1;
        let fields = parse_json_field_block(lines, &mut i, &out, false);
        out.insert(name.trim().to_string(), (def_line, Type::Record(fields)));
    }
    out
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
    // 另外兼容按程序目录解析出的库属主。
    crate::layout::is_library_path(path) || crate::imports::lib_owner_from_path(path).is_some()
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
pub(crate) fn is_code_entry(head: &crate::syntax::EntryHead) -> bool {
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
