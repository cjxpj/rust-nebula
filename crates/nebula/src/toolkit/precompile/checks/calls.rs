//! 预编译检测：calls 类规则。

use crate::runtime::core::model::{BuildDic, BuildWarning, DicClass, InterfaceDecl, InterfaceImpl};
use crate::lang::syntax::parse_trigger_prefix;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::lang::parser::shared::{for_each_code_line, parse_return_type, text_box_open};
use super::vars::static_check_lines;
/// 报错：函数框默认参数写法 `变量:[函数=默认参数]` 已移除，统一写 `变量:[函数]`。
pub(crate) fn check_removed_func_default(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains("[函数=") {
            return;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || !a.value.trim().starts_with("[函数=") {
            return;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::GENERIC,
            "error",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            "`[函数=默认参数]` 已移除：函数框统一写 `变量:[函数]`".to_string(),
        ));
    });
}

/// 报错：函数框头 `变量:[函数]` 后加了空格（参数必须紧跟 `[函数]`）。
pub(crate) fn check_func_box_header_space(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || a.key.is_empty() {
            return;
        }
        let Some(rest) = a.value.strip_prefix("[函数]") else {
            return;
        };
        // 空参数（只写 `[函数]`）、只跟 `=>` 返回类型、行尾空白不报。
        let after = rest.trim_start();
        if after.is_empty() || after.starts_with("=>") || !rest.starts_with(char::is_whitespace) {
            return;
        }
        let pos = raw.find("[函数]").map(|p| p + "[函数]".len()).unwrap_or(0);
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::INVALID_FUNC_PARAM,
            "error",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::column_at(raw, pos),
            "`[函数]` 后不要加空格：参数紧跟标记（写 `变量:[函数]甲 乙`）".to_string(),
        ));
    });
}

/// 报错：`[...]` 里再写 `$...$`（嵌套调用已移除）。
pub(crate) fn check_nested_calls(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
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
        if let Some(pos) = nested_dollar_in_bracket(t) {
            // 赋值右值整段是 `[...]` 且去掉内部调用后仍是算式：运行期先展开调用再按方括号
            // 算术求值（如 `a:[$读 a b 0$+1]`），属于支持的写法，不报嵌套调用。
            if bracket_call_arith_assignment(t) {
                i += 1;
                continue;
            }
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::NESTED_CALL,
                "error",
                dic_path,
                (i + 1) as i64,
                crate::lang::diagnostic::indent_column(&lines[i]) + t[..pos].chars().count() as i64,
                "`$...$` 不能嵌套在 `[...]` 中：先写 `变量:$函数 参数$` 取结果，再在 `[...]` 里用 `%变量%` 参与运算",
            ));
        }
        i += 1;
    }
}

/// 赋值右值整段是 `[...]`，且去掉其中 `$...$` 调用后仍是算术 / 字符串表达式。
pub(crate) fn bracket_call_arith_assignment(line: &str) -> bool {
    let Some(a) = crate::lang::syntax::lex_assign(line) else {
        return false;
    };
    if a.op != crate::lang::syntax::AssignOp::Value {
        return false;
    }
    let v = a.value.trim();
    if !v.starts_with('[') || !v.ends_with(']') || v.len() < 2 {
        return false;
    }
    let inner = &v[1..v.len() - 1];
    let mut kept = String::new();
    crate::runtime::exec::interp::build_func_str(
        inner,
        |_| (String::new(), false),
        |s| {
            kept.push_str(s);
            (String::new(), false)
        },
    );
    !kept.trim().is_empty() && crate::runtime::num::count::is_string_or_arith_expr(&kept)
}

/// 返回行内第一个「内部含未转义 `$`」的 `[` 的字节下标。
pub(crate) fn nested_dollar_in_bracket(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        let open = i;
        let mut depth = 0usize;
        let mut j = i;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            match bytes[j] {
                b'[' => depth += 1,
                b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                b'$' => return Some(open),
                _ => {}
            }
            j += 1;
        }
        i = if j < bytes.len() { j + 1 } else { open + 1 };
    }
    None
}

/// 报错：函数头参数语法。
pub(crate) fn check_func_header_params(
    lines: &[String],
    structs: &HashMap<String, (usize, crate::lang::types::Type)>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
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
        // 函数框头：`变量:[函数]甲:整数 => 整数` 的参数 / 返回类型同样做编译期检查。
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::Value && !a.key.is_empty() {
                let rest = a
                    .value
                    .trim()
                    .strip_prefix(crate::lang::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"));
                if let Some(rest) = rest {
                    let header = crate::lang::syntax::parse_func_box_header(rest);
                    let spec = crate::runtime::core::inputs::parse_param_spec(&header.params);
                    if !header.params.trim().is_empty()
                        && spec.names.is_empty()
                        && spec.rest.is_none()
                    {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::INVALID_FUNC_PARAM,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::lang::diagnostic::indent_column(&lines[i]),
                            "函数框头只允许空格分隔的命名参数（如 `变量:[函数]甲 乙=默认值`），末尾变长参数写 `...名称`",
                        ));
                    }
                    for p in &spec.names {
                        let Some(ty) = p.ty.as_deref() else {
                            continue;
                        };
                        if let Err(e) = crate::lang::types::parse_type_in(ty, &header.type_params) {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::UNKNOWN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::lang::diagnostic::indent_column(&lines[i]),
                                format!("类型标注：{}", e),
                            ));
                        }
                    }
                    if let Some(ret) = &header.ret {
                        if ret.is_empty() {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::MISSING_RETURN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::lang::diagnostic::indent_column(&lines[i]),
                                "返回类型标注：`=>` 后缺少类型",
                            ));
                        } else if let Err(e) =
                            parse_return_type(ret, structs, i, &header.type_params)
                        {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::UNKNOWN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::lang::diagnostic::indent_column(&lines[i]),
                                format!("返回类型标注：{}", e),
                            ));
                        }
                    }
                    i += 1;
                    continue;
                }
            }
        }
        if t.starts_with('[') {
            let (category, _, param, name) = crate::lang::syntax::parse_trigger_prefix(t);
            let is_func = matches!(
                category.as_str(),
                "函数"
                    | "公开函数"
                    | "广播函数"
                    | "装饰器"
                    | "类型函数"
                    | "公开类型函数"
                    | "JSON"
                    | "公开JSON"
            );
            if is_func {
                if !param.is_empty() {
                    let spec = crate::runtime::core::inputs::parse_param_spec(&param);
                    let (_, type_params) = crate::lang::syntax::split_type_params(&name);
                    if spec.names.is_empty() && spec.rest.is_none() {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::INVALID_FUNC_PARAM,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::lang::diagnostic::indent_column(&lines[i]),
                            "函数头只允许空格分隔的命名参数（如 `[函数]名称 甲 乙=默认值`），末尾变长参数写 `...名称`",
                        ));
                    }
                    for p in &spec.names {
                        let Some(ty) = p.ty.as_deref() else {
                            continue;
                        };
                        if let Err(e) = crate::lang::types::parse_type_in(ty, &type_params) {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::UNKNOWN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::lang::diagnostic::indent_column(&lines[i]),
                                format!("类型标注：{}", e),
                            ));
                        }
                    }
                }
                if let (_, Some(ret)) = crate::lang::syntax::split_return_annotation(t) {
                    let (_, type_params) = crate::lang::syntax::split_type_params(&name);
                    if ret.is_empty() {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::MISSING_RETURN_TYPE,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::lang::diagnostic::indent_column(&lines[i]),
                            "返回类型标注：`=>` 后缺少类型",
                        ));
                    } else if let Err(e) = parse_return_type(&ret, structs, i, &type_params) {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::UNKNOWN_TYPE,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::lang::diagnostic::indent_column(&lines[i]),
                            format!("返回类型标注：{}", e),
                        ));
                    }
                }
            }
        }
        i += 1;
    }
}

/// 一行是否给 `name` 赋了非空值：普通赋值有非空右值，或复合赋值 / 原样文本等改写形态。
pub(crate) fn assigns_value(t: &str, name: &str) -> bool {
    let Some(a) = crate::lang::syntax::lex_assign(t) else {
        return false;
    };
    if !a.key.split(',').any(|k| k.trim() == name) {
        return false;
    }
    a.op != crate::lang::syntax::AssignOp::Value || !a.value.trim().is_empty()
}

/// 收集本词库可静态确认的可调用名：词条函数、函数框变量、函数指针变量。
pub(crate) fn collect_known_funcs(
    chajian_text: &HashMap<String, Vec<Arc<BuildDic>>>,
    lines: &[String],
) -> HashSet<String> {
    let mut names: HashSet<String> = HashSet::new();
    for (category, list) in chajian_text.iter() {
        // 装饰器不是运行时可调用函数，不能把 `$装饰器名$` 当成已知函数。
        if category == "装饰器" {
            continue;
        }
        for f in list {
            let name = f.trigger.trim();
            if !name.is_empty() {
                names.insert(name.to_string());
            }
        }
    }
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.key.is_empty() {
                return;
            }
            let v = a.value.trim();
            if v.starts_with(crate::lang::syntax::FUNC_OPEN) || v.starts_with("[函数") {
                names.insert(a.key.clone());
            }
        }
    });
    names
}

/// 内置 / 语法层特判的调用名（不经 funcs 注册表也要放行）。
pub(crate) fn is_system_call(name: &str) -> bool {
    matches!(
        name,
        "创建JSON"
            | "广播"
            | "引入"
            | "调用"
            | "函数"
            | "执行函数"
            | "执行词库"
            | "执行词库文件"
            | "执行词库函数"
            | "执行网页词库"
            | "执行网页词库文件"
            | "执行PHP网页词库"
            | "执行PHP网页词库文件"
            | "全局变量"
            | "临时写"
            | "临时读"
            | "重定向触发词"
            | "继续执行"
            | "跳行"
            | "回调"
            | "STOP"
            | "获取上传字节"
            | "获取上传文件"
            | "断开连接"
    )
}

/// 返回一行里所有 $...$ 段的内层文本与起始字节下标（不处理嵌套）。
pub(crate) fn dollar_spans(line: &str) -> Vec<(usize, String)> {
    let b = line.as_bytes();
    let mut marks: Vec<usize> = Vec::new();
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
        if bs % 2 == 0 {
            marks.push(i);
        }
    }
    let mut out = Vec::new();
    for pair in marks.chunks(2) {
        if pair.len() == 2 {
            out.push((pair[0], line[pair[0] + 1..pair[1]].to_string()));
        }
    }
    out
}

pub(crate) fn check_undefined_funcs(
    lines: &[String],
    known: &HashSet<String>,
    dic_path: &str,
    owner: Option<&str>,
    warnings: &mut Vec<BuildWarning>,
) {
    let checked = static_check_lines(lines);
    let mut reported: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |idx, raw| {
        if !checked.get(idx).copied().unwrap_or(true) {
            return;
        }
        let t = raw.trim();
        if t.starts_with(">") {
            return;
        }
        // `变量:new $类名 参数...$` 的 `$...$` 是构造段，不是函数调用。
        let ctor = crate::lang::syntax::new_ctor_open(t);
        for (pos, inner) in dollar_spans(t) {
            if ctor == Some(pos) {
                continue;
            }
            let Some(first) = inner.split_whitespace().next() else {
                continue;
            };
            if first.contains('.') {
                // 链式类型方法 `$变量.方法.方法$` 一期不支持：split_once('.') 会把
                // 方法名整体当成 `方法.方法`，只能明确报错而不是运行期静默落空。
                if let Some((head, member)) = first.split_once('.') {
                    if member.contains('.')
                        && !head.is_empty()
                        && head.chars().all(|c| c.is_alphanumeric() || c == '_')
                        && !head.chars().next().is_some_and(|c| c.is_ascii_digit())
                    {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::TYPE_METHOD_MISSING,
                            "error",
                            dic_path,
                            (idx + 1) as i64,
                            crate::lang::diagnostic::column_at(
                                raw,
                                raw.len() - raw.trim_start().len() + pos,
                            ),
                            format!(
                                "`${}$` 是链式类型方法调用：一期不支持，请先把 `{}.{}` 的结果赋给中间变量",
                                first,
                                head,
                                member.split('.').next().unwrap_or("")
                            ),
                        ));
                    }
                }
                continue;
            }
            if first.is_empty()
                || first.contains('%')
                || !first.chars().all(|c| c.is_alphanumeric() || c == '_')
                || first.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                continue;
            }
            if is_system_call(first)
                || known.contains(first)
                || crate::builtins::has_func_owned(first, owner)
                || !reported.insert(first.to_string())
            {
                continue;
            }
            let target = first.strip_prefix('!').unwrap_or(first);
            let mut msg = format!(
                "`${}$` 既不是本词库函数，也不是内置函数：运行期会原样输出 `$...$`；动态函数名 / 插件扩展函数可忽略本提示",
                first
            );
            let mut cands: Vec<String> = known.iter().cloned().collect();
            cands.extend(
                crate::builtins::list_funcs_owned(owner)
                    .into_iter()
                    .map(|(n, _)| n),
            );
            if let Some(near) =
                crate::lang::diagnostic::nearest_name(target, cands.iter().map(|s| s.as_str()))
            {
                msg.push_str(&format!("；是否想写 `${}$`？", near));
            }
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::UNDEFINED_FUNC,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + pos),
                msg,
            ));
        }
    });
}

/// 收集本词库函数声明的参数上限：名字 → 每个声明的（最多参数个数、是否无上限）。
pub(crate) fn collect_local_arity(lines: &[String]) -> HashMap<String, Vec<(usize, bool)>> {
    let mut out: HashMap<String, Vec<(usize, bool)>> = HashMap::new();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        // 函数框头也声明参数上限：`变量:[函数]甲 乙` 与 `[函数]名 甲 乙` 同样检查。
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::Value && !a.key.is_empty() {
                let rest = a
                    .value
                    .trim()
                    .strip_prefix(crate::lang::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"));
                if let Some(rest) = rest {
                    let header = crate::lang::syntax::parse_func_box_header(rest);
                    let spec = crate::runtime::core::inputs::parse_param_spec(&header.params);
                    if !header.params.trim().is_empty()
                        && spec.names.is_empty()
                        && spec.rest.is_none()
                    {
                        // 非法参数写法由 NEB0018 报，不参与实参个数检查。
                        return;
                    }
                    if !header.params.trim().is_empty() {
                        let sig = match spec.max {
                            None => (0, true),
                            Some(max) => (max, false),
                        };
                        out.entry(a.key.clone()).or_default().push(sig);
                    }
                    return;
                }
            }
        }
        if !t.starts_with('[') {
            return;
        }
        let (category, class, param, name) = parse_trigger_prefix(t);
        if !matches!(category.as_str(), "函数" | "公开函数" | "JSON" | "公开JSON")
            || !class.is_empty()
        {
            return;
        }
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let sig = match crate::runtime::core::inputs::parse_param_spec(&param).max {
            None => (0, true),
            Some(max) => (max, false),
        };
        out.entry(name.to_string()).or_default().push(sig);
    });
    out
}

/// 实参个数检查：$函数 参数...$ 超过声明上限时运行期会报「参数数量错误」。
pub(crate) fn check_too_many_args(
    lines: &[String],
    arity: &HashMap<String, Vec<(usize, bool)>>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if arity.is_empty() {
        return;
    }
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::RawText {
                return;
            }
        }
        // `变量:new $类名 参数...$` 的 `$...$` 是构造段，不按普通函数检查参数上限。
        let ctor = crate::lang::syntax::new_ctor_open(t);
        for (start, end) in crate::runtime::exec::interp::func_spans(t) {
            if ctor == start.checked_sub(1) {
                continue;
            }
            let inner = &t[start..end];
            let args = crate::runtime::exec::interp::split_with_escape(inner);
            let Some(first) = args.first() else {
                continue;
            };
            let name = first.strip_prefix('!').unwrap_or(first);
            if name.is_empty()
                || name.contains('.')
                || name.contains('%')
                || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            let argc = args.len() - 1;
            let Some(sigs) = arity.get(name) else {
                continue;
            };
            let Some((max, unlimited)) = sigs.first() else {
                continue;
            };
            if *unlimited || argc <= *max {
                continue;
            }
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::TOO_MANY_ARGS,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + start),
                format!(
                    "`${}$` 传了 {} 个参数，但声明最多 {} 个：运行期会报「参数数量错误」（声明处写 `[函数]名 参数1 参数2`）",
                    name, argc, max
                ),
            ));
        }
    });
}

/// 编译期校验 `[实现:类]接口`：方法存在、参数个数与返回类型一致。
pub(crate) fn check_interface_impls(
    interfaces: &HashMap<String, InterfaceDecl>,
    interface_impls: &[InterfaceImpl],
    class: &HashMap<String, Arc<DicClass>>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for imp in interface_impls {
        for iface_name in &imp.interfaces {
            let Some(iface) = interfaces.get(iface_name) else {
                let msg = if class.contains_key(iface_name) {
                    format!(
                        "接口实现校验：类「{}」的「{}」是类而不是接口",
                        imp.class, iface_name
                    )
                } else {
                    format!(
                        "接口实现校验：类「{}」实现了未知接口「{}」",
                        imp.class, iface_name
                    )
                };
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::INTERFACE_UNKNOWN,
                    "error",
                    dic_path,
                    imp.line,
                    1,
                    msg,
                ));
                continue;
            };
            for method in &iface.methods {
                let Some(entry) = crate::runtime::core::model::class_find_method(class, &imp.class, &method.name)
                else {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::INTERFACE_METHOD_MISSING,
                        "error",
                        dic_path,
                        imp.line,
                        1,
                        format!(
                            "接口实现校验：类「{}」未实现接口「{}」的方法「{}」",
                            imp.class, iface.name, method.name
                        ),
                    ));
                    continue;
                };
                let actual = crate::runtime::core::inputs::parse_param_spec(entry.param_rule.as_str()).max;
                if let Some(expected) = method.params {
                    let actual_num = actual.unwrap_or(usize::MAX);
                    if actual_num != expected {
                        let actual_text = actual
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "不限".to_string());
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
                            "error",
                            dic_path,
                            imp.line,
                            1,
                            format!(
                                "接口实现校验：类「{}」实现接口「{}」的方法「{}」参数个数不符：期望 {}，实际 {}",
                                imp.class, iface.name, method.name, expected, actual_text
                            ),
                        ));
                    }
                }
                if let Some(raw) = &method.ret_type {
                    match crate::lang::types::parse_type(raw) {
                        Err(e) => warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
                            "error",
                            dic_path,
                            imp.line,
                            1,
                            format!(
                                "接口实现校验：接口「{}」的方法「{}」返回类型无效：{}",
                                iface.name, method.name, e
                            ),
                        )),
                        Ok(expected_ty) => match &entry.ret_type {
                            Some(actual_ty) if actual_ty == &expected_ty => {}
                            Some(actual_ty) => warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
                                "error",
                                dic_path,
                                imp.line,
                                1,
                                format!(
                                    "接口实现校验：类「{}」实现接口「{}」的方法「{}」返回类型不符：期望 {}，实际 {}",
                                    imp.class,
                                    iface.name,
                                    method.name,
                                    expected_ty.display(),
                                    actual_ty.display()
                                ),
                            )),
                            None => warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
                                "error",
                                dic_path,
                                imp.line,
                                1,
                                format!(
                                    "接口实现校验：类「{}」实现接口「{}」的方法「{}」返回类型不符：期望 {}，实际 未标注",
                                    imp.class,
                                    iface.name,
                                    method.name,
                                    expected_ty.display()
                                ),
                            )),
                        },
                    }
                }
            }
        }
    }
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

    /// API 词库的请求级上传 / WS 函数由引擎注入，不报未定义函数（路径不限 public/）。
    #[test]
    fn api_dict_allows_web_context_functions() {
        crate::init();
        let src = "\n[f]main\n文件:$获取上传文件 file$\n字节:$获取上传字节 file$\n$断开连接$\n";
        let lines: Vec<String> = src.lines().map(|s| s.to_string()).collect();
        let w = crate::lang::parser::build_dic("private/路由/接口.n", &lines).warnings;
        assert!(!has_code(&w, crate::lang::diagnostic::code::UNDEFINED_FUNC), "{:?}", w);
    }

    /// 未定义函数：本词库函数 / 内置函数 / 方法调用 / 函数框变量都不报。
    #[test]
    fn undefined_func_warns_for_unknown_only() {
        let src = r#"框:[函数]

    结束
    [函数]已知
    好

    [函数]入口
    $已知$
    $JSON解析 1$
    $实例.方法 1$
    $框$"
    $不存在 1$
    "#;
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::UNDEFINED_FUNC)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告 不存在：{:?}", hits);
        assert!(hits[0].text.contains("不存在"), "{}", hits[0].text);
        assert!(!has_code(&w, crate::lang::diagnostic::code::UNCLOSED_DOLLAR));
    }
}
