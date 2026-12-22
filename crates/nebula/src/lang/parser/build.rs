//! 词库构建入口：把行文本解析为 `BuildValue`。

use crate::runtime::dict::imports::ImportStack;
use crate::runtime::core::model::{
    BuildDic, BuildValue, BuildWarning, DicClass, EnumDecl, EnumVariant, InterfaceDecl,
    InterfaceImpl, InterfaceMethod, HEADER_TRIGGER,
};
use crate::lang::syntax::is_any_entry_head_line;
use crate::lang::syntax::{first_head_like_line, parse_import_line, parse_trigger_prefix};
use crate::runtime::core::value::Val;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::shared::{
    auto_import_alias, collect_json_structs, is_library_path, is_websocket_session_path,
    parse_return_type, same_library_root, text_box_open, MAX_INDENT_ISSUES,
};
use crate::toolkit::precompile::checks::{
    check_bare_bracket_assign, check_block_before_return, check_bracket_spaces,
    check_calc_bracket_shortcut, check_compound_shortcut, check_cond_bracket_group,
    check_default_if_ternary,
    check_empty_var_reads, check_finally_usage, check_func_box_header_space,
    check_func_header_params, check_if_condition_spaces, check_import_outside_header,
    check_interface_impls, check_json_member_shortcut, check_json_read_shortcut,
    check_lib_var_decls, check_loop_count_required, check_match_blocks,
    check_member_after_struct_block, check_nested_calls, check_nested_if_merge,
    check_output_before_return, check_private_lib_var_reads, check_redundant_alias_assign,
    check_redundant_assign_output, check_redundant_empty_decl, check_regex_char_class,
    check_removed_func_default, check_same_value_assigns, check_struct_block_field_merge,
    check_struct_copy_append, check_tail_block_close, check_tail_return, check_too_many_args,
    check_trigger_anchor, check_true_compare, check_unclosed_dollar, check_undefined_funcs,
    check_undefined_vars, check_unknown_struct_ref, check_unused_vars, collect_known_funcs,
    collect_local_arity, collect_var_scope, warn_text_box_json,
};
/// Nebula2归一化，并把块结构诊断并入编译告警。
pub(crate) fn normalize_indent_body(
    text: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) -> (Vec<String>, Vec<i64>) {
    check_if_condition_spaces(text, line_nums, dic_path, warnings);
    let (out, nums, issues) =
        crate::lang::syntax::normalize_expanded_if(text, line_nums, fallback_line, Vec::new());
    check_loop_count_required(&out, &nums, dic_path, warnings);
    check_finally_usage(&out, &nums, dic_path, warnings);
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut merged: Vec<(i64, String)> = Vec::new();
    for it in issues {
        if seen.insert(it.text.clone()) {
            merged.push((it.line, it.text));
        }
    }
    if merged.len() > MAX_INDENT_ISSUES {
        let extra = merged.len() - MAX_INDENT_ISSUES;
        let last_line = merged.last().map(|(l, _)| *l).unwrap_or(fallback_line);
        merged.truncate(MAX_INDENT_ISSUES);
        merged.push((last_line, format!("另有 {extra} 处块结构问题未逐条列出")));
    }
    for (line, text) in merged {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::INDENT_IF_INDENT,
            "error",
            dic_path,
            line,
            1,
            text,
        ));
    }
    (out, nums)
}

/// 把整行 `广播 $名称 参数...$` 语句改写为内部调用 `$广播 名称 参数...$`。
/// 注释块与 `"""` / `'''` 文本框内容原样保留。
pub(crate) fn rewrite_broadcast_calls(lines: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut in_comment = false;
    let mut text_delim: Option<String> = None;
    for line in lines {
        let t = line.trim();
        if let Some(delim) = text_delim.as_deref() {
            if t == delim {
                text_delim = None;
            }
            out.push(line.clone());
            continue;
        }
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            out.push(line.clone());
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            out.push(line.clone());
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            text_delim = Some(delim.to_string());
            out.push(line.clone());
            continue;
        }
        out.push(rewrite_broadcast_line(line));
    }
    out
}

/// 单行改写：只认缩进后的整行 `广播 $...$`，其余行原样返回。
pub(crate) fn rewrite_broadcast_line(line: &str) -> String {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix("广播") else {
        return line.to_string();
    };
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return line.to_string();
    }
    let Some(inner) = rest
        .trim_start()
        .strip_prefix('$')
        .and_then(|s| s.strip_suffix('$'))
    else {
        return line.to_string();
    };
    let inner = inner.trim();
    if inner.is_empty() {
        return line.to_string();
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    format!("{indent}$广播 {inner}$")
}

#[derive(Default)]
pub(crate) struct ClassBuild {
    pub(crate) funcs: HashMap<String, Vec<Arc<BuildDic>>>,
    pub(crate) fn_map: HashMap<String, crate::runtime::core::model::NasFunc>,
}

/// 编译词库源码为 BuildValue（发布模式：剥离 [测试] 词条）。
pub fn build_dic(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut stack = ImportStack::new(&crate::base::paths::private_root_rel(dic_path));
    build_dic_opts(dic_path, lines, false, &mut stack)
}

/// 编译词库源码为 BuildValue；keep_tests 为真时保留 [测试] 词条（测试运行器专用）。
pub fn build_dic_with_tests(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut stack = ImportStack::new(&crate::base::paths::private_root_rel(dic_path));
    build_dic_opts(dic_path, lines, true, &mut stack)
}

/// 在既有引入链上编译子词库：循环引入检测与深度计数跨嵌套编译共享。
pub(crate) fn build_dic_with_stack(
    dic_path: &str,
    lines: &[String],
    stack: &mut ImportStack,
) -> BuildValue {
    build_dic_opts(dic_path, lines, false, stack)
}

/// 解析接口成员签名：`方法`、`方法 参数1 参数2`，可带 `=> 类型`。
pub(crate) fn parse_interface_method(line: &str) -> Option<InterfaceMethod> {
    let t = line.trim();
    if t.is_empty() || t.starts_with("//") || t.starts_with("/*") {
        return None;
    }
    let (head, ret) = crate::lang::syntax::split_return_annotation(t);
    let head = head.trim();
    if head.is_empty() {
        return None;
    }
    let (raw_name, params) = crate::lang::syntax::split_param_suffix(head);
    let name = raw_name.trim();
    if name.is_empty() || name.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let params = if params.trim().is_empty() {
        None
    } else {
        Some(
            crate::runtime::core::inputs::split_top_level_ws(&params)
                .into_iter()
                .filter(|p| !p.trim().is_empty() && *p != "..")
                .count(),
        )
    };
    let ret_type = ret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(InterfaceMethod {
        name: name.to_string(),
        params,
        ret_type,
    })
}

/// 解析枚举变体行：`变体` 或 `变体 字段1 字段2`（字段为载荷名，按位置接收参数）。
pub(crate) fn parse_enum_variant(line: &str) -> Result<EnumVariant, String> {
    let parts: Vec<&str> = crate::runtime::core::inputs::split_top_level_ws(line)
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .collect();
    let Some(name) = parts.first().map(|s| s.trim()) else {
        return Err("枚举变体不能为空".to_string());
    };
    if !valid_enum_ident(name) {
        return Err(format!(
            "变体名「{}」不合法：只能包含字母、数字、下划线",
            name
        ));
    }
    let mut fields: Vec<String> = Vec::new();
    for field in &parts[1..] {
        let field = field.trim();
        if !valid_enum_ident(field) {
            return Err(format!(
                "载荷字段名「{}」不合法：只能包含字母、数字、下划线",
                field
            ));
        }
        if fields.iter().any(|f| f == field) {
            return Err(format!("变体「{}」的载荷字段「{}」重复", name, field));
        }
        fields.push(field.to_string());
    }
    Ok(EnumVariant {
        name: name.to_string(),
        fields,
    })
}

/// 枚举名 / 变体名 / 载荷字段名允许的字符。
pub(crate) fn valid_enum_ident(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

pub(crate) fn build_dic_opts(
    dic_path: &str,
    lines: &[String],
    keep_tests: bool,
    stack: &mut ImportStack,
) -> BuildValue {
    let mut warnings: Vec<BuildWarning> = Vec::new();
    // 直接加载库内文件（自启动库、路由词库、单文件检查）时也要比对库根适配版本。
    stack.check_library_adapter(dic_path, dic_path);
    // 枚举穷尽性检查在文件末尾做（此时枚举表完整），但要用**原始**源码行：
    // 块展开会重排缩进并把 `结束` 改写成注释，那份文本已经看不出分支结构。
    let raw_lines: Vec<String> = lines.to_vec();
    // 源码行按原始行号取原文：块展开会丢弃注释 / 闭合行并重排缩进，不能再用下标回查原文。
    let source_line = |no: i64| -> &str {
        raw_lines
            .get((no.max(1) - 1) as usize)
            .map(|s| s.as_str())
            .unwrap_or("")
    };
    // 函数框头空格的检查要用原始行：展开阶段会把 `[函数]` 改写成内部标记并丢掉空格。
    check_func_box_header_space(&raw_lines, dic_path, &mut warnings);
    // 文件末尾多余的闭合行（`如果尾` / `结束`）：文件末尾开着的块会自动收尾。
    check_tail_block_close(&raw_lines, dic_path, &mut warnings);
    // 源码块写法：先统一展开（判断块用 `如果尾`、其它块用 `结束`），文件末尾缺失的闭合行按隐式收尾。
    let expanded_end;
    let expanded_nums: Vec<i64>;
    let base_lines: &[String] = if crate::lang::syntax::has_block_syntax(lines) {
        let expansion = crate::lang::syntax::expand_end_blocks_full(lines, &[]);
        for (line, text) in expansion.issues {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::INDENT_IF_INDENT,
                "error",
                dic_path,
                line,
                1,
                text,
            ));
        }
        // 块没闭合就写了词条头：词条头与正文会被并进块里，运行期这些词条不存在。
        for (entry_line, header_line) in expansion.entries_in_block {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::ENTRY_IN_BLOCK,
                "warning",
                dic_path,
                entry_line,
                crate::lang::diagnostic::indent_column(source_line(entry_line)),
                format!(
                    "块未闭合就遇到词条头：第 {} 行的块一直延伸到这里，该词条及其正文会被并进块里（运行期不存在）",
                    header_line
                ),
            ));
        }
        expanded_end = expansion.lines;
        expanded_nums = expansion.line_nums;
        &expanded_end
    } else {
        expanded_nums = (1..=lines.len() as i64).collect();
        lines
    };
    // `广播 $名称 参数...$` 统一改写为内部调用 `$广播 名称 参数...$`，其余检查只看改写后的行。
    let rewritten_lines = rewrite_broadcast_calls(base_lines);
    let lines: &[String] = &rewritten_lines;
    let line_nos: &[i64] = &expanded_nums;
    let mut import_aliases: HashSet<String> = HashSet::new();
    let mut module_names: HashSet<String> = HashSet::new();
    let source_lib: Option<Arc<str>> = crate::runtime::dict::runner::lib_name_of_path(dic_path).map(Arc::from);
    let mut resources: HashMap<String, crate::runtime::core::value::Value> = HashMap::new();
    let once_resources: HashSet<String> = HashSet::new();
    // 装饰器收集的函数指针列表：(所属库, 变量名, 函数名)，含本文件与引入文件的合并结果。
    let mut deco_vars: Vec<(Option<String>, String, Vec<String>)> = Vec::new();
    let mut resource_block: Option<bool> = None;
    let mut dic_text: Vec<Arc<BuildDic>> = Vec::new();
    let mut chajian_text: HashMap<String, Vec<Arc<BuildDic>>> = HashMap::new();
    let mut class_text: HashMap<String, ClassBuild> = HashMap::new();
    let mut interfaces: HashMap<String, InterfaceDecl> = HashMap::new();
    let mut interface_impls: Vec<InterfaceImpl> = Vec::new();
    let mut interface_mode: Option<String> = None;
    let mut enums: HashMap<String, EnumDecl> = HashMap::new();
    let mut local_enums: HashSet<String> = HashSet::new();
    let mut enum_mode: Option<String> = None;

    let mut dic_trigger = String::new();
    let mut dic_trigger_line: i64 = 0;
    let mut dic_texts: Vec<String> = Vec::new();
    let mut dic_text_line_nums: Vec<i64> = Vec::new();

    let mut neibu = false;
    let mut special = String::new();
    // 已移除的旧词条（如 `[成员]`）：正文照常吞掉，但不注册任何条目。
    let mut dropped_entry = false;
    let mut build_category = String::new();

    let mut chajian = false;
    let mut runheadtext: Vec<String> = Vec::new();
    let mut runhead_line_nums: Vec<i64> = Vec::new();
    let mut runhead;
    let mut zhushi = false;
    let mut class_n = String::new();
    let mut f_header_name = String::new();
    let mut f_param_rule = String::new();
    // `[装饰器:变量名]名称`：装饰器局部变量名，执行正文前写入当前函数指针。
    let mut f_pointer_var: Option<String> = None;
    let mut f_ret_type: Option<crate::lang::types::Type> = None;
    let mut f_type_params: Vec<String> = Vec::new();
    let mut json_const = false;
    let mut json_public = false;
    let mut json_fields: HashMap<String, Vec<(String, crate::lang::types::Type)>> = HashMap::new();
    // 本词库可见的全部结构体名（含引入库私有结构体）：只用于阻止函数内隐式赋值覆盖常量。
    let mut json_names: HashSet<String> = HashSet::new();
    let mut public_json: HashMap<String, Vec<(bool, String)>> = HashMap::new();
    // `[JSON]` 常量正文先收集，循环结束后按结构体依赖顺序写入头部：
    // 默认值 `键:@结构体` 要求被复制的结构体已经存在。
    let mut pending_json_consts: Vec<(String, Vec<(String, i64)>)> = Vec::new();

    let mut pending_comment: Vec<String> = Vec::new();
    let mut pending_decorators: Vec<crate::runtime::core::model::DecoratorCall> = Vec::new();
    // `//@注册 类名.方法`：紧邻下一个顶层函数时注入该类，构建后统一注册。
    let mut pending_registrations: Vec<(String, i64)> = Vec::new();
    // (原函数名, 注册目标, 指令行号)：装饰器求值后按替换后的实现注册。
    let mut registration_regs: Vec<(String, String, i64)> = Vec::new();
    // `//@注入 目标 [别名 名]`：紧邻下一个顶层函数时登记，构建后生成注入记录。
    let mut pending_injections: Vec<(String, i64)> = Vec::new();
    let mut injection_regs: Vec<(String, String, i64)> = Vec::new();
    let mut local_injections: Vec<crate::runtime::core::model::FuncInjection> = Vec::new();
    // 头部 `$引入` 的别名 / 库名 → 库名映射，用于判定 `//@注入 C` / `//@注入 C.A`。
    let mut imported_lib_targets: HashMap<String, String> = HashMap::new();
    // 本文件声明的库作用域函数列表变量：`.A=函数列表` / `pub .A=函数列表`。
    let mut func_list_vars: HashSet<String> = HashSet::new();
    for raw in lines.iter() {
        if let Some((v, _)) = crate::lang::syntax::lex_func_list_decl(raw) {
            func_list_vars.insert(v);
        }
    }
    // `[f]a|b|c` 中主名之后的额外可调用名，构建后与主函数一起注册。
    let mut f_extra_names: Vec<String> = Vec::new();
    let mut current_func_desc = String::new();

    let lines_num = lines.len().saturating_sub(1);

    let header_blank = crate::lang::syntax::first_blank_outside_block(lines);
    let has_blank = header_blank.is_some();
    runhead = false;
    if let Some(i) = header_blank {
        runhead = i > 0;
    }
    if !has_blank && first_head_like_line(lines) {
        runhead = true;
    }
    let mut head_tracker = crate::lang::syntax::BlockTracker::new();
    let mut body_tracker = crate::lang::syntax::BlockTracker::new();

    if runhead {
        let head_end = header_blank.unwrap_or(lines.len());
        let mut in_block = false;
        for (i, raw) in lines.iter().enumerate().take(head_end) {
            let t = raw.trim();
            if t.is_empty() {
                continue;
            }
            if in_block {
                if t.contains("*/") {
                    in_block = false;
                }
                continue;
            }
            if t.starts_with("/*") {
                if !t.contains("*/") {
                    in_block = true;
                }
                continue;
            }
            if t.starts_with("//") {
                continue;
            }
            if is_any_entry_head_line(raw) {
                // 第一行就是词条头：前面缺空行，它会被整段并入头部脚本，裸文本行还会
                // 混进 `$执行词库文件$` 的返回值（机器人账号词库的典型踩坑）。
                let msg = if i == 0 {
                    format!(
                        "文件第一行是词条头 `{}`：前面没有空行，加载时会被并入头部脚本执行，裸文本行会混进执行结果；请在文件最前面加一个空行",
                        raw.trim()
                    )
                } else {
                    "词条定义位于文件头部（第一个块外空行之前），会被并入 头部 而不注册为独立词条；如需注册为词条，请在文件开头留一个空行".to_string()
                };
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::HEADER_ENTRY_DEF,
                    "warning",
                    dic_path,
                    (i + 1) as i64,
                    crate::lang::diagnostic::indent_column(raw),
                    msg,
                ));
            }
        }
    }

    warn_text_box_json(lines, dic_path, &mut warnings);

    // `$...$` 配对检查用原始行：块展开会把结构块子行改写成 `变量.键:值`，
    // 其中的 `$set` 之类 JSON 键会被误当成未闭合调用。
    check_unclosed_dollar(&raw_lines, dic_path, &mut warnings);

    check_import_outside_header(&raw_lines, dic_path, &mut warnings);

    check_unknown_struct_ref(lines, dic_path, &mut warnings);

    check_nested_calls(lines, dic_path, &mut warnings);

    check_removed_func_default(lines, dic_path, &mut warnings);

    let json_structs = collect_json_structs(lines);
    let struct_types = &json_structs.types;
    check_func_header_params(lines, struct_types, dic_path, &mut warnings);

    for dic_i in 0..lines.len() {
        let mut line = lines[dic_i].clone();
        if line.trim().is_empty() {
            line.clear();
        }
        let tline = line.trim();
        let cur_line = line_nos.get(dic_i).copied().unwrap_or((dic_i + 1) as i64);

        if zhushi {
            if line.ends_with("*/") {
                zhushi = false;
                let content = line[..line.len() - 2].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            } else {
                let content = line.trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            }
            continue;
        }
        if tline.starts_with("/*") {
            if let Some(idx) = tline[2..].find("*/") {
                let content = tline[2..2 + idx].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            } else {
                zhushi = true;
                let content = tline[2..].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            }
            continue;
        }

        if let Some(once) = resource_block {
            if line.is_empty() || tline.starts_with("//") {
                resource_block = None;
            } else if let Some((name, rel)) = tline.split_once(':') {
                let name = name.trim().to_string();
                let rel = rel.trim().to_string();
                if let Err(e) = stack.load_resource(dic_path, &name, &rel, &mut resources, once) {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::RESOURCE_LOAD_FAILED,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        format!("资源加载失败：{}", e),
                    ));
                }
                continue;
            } else {
                resource_block = None;
            }
        }

        // `[@]装饰器 参数` 紧邻函数词条时是装饰器使用简写（等价 `@$装饰器 参数...$`）。
        if tline.starts_with("[@") && !runhead && dic_trigger.is_empty() {
            let next = lines.get(dic_i + 1).map(|l| l.trim()).unwrap_or("");
            let (next_cat, _, _, _) = parse_trigger_prefix(next);
            let (cat, class, param, name) = parse_trigger_prefix(tline);
            if cat == "装饰器"
                && class.is_empty()
                && !name.is_empty()
                && matches!(
                    next_cat.as_str(),
                    "函数" | "公开函数" | "私有函数" | "广播函数"
                )
            {
                let args = crate::runtime::core::inputs::split_top_level_ws(&param)
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                pending_decorators.push(crate::runtime::core::model::DecoratorCall {
                    name,
                    args,
                    line: cur_line,
                });
                continue;
            }
        }

        // `@$装饰器 参数...$`：只认词条起始位置（头部与词条正文里按普通文本处理）。
        if let Some(rest) = tline.strip_prefix("@$") {
            if !runhead && dic_trigger.is_empty() {
                let (rest, closed) = match rest.strip_suffix('$') {
                    Some(r) => (r.trim(), true),
                    None => (rest.trim(), false),
                };
                if !closed {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::DECORATOR_INVALID,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        "装饰器行缺少结尾 `$`：请写 `@$装饰器 参数...$`".to_string(),
                    ));
                } else {
                    let (name, args_raw) = match rest.find(char::is_whitespace) {
                        Some(i) => (&rest[..i], rest[i..].trim()),
                        None => (rest, ""),
                    };
                    if name.is_empty() {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::DECORATOR_INVALID,
                            "error",
                            dic_path,
                            cur_line,
                            crate::lang::diagnostic::indent_column(source_line(cur_line)),
                            "装饰器行缺少名称：请写 `@$装饰器 参数...$`".to_string(),
                        ));
                    } else {
                        let args = crate::runtime::core::inputs::split_top_level_ws(args_raw)
                            .into_iter()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        pending_decorators.push(crate::runtime::core::model::DecoratorCall {
                            name: name.to_string(),
                            args,
                            line: cur_line,
                        });
                    }
                }
            }
            continue;
        }

        if tline.starts_with("//") {
            if let Some(rest) = tline.strip_prefix("//@函数头=") {
                f_header_name = rest.to_string();
            }
            if tline == "//@资源" || tline == "//@一次性资源" {
                resource_block = Some(tline == "//@一次性资源");
            }
            if tline == "//@注册" || tline.starts_with("//@注册 ") || tline.starts_with("//@注册\t")
            {
                let target = tline["//@注册".len()..].trim();
                let mut warn = |msg: String| {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::REGISTER_INVALID,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        msg,
                    ));
                };
                if runhead || !dic_trigger.is_empty() {
                    warn(
                        "注册行必须紧邻顶层函数词条上方（不能写在文件头部或函数正文里）"
                            .to_string(),
                    );
                } else if target.is_empty() {
                    warn("注册行缺少目标：请写 `//@注册 类名.方法`".to_string());
                } else if !valid_registration(target) {
                    warn(format!(
                        "注册目标「{}」写法无效：必须是 `类名.方法`（不含空格、$、%、冒号）；多个可调用名请写在函数头 `[f]a|b|c`",
                        target
                    ));
                } else {
                    pending_registrations.push((target.to_string(), cur_line));
                }
            }
            let inject_rest = tline
                .strip_prefix("//@注入")
                .or_else(|| tline.strip_prefix("//注入"));
            if let Some(rest) = inject_rest {
                if rest.is_empty() || rest.starts_with([' ', '\t']) {
                    let target = rest.trim();
                    let mut warn = |msg: String| {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            cur_line,
                            crate::lang::diagnostic::indent_column(source_line(cur_line)),
                            msg,
                        ));
                    };
                    if runhead || !dic_trigger.is_empty() {
                        warn(
                            "注入行必须紧邻顶层函数词条上方（不能写在文件头部或函数正文里）"
                                .to_string(),
                        );
                    } else if target.is_empty() {
                        warn("注入行缺少目标：请写 `//@注入 变量名` / `//@注入 库名` / `//@注入 库名.变量`".to_string());
                    } else {
                        pending_injections.push((target.to_string(), cur_line));
                    }
                }
                continue;
            }
            if !tline.starts_with("//@") {
                let content = tline[2..].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            }
            continue;
        }

        // 枚举声明：编译期收集变体，不注册为运行时词条。
        if let Some(name) = enum_mode.clone() {
            if line.is_empty() {
                enum_mode = None;
                continue;
            }
            if tline.starts_with('[') {
                enum_mode = None;
            } else {
                let mut push_warning = |msg: String| {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::ENUM_INVALID,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        msg,
                    ));
                };
                match parse_enum_variant(tline) {
                    Ok(variant) => {
                        if let Some(decl) = enums.get_mut(&name) {
                            if decl.variant(&variant.name).is_some() {
                                push_warning(format!(
                                    "枚举「{}」的变体「{}」重复",
                                    name, variant.name
                                ));
                            } else {
                                decl.variants.push(variant);
                            }
                        }
                    }
                    Err(msg) => push_warning(msg),
                }
                continue;
            }
        }

        // 接口声明与实现声明：编译期契约，不注册为运行时词条。
        if let Some(name) = interface_mode.clone() {
            if line.is_empty() {
                interface_mode = None;
                continue;
            }
            if tline.starts_with('[') {
                interface_mode = None;
            } else {
                if let Some(method) = parse_interface_method(tline) {
                    if let Some(iface) = interfaces.get_mut(&name) {
                        iface.methods.push(method);
                    }
                }
                continue;
            }
        }
        if dic_trigger.is_empty() && !tline.is_empty() {
            let (category, class, param, rest) = parse_trigger_prefix(tline);
            if category == "枚举" && param.is_empty() && !class.is_empty() {
                if rest.is_empty() {
                    let existed = enums.contains_key(&class);
                    enums.entry(class.clone()).or_insert_with(|| EnumDecl {
                        name: class.clone(),
                        variants: Vec::new(),
                        line: cur_line,
                    });
                    local_enums.insert(class.clone());
                    enum_mode = Some(class.clone());
                    if existed {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::ENUM_INVALID,
                            "error",
                            dic_path,
                            cur_line,
                            crate::lang::diagnostic::indent_column(source_line(cur_line)),
                            format!("枚举「{}」重复声明；同一文件只应声明一次", class),
                        ));
                    }
                } else {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::ENUM_INVALID,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        format!(
                            "枚举声明「{}」后不能直接写变体「{}」；请把每个变体另起一行",
                            class, rest
                        ),
                    ));
                }
                continue;
            }
            if category == "接口" && param.is_empty() && !class.is_empty() {
                if rest.is_empty() {
                    interfaces
                        .entry(class.clone())
                        .or_insert_with(|| InterfaceDecl {
                            name: class.clone(),
                            methods: Vec::new(),
                            line: cur_line,
                        });
                    interface_mode = Some(class);
                } else {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::INTERFACE_UNKNOWN,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        format!(
                            "接口声明「{}」后不能直接写成员「{}」；请把成员另起一行",
                            class, rest
                        ),
                    ));
                }
                continue;
            }
            if category == "实现" && param.is_empty() && !class.is_empty() {
                let names: Vec<String> = rest
                    .split([',', '，'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if names.is_empty() {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::INTERFACE_UNKNOWN,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        format!("实现声明「{}」未指定接口名", class),
                    ));
                } else {
                    interface_impls.push(InterfaceImpl {
                        class,
                        interfaces: names,
                        line: cur_line,
                    });
                }
                continue;
            }
        }

        if runhead {
            if let Some((var_name, target)) = parse_import_line(tline) {
                match stack.load_import(dic_path, &target, &f_header_name) {
                    Ok(li) => {
                        if li.is_file && !var_name.is_empty() {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::MODULE_ALIAS,
                                "error",
                                dic_path,
                                cur_line,
                                crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                "注入函数不支持赋予值".to_string(),
                            ));
                            continue;
                        }
                        // 单段库名（目录库）按 `%库名.变量%` 显式读取模块变量。
                        if !li.is_file {
                            if let Some(n) = crate::runtime::dict::imports::lib_target_name(&target) {
                                imported_lib_targets.insert(n.clone(), n.clone());
                                if !var_name.is_empty() && var_name != "*" && var_name != "_" {
                                    imported_lib_targets.insert(var_name.clone(), n.clone());
                                } else if let Some(alias) = auto_import_alias(&target) {
                                    imported_lib_targets.insert(alias, n.clone());
                                }
                                module_names.insert(n);
                            }
                        }
                        // 被引入库自带的 `//@注入` 记录随加载传播到当前编译产物。
                        local_injections.extend(li.value.injections.iter().cloned());
                        // 枚举声明与引入方式无关：始终合并，供 $枚举$ 校验变体与载荷。
                        for (k, v) in li.value.enums.iter() {
                            enums.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                        // 装饰器收集的函数指针列表随引入合并。
                        crate::runtime::dict::imports::merge_deco_vars(&mut deco_vars, &li.value.deco_vars);
                        // `*:$引入 目标$`：平铺全部公开函数（等同 from 目标 import *），不绑定模块名。
                        let star = var_name == "*";
                        // 库内文件引入本库根下的子包：库内互调依赖裸名，保持全平铺。
                        let same_lib = !star
                            && crate::runtime::dict::imports::lib_root_of(dic_path)
                                .map(|root| same_library_root(&root, &li.root))
                                .unwrap_or(false);
                        // 绑定名：`*` 不绑定；`_` 丢弃不绑定；裸引入取目标末段；其余用显式别名。
                        let bind_name: Option<String> = if star || var_name == "_" {
                            None
                        } else if !var_name.is_empty() {
                            Some(var_name.clone())
                        } else {
                            auto_import_alias(&target).filter(|alias| {
                                !class_text.contains_key(alias)
                                    && !li.value.class.contains_key(alias)
                                    && !import_aliases.contains(alias)
                            })
                        };
                        if let Some(alias) = &bind_name {
                            import_aliases.insert(alias.clone());
                        }
                        // 没有可用绑定名（与类 / 已有模块重名）时退回全平铺，避免函数彻底不可见。
                        let flatten_all =
                            star || same_lib || (bind_name.is_none() && var_name != "_");
                        // JSON 结构体字段元数据按库隔离：同库（含本库子包、库身份未知的引入方）
                        // 全部合并，供 `@结构体名 参数...` 按位置填值；跨库只合并随 `[公开JSON]`
                        // 正文一起注入引入方的公开结构体，别库的私有 `[JSON]` 不进入本库。
                        let same_root = crate::runtime::dict::imports::lib_root_of(dic_path)
                            .map(|root| same_library_root(&root, &li.root))
                            .unwrap_or(true);
                        let inject_public = flatten_all && li.value.is_lib;
                        for (k, v) in li.value.json_fields.iter() {
                            if same_root || (inject_public && li.value.public_json.contains_key(k))
                            {
                                json_fields.entry(k.clone()).or_insert_with(|| v.clone());
                            }
                        }
                        // 结构体名集合不区分公开 / 私有：被引入库的函数在本词库执行时，
                        // 运行期要靠它识别哪些名字是模板常量、不能被函数裸名覆盖。
                        json_names.extend(li.value.json_names.iter().cloned());
                        if var_name == "_" {
                            // 丢弃实例：只并入库生命周期与广播函数，不把公开函数放进全局名字表。
                            for (k, v) in li.value.dic_funcs.iter() {
                                for e in v {
                                    if k == "广播函数"
                                        || e.trigger.starts_with(crate::runtime::core::model::LIB_INIT_PREFIX)
                                    {
                                        chajian_text.entry(k.clone()).or_default().push(e.clone());
                                    }
                                }
                            }
                            for (k, c) in li.value.class.iter() {
                                class_text.entry(k.clone()).or_insert_with(|| ClassBuild {
                                    funcs: (*c.dic_funcs).clone(),
                                    fn_map: (*c.fn_map).clone(),
                                });
                            }
                            warnings.extend(li.value.warnings.iter().cloned());
                        } else if flatten_all {
                            for (k, v) in li.value.dic_funcs.iter() {
                                for e in v {
                                    // 子包引入的头部代码并入引入方头部，避免它的
                                    // `@头部` 抢先成为整个词库的头部，导致引入方自己的模块绑定不执行。
                                    if e.trigger == HEADER_TRIGGER {
                                        runheadtext.extend(e.text.iter().cloned());
                                        runhead_line_nums.extend(e.line_nums.iter().cloned());
                                        continue;
                                    }
                                    chajian_text.entry(k.clone()).or_default().push(e.clone());
                                }
                            }
                            for (k, c) in li.value.class.iter() {
                                class_text.entry(k.clone()).or_insert_with(|| ClassBuild {
                                    funcs: (*c.dic_funcs).clone(),
                                    fn_map: (*c.fn_map).clone(),
                                });
                            }
                            // 完整库的头部不并入引入方，[公开JSON] 常量单独并入，供 `@名称` 跨库复制。
                            if li.value.is_lib {
                                let mut names: Vec<&String> = li.value.public_json.keys().collect();
                                names.sort();
                                // 常量默认值可能复制同库其他公开结构体，注入时同样按依赖排序。
                                let mut injected: Vec<(String, Vec<(String, i64)>)> = Vec::new();
                                for name in names {
                                    let body = &li.value.public_json[name];
                                    let exists = runheadtext
                                        .iter()
                                        .any(|l| l.trim() == format!("{}:{{}}", name))
                                        || pending_json_consts.iter().any(|(n, _)| n == name)
                                        || injected.iter().any(|(n, _)| n == name);
                                    if exists {
                                        continue;
                                    }
                                    let mut const_lines =
                                        vec![(format!("{}:{{}}", name), cur_line)];
                                    for (prefix, l) in body {
                                        let field = l.trim();
                                        if field.is_empty() || field.starts_with("//") {
                                            continue;
                                        }
                                        let text = if *prefix {
                                            format!("{}.{}", name, field)
                                        } else {
                                            l.clone()
                                        };
                                        const_lines.push((text, cur_line));
                                    }
                                    injected.push((name.clone(), const_lines));
                                }
                                emit_json_consts(
                                    &mut runheadtext,
                                    &mut runhead_line_nums,
                                    &injected,
                                );
                            }
                            if let Some(alias) = bind_name {
                                class_text.insert(
                                    alias.clone(),
                                    ClassBuild {
                                        funcs: li.value.dic_funcs.clone(),
                                        fn_map: HashMap::new(),
                                    },
                                );
                                runheadtext.push(format!("{}:new ${}$", alias, alias));
                                runhead_line_nums.push(cur_line);
                            }
                            warnings.extend(li.value.warnings.iter().cloned());
                        } else {
                            // 绑定值（默认写法）：库外引入只绑定模块名。全部词条并入运行表，
                            // 公开函数标成 private（只对同库 owner 放行）：引入方裸名 `$函数$`
                            // 不命中，必须写 `$模块.函数$`；模块方法 / 库初始化内部互调照常解析。
                            // 私有目录里的本地库没有 owner，这里补上模块名，内部调用才认得自己的库。
                            let owner_name = bind_name
                                .clone()
                                .or_else(|| crate::runtime::dict::imports::lib_target_name(&target))
                                .unwrap_or_default();
                            let module_owner: Arc<str> = Arc::from(owner_name.as_str());
                            for (k, v) in li.value.dic_funcs.iter() {
                                for e in v {
                                    let mut nd = (**e).clone();
                                    if k == "公开函数" && !nd.private {
                                        nd.private = true;
                                    }
                                    if nd.owner.is_none() {
                                        nd.owner = Some(module_owner.clone());
                                    }
                                    chajian_text
                                        .entry(k.clone())
                                        .or_default()
                                        .push(Arc::new(nd));
                                }
                            }
                            for (k, c) in li.value.class.iter() {
                                class_text.entry(k.clone()).or_insert_with(|| ClassBuild {
                                    funcs: (*c.dic_funcs).clone(),
                                    fn_map: (*c.fn_map).clone(),
                                });
                            }
                            if let Some(alias) = bind_name {
                                let mut funcs: HashMap<String, Vec<Arc<BuildDic>>> = HashMap::new();
                                if let Some(pubv) = li.value.dic_funcs.get("公开函数") {
                                    let tagged: Vec<Arc<BuildDic>> = pubv
                                        .iter()
                                        .map(|e| {
                                            let mut nd = (**e).clone();
                                            if nd.owner.is_none() {
                                                nd.owner = Some(module_owner.clone());
                                            }
                                            Arc::new(nd)
                                        })
                                        .collect();
                                    funcs.insert("公开函数".to_string(), tagged);
                                }
                                class_text.insert(
                                    alias.clone(),
                                    ClassBuild {
                                        funcs,
                                        fn_map: HashMap::new(),
                                    },
                                );
                                runheadtext.push(format!("{}:new ${}$", alias, alias));
                                runhead_line_nums.push(cur_line);
                            }
                            warnings.extend(li.value.warnings.iter().cloned());
                        }
                    }
                    Err(e) => warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::IMPORT_FAILED,
                        "error",
                        dic_path,
                        cur_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        format!("引入失败：{}", e),
                    )),
                }
                continue;
            }
            if line.is_empty() {
                if head_tracker.is_open_at_blank(crate::lang::syntax::next_code_line(lines, dic_i + 1)) {
                    runheadtext.push(String::new());
                    runhead_line_nums.push(cur_line);
                    continue;
                }
                runhead = false;
                continue;
            }
            head_tracker.feed_with_next(&line, crate::lang::syntax::next_nonblank_line(lines, dic_i + 1));
            runheadtext.push(line.clone());
            runhead_line_nums.push(cur_line);
            continue;
        }

        let blank_in_block = line.is_empty()
            && body_tracker.is_open_at_blank(crate::lang::syntax::next_code_line(lines, dic_i + 1));
        if line.is_empty() && !blank_in_block && dic_trigger.is_empty() {
            if let Some(d) = pending_decorators.first() {
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::DECORATOR_INVALID,
                    "error",
                    dic_path,
                    d.line,
                    crate::lang::diagnostic::indent_column(source_line(d.line)),
                    "装饰器行与目标词条之间不能有空行：请紧邻下一个函数词条".to_string(),
                ));
                pending_decorators.clear();
            }
            if let Some(line_no) = pending_registrations.first().map(|x| x.1) {
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::REGISTER_INVALID,
                    "error",
                    dic_path,
                    line_no,
                    crate::lang::diagnostic::indent_column(source_line(line_no)),
                    "注册行与目标函数之间不能有空行：请紧邻下一个顶层函数词条".to_string(),
                ));
                pending_registrations.clear();
            }
        }
        if !line.is_empty() || blank_in_block {
            if !dic_trigger.is_empty() {
                dic_texts.push(line.clone());
                dic_text_line_nums.push(cur_line);
                if !line.is_empty() {
                    body_tracker
                        .feed_with_next(&line, crate::lang::syntax::next_nonblank_line(lines, dic_i + 1));
                }
            } else {
                dic_trigger = tline.to_string();
                dic_trigger_line = cur_line;

                let (category, class, param, rest) = parse_trigger_prefix(tline);
                match category.as_str() {
                    "函数" | "公开函数" | "私有函数" | "广播函数" | "装饰器" => {
                        chajian = true;
                        build_category = category.clone();
                        if build_category == "装饰器" {
                            // `[装饰器:变量名]名称` 的冒号段是装饰器局部变量名，不是类名。
                            class_n.clear();
                            let var = class.trim();
                            f_pointer_var = if var.is_empty() {
                                None
                            } else {
                                Some(var.to_string())
                            };
                        } else {
                            class_n = class;
                        }
                        // 显式私有函数已移除：`[函数]` 本身就是本库私有，类方法统一写 `[函数:类名]`。
                        // 这里仍按函数解析，保证正文被正常吞掉、只报一条「已移除」错误。
                        if build_category == "私有函数" {
                            if class_n.is_empty() {
                                warnings.push(BuildWarning::new(
                                    crate::lang::diagnostic::code::GENERIC,
                                    "error",
                                    dic_path,
                                    dic_trigger_line,
                                    crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                    "`[私有函数]` 已移除：`[函数]` / `[f]` 本身就是本库私有"
                                        .to_string(),
                                ));
                            } else {
                                warnings.push(BuildWarning::new(
                                    crate::lang::diagnostic::code::GENERIC,
                                    "error",
                                    dic_path,
                                    dic_trigger_line,
                                    crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                    format!(
                                        "`[私有函数:{}]` 已移除：类方法统一写 `[函数:{}]`",
                                        class_n, class_n
                                    ),
                                ));
                            }
                            build_category = "函数".to_string();
                        }
                        f_param_rule = param;
                        let full_name = if !f_header_name.is_empty() {
                            format!("{}{}", f_header_name, rest)
                        } else {
                            rest
                        };
                        let (name, type_params) = crate::lang::syntax::split_type_params(&full_name);
                        f_type_params = type_params;
                        let (_, ret_raw) = crate::lang::syntax::split_return_annotation(tline);
                        f_ret_type = ret_raw.as_deref().filter(|s| !s.is_empty()).and_then(|s| {
                            parse_return_type(s, struct_types, dic_i, &f_type_params).ok()
                        });
                        if name.contains('|') {
                            match split_multi_names(&name) {
                                Ok((primary, extras))
                                    if class_n.is_empty()
                                        && matches!(category.as_str(), "函数" | "公开函数") =>
                                {
                                    dic_trigger = primary;
                                    f_extra_names = extras;
                                }
                                Ok((primary, _)) => {
                                    warnings.push(BuildWarning::new(
                                        crate::lang::diagnostic::code::GENERIC,
                                        "error",
                                        dic_path,
                                        dic_trigger_line,
                                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                        "多名称只支持顶层 `[函数]` / `[公开函数]`：类方法、广播函数、装饰器请写单名".to_string(),
                                    ));
                                    dic_trigger = primary;
                                    f_extra_names.clear();
                                }
                                Err(msg) => {
                                    warnings.push(BuildWarning::new(
                                        crate::lang::diagnostic::code::GENERIC,
                                        "error",
                                        dic_path,
                                        dic_trigger_line,
                                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                        format!("函数多名称写法无效：{}", msg),
                                    ));
                                    dic_trigger =
                                        name.split('|').next().unwrap_or("").trim().to_string();
                                    f_extra_names.clear();
                                }
                            }
                        } else {
                            dic_trigger = name;
                        }
                    }
                    "JSON" | "公开JSON" => {
                        // [JSON] 只在本库可用；[公开JSON] 常量对其他库公开，其他库用 `@名称` 复制。
                        json_const = true;
                        json_public = category == "公开JSON";
                        class_n = class;
                        f_param_rule = param;
                        dic_trigger = rest;
                    }
                    "内部" => {
                        neibu = true;
                        class_n = class;
                        build_category = "内部".to_string();
                        dic_trigger = rest;
                    }
                    "静态函数" => {
                        chajian = true;
                        class_n.clear();
                        build_category = "函数".to_string();
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            dic_trigger_line,
                            crate::lang::diagnostic::indent_column(source_line(cur_line)),
                            "`[静态函数]` 已移除：改用顶层 `[函数]` / `[公开函数]`，并在上方写 `//@注册 类名.方法`".to_string(),
                        ));
                        f_param_rule = param;
                        let (name, type_params) = crate::lang::syntax::split_type_params(&rest);
                        f_type_params = type_params;
                        dic_trigger = name;
                    }
                    "类型函数" | "公开类型函数" => {
                        special = category.clone();
                        let kind = class.trim().to_string();
                        if kind.is_empty() {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::GENERIC,
                                "error",
                                dic_path,
                                dic_trigger_line,
                                crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                format!(
                                    "「{}」必须写接收者类型：`[{}:文本]方法名`",
                                    category, category
                                ),
                            ));
                        }
                        // 类型方法按「类别::接收者类型」平铺进词库条目表，不进入类方法表。
                        class_n = String::new();
                        build_category = format!("{}::{}", category, kind);
                        f_param_rule = param;
                        let (name, type_params) = crate::lang::syntax::split_type_params(&rest);
                        f_type_params = type_params;
                        dic_trigger = name;
                        if crate::builtins::type_methods::get(&kind, dic_trigger.as_str()).is_some() {
                            warnings.push(BuildWarning::new(
                                crate::lang::diagnostic::code::TYPE_METHOD_SHADOWED,
                                "warning",
                                dic_path,
                                dic_trigger_line,
                                crate::lang::diagnostic::indent_column(source_line(cur_line)),
                                format!(
                                    "类型方法「{}.{}」与内置方法同名：内置方法优先，本方法不会生效，请改名",
                                    kind, dic_trigger
                                ),
                            ));
                        }
                    }
                    "成员" | "私有成员" => {
                        // 成员声明已移除：字段在实例上动态存在，直接在构造里 `.名:值` 赋值即可。
                        class_n = class;
                        special = category.clone();
                        build_category = category.clone();
                        dic_trigger = rest;
                        dropped_entry = true;
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            dic_trigger_line,
                            crate::lang::diagnostic::indent_column(source_line(cur_line)),
                            format!(
                                "`[{}]` 已移除：字段直接在 `[函数:类]new` 里用 `.名:值` 赋值",
                                category
                            ),
                        ));
                    }
                    "" => {}
                    _ => {
                        special = category.clone();
                        class_n = class;
                        build_category = category;
                        dic_trigger = rest;
                    }
                }

                // 空函数：函数头下一行就是空行（或文件已结束），空行会直接结束函数体。
                let empty_body = lines.get(dic_i + 1).map_or(true, |l| l.trim().is_empty());
                if empty_body
                    && (matches!(
                        build_category.as_str(),
                        "函数" | "公开函数" | "广播函数" | "变量" | "公开变量"
                    ) || build_category.starts_with("类型函数::")
                        || build_category.starts_with("公开类型函数::"))
                {
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::EMPTY_FUNCTION,
                        "warning",
                        dic_path,
                        dic_trigger_line,
                        crate::lang::diagnostic::indent_column(source_line(cur_line)),
                        format!(
                            "函数「{}」正文为空：函数头下一行是空行，函数体会在这里直接结束",
                            dic_trigger
                        ),
                    ));
                }

                if build_category == "函数"
                    || build_category == "公开函数"
                    || build_category == "广播函数"
                    || build_category == "装饰器"
                    || (json_const && !f_param_rule.trim().is_empty())
                {
                    current_func_desc = pending_comment.join("\n");
                } else {
                    current_func_desc.clear();
                }
                pending_comment.clear();
            }
        }

        if !dic_trigger.is_empty() {
            if line.is_empty() && blank_in_block && dic_i != lines_num {
                continue;
            }
            if line.is_empty() || dic_i == lines_num {
                if !pending_decorators.is_empty() {
                    let bad = if json_const {
                        Some("装饰器不能用于 [JSON] / [公开JSON] 结构体")
                    } else if build_category == "装饰器" {
                        Some("装饰器不能再被装饰")
                    } else if !class_n.is_empty() {
                        Some("装饰器 v1 只支持词库顶层函数，不支持类方法")
                    } else if !chajian && !special.is_empty() {
                        Some("装饰器只能用于函数词条")
                    } else {
                        None
                    };
                    if let Some(msg) = bad {
                        let line_no = pending_decorators[0].line;
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::DECORATOR_INVALID,
                            "error",
                            dic_path,
                            line_no,
                            crate::lang::diagnostic::indent_column(source_line(line_no)),
                            msg.to_string(),
                        ));
                        pending_decorators.clear();
                    }
                }
                if json_const {
                    // [JSON]名称：只定义模块级结构体常量；实例由 `变量:@结构体名` 复制后逐字段赋值。
                    let warn_line = crate::lang::diagnostic::indent_column(
                        lines
                            .get(dic_trigger_line.saturating_sub(1) as usize)
                            .map(String::as_str)
                            .unwrap_or(""),
                    );
                    // 原文 {} 正文写法已移除：正文首行是 { / [ 时按错误处理，不再按原样 JSON 框构建。
                    let first_is_open = dic_texts
                        .iter()
                        .position(|l| {
                            let t = l.trim();
                            !t.is_empty() && !t.starts_with("//")
                        })
                        .map(|i| matches!(dic_texts[i].trim(), "{" | "["))
                        .unwrap_or(false);
                    let bad = if !class_n.is_empty() {
                        Some("不能带类名：JSON 结构体只能定义在词库顶层".to_string())
                    } else if dic_trigger.contains("->") {
                        Some("名称不能包含 `->`".to_string())
                    } else if dic_texts.iter().all(|l| l.trim().is_empty()) {
                        Some("正文不能为空，需写 `键名=类型` / `键名:默认值`".to_string())
                    } else if first_is_open {
                        Some(
                            "正文原样 JSON 框（`{`/`[`）写法已移除，请改用 `键名=类型:默认值` 行"
                                .to_string(),
                        )
                    } else if !f_param_rule.trim().is_empty() {
                        Some(
                            "不再支持参数：请写无参数结构体，用 `变量:@结构体名` 复制后逐字段赋值"
                                .to_string(),
                        )
                    } else {
                        None
                    };
                    let struct_name = dic_trigger.trim().to_string();
                    let parsed = json_structs.bodies.get(&struct_name);
                    // 正文逐行解析出的旧写法 / 类型错误：按各自行号报错。
                    let mut line_errors: Vec<(i64, i64, String)> = Vec::new();
                    if let Some(p) = parsed {
                        for (local, msg) in p.errors.iter() {
                            let line_no = dic_text_line_nums
                                .get(*local)
                                .copied()
                                .unwrap_or(dic_trigger_line);
                            let text = lines
                                .get(line_no.saturating_sub(1) as usize)
                                .map(String::as_str)
                                .unwrap_or("");
                            line_errors.push((
                                line_no,
                                crate::lang::diagnostic::indent_column(text),
                                msg.clone(),
                            ));
                        }
                    }
                    let has_bad = bad.is_some();
                    if let Some(why) = bad {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            dic_trigger_line,
                            warn_line,
                            format!("JSON 结构体「{}」{}", dic_trigger, why),
                        ));
                    }
                    for (line_no, indent, msg) in line_errors.iter() {
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            *line_no,
                            *indent,
                            format!("JSON 结构体「{}」{}", dic_trigger, msg),
                        ));
                    }
                    if !line_errors.is_empty() || has_bad {
                        // 正文有错：不生成常量，只保留上面的诊断。
                    } else {
                        json_names.insert(struct_name.clone());
                        // 记录字段顺序与类型，供 `变量:@结构体名 参数...` 按位置填值。
                        if let Some((_, crate::lang::types::Type::Record(fields))) =
                            struct_types.get(&struct_name)
                        {
                            json_fields
                                .entry(struct_name.clone())
                                .or_insert_with(|| fields.clone());
                        }
                        // [公开JSON] 正文随库公开，引入完整库时并入引入方头部。
                        if json_public {
                            if let Some(p) = parsed {
                                public_json
                                    .entry(struct_name.clone())
                                    .or_insert_with(|| {
                                        p.lines
                                            .iter()
                                            .map(|(_, prefix, line)| (*prefix, line.clone()))
                                            .collect()
                                    });
                            }
                        }
                        // 正文只剩类型 / 可缺省声明时，常量就是空对象。
                        let mut const_lines: Vec<(String, i64)> = Vec::new();
                        const_lines.push((format!("{}:{{}}", dic_trigger), dic_trigger_line));
                        if let Some(p) = parsed {
                            for (local, prefix, line) in p.lines.iter() {
                                let line_no = dic_text_line_nums
                                    .get(*local)
                                    .copied()
                                    .unwrap_or(dic_trigger_line);
                                if *prefix {
                                    const_lines.push((
                                        format!("{}.{}", dic_trigger, line),
                                        line_no,
                                    ));
                                } else {
                                    const_lines.push((line.clone(), line_no));
                                }
                            }
                        }
                        pending_json_consts.push((struct_name.clone(), const_lines));
                    }
                }
                if !json_const {
                    check_tail_return(
                        &dic_texts,
                        &dic_text_line_nums,
                        dic_trigger_line,
                        &dic_trigger,
                        &build_category,
                        dic_path,
                        &mut warnings,
                    );
                    let (text, line_nums) = normalize_indent_body(
                        &dic_texts,
                        &dic_text_line_nums,
                        dic_trigger_line,
                        dic_path,
                        &mut warnings,
                    );
                    let item = Arc::new(BuildDic {
                        trigger: dic_trigger.clone(),
                        text,
                        line_nums,
                        param_rule: f_param_rule.clone(),
                        ret_type: f_ret_type.clone(),
                        type_params: f_type_params.clone(),
                        desc: current_func_desc.clone(),
                        trigger_line: dic_trigger_line,
                        owner: None,
                        source_lib: source_lib.clone(),
                        source_path: Arc::<str>::from(dic_path),
                        private: (build_category == "函数"
                            || build_category.starts_with("类型函数::"))
                            && class_n.is_empty()
                            && dic_trigger != crate::runtime::core::model::INIT_TRIGGER,
                        auto_import: false,
                        decorators: std::mem::take(&mut pending_decorators),
                        pointer_var: f_pointer_var.take(),
                        compiled: Arc::new(crate::runtime::core::model::CompiledBody::none()),
                        compiled_lines: Arc::new(crate::runtime::core::model::CompiledBody::none()),
                        compiled_debug: Arc::new(crate::runtime::core::model::CompiledBody::none()),
                        compiled_lines_debug: Arc::new(crate::runtime::core::model::CompiledBody::none()),
                        var_needs: std::sync::OnceLock::new(),
                        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                        jit: Arc::new(Default::default()),
                    });
                    if dropped_entry {
                        // 旧语法已被移除：正文仍被吞掉，但不注册任何条目。
                        dropped_entry = false;
                        special.clear();
                    } else if neibu {
                        neibu = false;
                        push_func(
                            &mut chajian_text,
                            &mut class_text,
                            &class_n,
                            &build_category,
                            item,
                        );
                    } else if chajian {
                        chajian = false;
                        push_func(
                            &mut chajian_text,
                            &mut class_text,
                            &class_n,
                            &build_category,
                            item,
                        );
                    } else if !special.is_empty() {
                        special.clear();
                        push_func(
                            &mut chajian_text,
                            &mut class_text,
                            &class_n,
                            &build_category,
                            item,
                        );
                    } else {
                        // 普通触发词由用户消息匹配：`^` / `$` 由引擎自己加，手写是冗余的。
                        check_trigger_anchor(
                            &dic_trigger,
                            dic_trigger_line,
                            lines
                                .get(dic_trigger_line.saturating_sub(1) as usize)
                                .map(String::as_str)
                                .unwrap_or(""),
                            dic_path,
                            &mut warnings,
                        );
                        dic_text.push(item);
                    }
                }
                // 函数头多名称：主词条已注册，额外名字作为同类别副本追加。
                if !f_extra_names.is_empty() {
                    for extra in std::mem::take(&mut f_extra_names) {
                        registration_regs.push((dic_trigger.clone(), extra, dic_trigger_line));
                    }
                }
                if !pending_registrations.is_empty() {
                    let top_func = class_n.is_empty()
                        && !json_const
                        && matches!(build_category.as_str(), "函数" | "公开函数");
                    if top_func {
                        for (target, line_no) in std::mem::take(&mut pending_registrations) {
                            registration_regs.push((dic_trigger.clone(), target, line_no));
                        }
                    } else {
                        let line_no = pending_registrations[0].1;
                        pending_registrations.clear();
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::REGISTER_INVALID,
                            "error",
                            dic_path,
                            line_no,
                            crate::lang::diagnostic::indent_column(source_line(line_no)),
                            "注册只能用于顶层 `[函数]` / `[公开函数]`：不能用于类方法、静态值、JSON 结构体等；多个可调用名请写在函数头 `[f]a|b|c`".to_string(),
                        ));
                    }
                }
                if !pending_injections.is_empty() {
                    let top_func = class_n.is_empty()
                        && !json_const
                        && matches!(build_category.as_str(), "函数" | "公开函数");
                    if top_func {
                        for (target, line_no) in std::mem::take(&mut pending_injections) {
                            injection_regs.push((dic_trigger.clone(), target, line_no));
                        }
                    } else {
                        let line_no = pending_injections[0].1;
                        pending_injections.clear();
                        warnings.push(BuildWarning::new(
                            crate::lang::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            line_no,
                            crate::lang::diagnostic::indent_column(source_line(line_no)),
                            "注入只能用于顶层 `[函数]` / `[公开函数]`".to_string(),
                        ));
                    }
                }
                dic_trigger.clear();
                dic_trigger_line = 0;
                class_n.clear();
                build_category.clear();
                f_param_rule.clear();
                f_pointer_var = None;
                f_ret_type = None;
                f_type_params.clear();
                f_extra_names.clear();
                json_const = false;
                json_public = false;
                current_func_desc.clear();
                dic_texts.clear();
                dic_text_line_nums.clear();
                body_tracker = crate::lang::syntax::BlockTracker::new();
            }
        }
    }

    if let Some(d) = pending_decorators.first() {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::DECORATOR_INVALID,
            "error",
            dic_path,
            d.line,
            crate::lang::diagnostic::indent_column(source_line(d.line)),
            "装饰器行后面没有词条：`@$装饰器 参数...$` 必须紧邻下一个函数词条".to_string(),
        ));
        pending_decorators.clear();
    }

    if let Some(line_no) = pending_registrations.first().map(|x| x.1) {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::REGISTER_INVALID,
            "error",
            dic_path,
            line_no,
            crate::lang::diagnostic::indent_column(source_line(line_no)),
            "注册行后面没有函数词条：`//@注册` 必须紧邻下一个顶层函数".to_string(),
        ));
        pending_registrations.clear();
    }

    if let Some(line_no) = pending_injections.first().map(|x| x.1) {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::GENERIC,
            "error",
            dic_path,
            line_no,
            crate::lang::diagnostic::indent_column(source_line(line_no)),
            "注入行后面没有函数词条：`//@注入` 必须紧邻下一个顶层函数".to_string(),
        ));
        pending_injections.clear();
    }

    emit_json_consts(
        &mut runheadtext,
        &mut runhead_line_nums,
        &pending_json_consts,
    );

    if !runheadtext.is_empty() {
        let (text, line_nums) = normalize_indent_body(
            &runheadtext,
            &runhead_line_nums,
            runhead_line_nums.first().copied().unwrap_or(0),
            dic_path,
            &mut warnings,
        );
        let head = Arc::new(BuildDic {
            trigger: HEADER_TRIGGER.to_string(),
            text,
            line_nums,
            param_rule: String::new(),
            ret_type: None,
            type_params: Vec::new(),
            desc: String::new(),
            trigger_line: 0,
            owner: None,
            source_lib: source_lib.clone(),
            source_path: Arc::<str>::from(dic_path),
            private: false,
            auto_import: false,
            decorators: Vec::new(),
            pointer_var: None,
            compiled: Arc::new(crate::runtime::core::model::CompiledBody::none()),
            compiled_lines: Arc::new(crate::runtime::core::model::CompiledBody::none()),
            compiled_debug: Arc::new(crate::runtime::core::model::CompiledBody::none()),
            compiled_lines_debug: Arc::new(crate::runtime::core::model::CompiledBody::none()),
            var_needs: std::sync::OnceLock::new(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit: Arc::new(Default::default()),
        });
        chajian_text
            .entry("函数".to_string())
            .or_default()
            .push(head);
    }

    for lib in crate::runtime::dict::imports::auto_import_values() {
        for (category, funcs) in lib.dic_funcs.iter() {
            let list = chajian_text.entry(category.clone()).or_default();
            for f in funcs {
                if crate::runtime::core::model::is_merge_reserved(&f.trigger) {
                    continue;
                }
                if category == "函数" || category.starts_with("类型函数::") {
                    continue;
                }
                if !list.iter().any(|x| x.trigger == f.trigger) {
                    let mut e = (**f).clone();
                    e.auto_import = true;
                    list.push(Arc::new(e));
                }
            }
        }
        for (name, cls) in lib.class.iter() {
            if !cls.fn_map.is_empty() && cls.dic_funcs.is_empty() {
                continue;
            }
            class_text
                .entry(name.clone())
                .or_insert_with(|| ClassBuild {
                    funcs: (*cls.dic_funcs).clone(),
                    fn_map: (*cls.fn_map).clone(),
                });
        }
        warnings.extend(lib.warnings.iter().filter(|w| w.level == "error").cloned());
    }

    for (name, methods) in crate::runtime::dict::imports::injected_classes() {
        class_text.entry(name).or_insert_with(|| ClassBuild {
            funcs: HashMap::new(),
            fn_map: methods,
        });
    }

    warnings.extend(crate::runtime::dict::imports::lib_private_conflict_warnings(
        &chajian_text,
        dic_path,
    ));

    // 构建期装饰器：在未定义函数 / 类型检查之前求值，有返回值的词条不再参与后续检查。
    // 装饰器正文显式追加进共享变量的函数指针列表由运行期还原成函数值。
    let local_deco = crate::lang::decorator::apply_decorators(
        dic_path,
        &mut chajian_text,
        &mut dic_text,
        &mut warnings,
    );
    crate::runtime::dict::imports::merge_deco_vars(&mut deco_vars, &local_deco);

    // `//@注册`：装饰器求值后再注册，注册副本使用替换后的函数实现。
    apply_registrations(
        &mut chajian_text,
        &mut class_text,
        registration_regs,
        dic_path,
        &mut warnings,
        lines,
    );
    // `//@注入`：同样在装饰器之后取最终函数实现，编译期生成注入记录。
    local_injections.extend(apply_injection_directives(
        &chajian_text,
        injection_regs,
        &imported_lib_targets,
        &func_list_vars,
        source_lib.as_deref(),
        dic_path,
        &mut stack.warnings,
        lines,
    ));
    // 重复定义检查放在装饰器与注册之后：最终函数定义与注册别名一起参与查重。
    warnings.extend(crate::runtime::dict::imports::duplicate_function_warnings(
        &chajian_text,
        dic_path,
    ));

    // 库文件依赖宿主 / 引擎注入的变量与函数（如机器人回复函数），文件级未定义检查误报率高：
    // 未定义变量 / 函数只在普通词库检查；只赋不读仍检查，但库内的隐式赋值按库模块变量处理。
    let in_library = is_library_path(dic_path);
    let var_scope = collect_var_scope(lines);
    check_lib_var_decls(&raw_lines, dic_path, &mut warnings);
    if !in_library && !is_websocket_session_path(dic_path) {
        check_undefined_vars(lines, &var_scope, &module_names, dic_path, &mut warnings);
    }
    let mut module_public: HashMap<String, HashSet<String>> = HashMap::new();
    for name in &module_names {
        if let Some(public) = library_public_vars(name) {
            module_public.insert(name.clone(), public);
        }
    }
    check_private_lib_var_reads(
        lines,
        source_lib.as_deref(),
        &var_scope,
        &module_public,
        dic_path,
        &mut warnings,
    );
    if !var_scope.allow_unknown {
        check_unused_vars(lines, dic_path, &mut warnings);
    }
    // 空变量：`x:` 只声明为空、之后没赋值却被 `%x%` 读取（直接空输出即可）。
    // 只看本文件里这行空声明与同词条的读取，不依赖 allow_unknown 的整文件放行。
    check_empty_var_reads(&raw_lines, dic_path, &mut warnings);
    // 空声明紧跟同变量非空赋值：`x:` / `x:值` 里第一行是多余的预赋值。
    check_redundant_empty_decl(&raw_lines, dic_path, &mut warnings);
    // 默认值 + 非空覆盖块：`x:0` / `如果:%源%!=` / `x:%源%` / `如果尾` 可合并成 elvis 三目。
    check_default_if_ternary(&raw_lines, dic_path, &mut warnings);
    // 连续几行给不同变量赋同一个值：可合并成多值赋值 `甲,乙,丙:值`。
    check_same_value_assigns(&raw_lines, dic_path, &mut warnings);
    let has_ext = lines.iter().any(|l| {
        let t = l.trim();
        t.starts_with("//@扩展") || t.contains("$加载扩展")
    });
    let has_lib_import = lines
        .iter()
        .any(|l| match crate::lang::syntax::parse_import_line(l.trim()) {
            Some((_, target)) => {
                !target.contains(".n")
                    && !target.starts_with('@')
                    && !target.starts_with('.')
                    && !target.starts_with('/')
                    && !target.contains('*')
            }
            None => false,
        });
    if !in_library && !has_ext && !has_lib_import {
        let known_funcs = collect_known_funcs(&chajian_text, lines);
        let owner = crate::runtime::dict::imports::lib_owner_from_path(dic_path);
        check_undefined_funcs(
            lines,
            &known_funcs,
            dic_path,
            owner.as_deref(),
            &mut warnings,
        );
    }
    check_too_many_args(lines, &collect_local_arity(lines), dic_path, &mut warnings);
    check_regex_char_class(lines, dic_path, &mut warnings);
    check_bracket_spaces(lines, dic_path, &mut warnings);
    // 复合赋值提示按原始源码行判断：块展开会把 `@{…}` 逐行正文折叠，行号会对不上。
    check_compound_shortcut(&raw_lines, dic_path, &mut warnings);
    // `$计算` 运算符固定时推荐改用 `[...]`，同样按原始源码行判断。
    check_calc_bracket_shortcut(&raw_lines, dic_path, &mut warnings);
    // 点路径提示：按原始源码行判断，块展开会把结构块的整段正文折叠掉，行号会对不上。
    check_json_member_shortcut(&raw_lines, dic_path, &mut warnings);
    // 读侧点路径：`$JSON解析` 结果只读取一次时可内联成 `%源.键%`，同样按原始源码行判断。
    check_json_read_shortcut(&raw_lines, dic_path, &mut warnings);
    // 赋值只是复制参数：`别名:%参数%` 后面只读别名时，直接读参数即可。
    check_redundant_alias_assign(&raw_lines, dic_path, &mut warnings);
    // 赋值只为输出：按原始源码行判断，块展开会把 `如果尾` 改写成注释，邻接会跨过块边界。
    check_redundant_assign_output(&raw_lines, dic_path, &json_fields, &mut warnings);
    // 块后紧跟字段写入：同样按原始源码行判断，展开后结构块正文已被折叠成 `变量:{…}`。
    check_member_after_struct_block(&raw_lines, dic_path, &mut warnings);
    // 结构体复制后逐字段赋值再整体追加：可合并成追加对象块 `列+:@名{ … }`。
    check_struct_copy_append(&raw_lines, dic_path, &json_fields, &mut warnings);
    // 建对象后连续写字段：可一次并进结构块，省掉逐次 JSON 读写。
    check_struct_block_field_merge(&raw_lines, dic_path, &json_fields, &mut warnings);
    // 外层判断体只套一条嵌套判断：两个条件可合并成一条 `&&` 条件。
    check_nested_if_merge(&raw_lines, dic_path, &mut warnings);
    // 方括号里只有一个变量：文本行不求值、赋值求值，两套行为；只当循环上界时整行可删。
    check_bare_bracket_assign(&raw_lines, dic_path, &mut warnings);
    // 匿名块紧跟无值返回：`@{ … }` + `返回` 可合并成 `返回 @{ … }`。
    check_block_before_return(&raw_lines, dic_path, &mut warnings);
    // 裸输出行紧跟无值返回：`$函数$` / `@名 参数...` + `返回` 可合并成 `返回 <输出>`。
    check_output_before_return(&raw_lines, dic_path, &json_fields, &mut warnings);
    // 条件里的 `==true`：左值是函数结果 / 比较式时本来就返回布尔，`==true` 多余。
    check_true_compare(&raw_lines, dic_path, &mut warnings);
    // `如果:[a==a]`：整对 `[]` 会被剥掉再按普通条件求值，方括号不是逻辑分组。
    check_cond_bracket_group(&raw_lines, dic_path, &mut warnings);

    // 发布编译：测试词条在进入 IR / 字节码 / 磁盘缓存之前剥离。
    if !keep_tests {
        chajian_text.remove("测试");
        for cb in class_text.values_mut() {
            cb.funcs.remove("测试");
        }
    }

    let mut class: HashMap<String, Arc<DicClass>> = HashMap::new();
    for (name, cb) in class_text {
        let local_value = Val::arc();
        local_value.set_class_name(Some(name.clone()));
        class.insert(
            name,
            Arc::new(DicClass {
                local_value,
                dic_funcs: Arc::new(cb.funcs),
                fn_map: Arc::new(cb.fn_map),
            }),
        );
    }

    crate::runtime::core::model::apply_class_metadata(&class);

    // 本文件声明的枚举至少要有变体，且不能与类同名。
    for name in local_enums.iter() {
        let Some(decl) = enums.get(name) else {
            continue;
        };
        let line_no = decl.line;
        let raw = lines
            .get(line_no.saturating_sub(1) as usize)
            .map(String::as_str);
        let column = raw.map(crate::lang::diagnostic::indent_column).unwrap_or(1);
        if decl.variants.is_empty() {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::ENUM_INVALID,
                "error",
                dic_path,
                line_no,
                column,
                format!("枚举「{}」没有任何变体", name),
            ));
        }
        if class.contains_key(name) {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::ENUM_INVALID,
                "error",
                dic_path,
                line_no,
                column,
                format!("枚举「{}」与类同名；请改用其它名字", name),
            ));
        }
    }

    check_interface_impls(
        &interfaces,
        &interface_impls,
        &class,
        dic_path,
        &mut warnings,
    );

    check_match_blocks(&raw_lines, &enums, dic_path, &mut warnings);

    crate::typecheck::check_build(
        &chajian_text,
        &dic_text,
        &class,
        dic_path,
        lines,
        &mut warnings,
    );

    let has_classes = !class.is_empty();
    let _ = crate::runtime::core::value::intern("_继承_");
    BuildValue {
        dic: dic_text,
        dic_funcs: chajian_text,
        class,
        interfaces,
        interface_impls,
        enums,
        json_fields,
        json_names,
        public_json,
        is_lib: false,
        has_classes: std::sync::atomic::AtomicBool::new(has_classes),
        my_func: HashMap::new(),
        bot_imports: Vec::new(),
        warnings: {
            let mut w = warnings;
            w.extend(stack.warnings.iter().cloned());
            w.extend(stack.errors.iter().cloned());
            w
        },
        resources,
        once_resources,
        deco_vars,
        injections: local_injections,
        deps: stack.deps.clone(),
        dir: String::new(),
        sandbox: false,
        func_sandbox: true,
        sandbox_funcs: HashSet::new(),
        sandbox_allow: HashSet::new(),
        in_header: std::sync::atomic::AtomicBool::new(false),
        func_index: std::sync::OnceLock::new(),
        trigger_index: std::sync::OnceLock::new(),
        class_values: std::sync::OnceLock::new(),
        callable_names: std::sync::OnceLock::new(),
        fold_env: std::sync::OnceLock::new(),
        method_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        jit_budget: crate::runtime::exec::jit::JitBudget::default(),
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        func_gen: std::sync::atomic::AtomicU64::new(0),
    }
}

pub(crate) fn push_func(
    chajian_text: &mut HashMap<String, Vec<Arc<BuildDic>>>,
    class_text: &mut HashMap<String, ClassBuild>,
    class_n: &str,
    category: &str,
    item: Arc<BuildDic>,
) {
    if !class_n.is_empty() {
        let cb = class_text.entry(class_n.to_string()).or_default();
        cb.funcs.entry(category.to_string()).or_default().push(item);
    } else {
        chajian_text
            .entry(category.to_string())
            .or_default()
            .push(item);
    }
}

/// 拆分 `[f]a|b|c`：第一段是主名，其余是额外可调用名。
pub(crate) fn split_multi_names(name: &str) -> Result<(String, Vec<String>), String> {
    let mut parts = name.split('|');
    let primary = parts.next().unwrap_or("").trim().to_string();
    if primary.is_empty() {
        return Err("主函数名为空".to_string());
    }
    let mut extras = Vec::new();
    for raw in parts {
        let extra = raw.trim();
        if extra.is_empty() {
            return Err("`|` 前后不能为空".to_string());
        }
        if extra.contains('.')
            || extra.chars().any(|c| {
                c.is_whitespace()
                    || matches!(c, '$' | '%' | '[' | ']' | ':' | '@' | '/' | '\\' | '|')
            })
        {
            return Err(format!(
                "「{}」写法无效：只能写单段函数名（不含点号、空格、$、%、冒号）",
                extra
            ));
        }
        extras.push(extra.to_string());
    }
    Ok((primary, extras))
}

/// `//@注册` 目标：必须是 `类名.方法`（恰好一个点，不含空白与插值符号）。
pub(crate) fn valid_registration(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.ends_with('.') {
        return false;
    }
    let mut dots = 0;
    for c in name.chars() {
        if c == '.' {
            dots += 1;
            if dots > 1 {
                return false;
            }
        } else if c.is_whitespace() || matches!(c, '$' | '%' | '[' | ']' | ':' | '@' | '/' | '\\') {
            return false;
        }
    }
    dots == 1
}

/// 应用 `//@注册` 与函数头多名称：给顶层函数追加可调用名。
///
/// - `类.方法`：写入该类的类名函数表（内部类别键沿用「静态函数」），
///   `$类.方法 参数$` / `$.类 方法 参数$` 与旧 `[静态函数:类]方法` 一致（不绑定实例、无 `自己`、沿继承链查找）；
/// - 单段名（来自 `[f]a|b|c`）：在同类别顶层函数表追加一个同名副本，`$名字 参数$` 与原名等价。
pub(crate) fn apply_registrations(
    chajian_text: &mut HashMap<String, Vec<Arc<BuildDic>>>,
    class_text: &mut HashMap<String, ClassBuild>,
    regs: Vec<(String, String, i64)>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
    lines: &[String],
) {
    for (original, target, line_no) in regs {
        let Some((source_category, src)) = ["函数", "公开函数"].iter().find_map(|cat| {
            chajian_text
                .get(*cat)
                .and_then(|list| list.iter().find(|e| e.trigger == original))
                .map(|e| (*cat, e.clone()))
        }) else {
            // 原函数不存在（被替换失败或未解析）：注册名一并丢弃。
            continue;
        };
        let column = lines
            .get(line_no.saturating_sub(1) as usize)
            .map(|l| crate::lang::diagnostic::indent_column(l))
            .unwrap_or(0);
        let mut warn = |level: &str, msg: String| {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::REGISTER_INVALID,
                level,
                dic_path,
                line_no,
                column,
                msg,
            ));
        };
        if target == original {
            warn(
                "warning",
                format!("注册名「{}」与函数原名相同，已忽略", target),
            );
            continue;
        }
        match target.split_once('.') {
            Some((class, method)) => {
                let cb = class_text.entry(class.to_string()).or_default();
                let list = cb.funcs.entry("静态函数".to_string()).or_default();
                if list.iter().any(|e| e.trigger == method) {
                    warn(
                        "warning",
                        format!("注册目标「{}」与已有的类注册重名，已忽略", target),
                    );
                    continue;
                }
                let mut entry = (*src).clone();
                entry.trigger = method.to_string();
                entry.decorators.clear();
                list.push(Arc::new(entry));
            }
            None => {
                // 多名称保持原函数可见性：公开函数副本仍进「公开函数」清单。
                let list = chajian_text.entry(source_category.to_string()).or_default();
                if list.iter().any(|e| e.trigger == target) {
                    warn(
                        "warning",
                        format!("注册名「{}」与已有函数重名，已忽略", target),
                    );
                    continue;
                }
                let mut entry = (*src).clone();
                entry.trigger = target;
                entry.decorators.clear();
                list.push(Arc::new(entry));
            }
        }
    }
}

/// 解析 `//@注入` 规格：`目标` 或 `目标 别名 新名`。
fn parse_injection_spec(spec: &str) -> Result<(String, Option<String>), String> {
    let mut parts = spec.split_whitespace();
    let target = parts.next().unwrap_or("").trim();
    if target.is_empty() {
        return Err("注入行缺少目标".to_string());
    }
    let alias = match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => None,
        (Some(kw), Some(name), None) if kw == "别名" && !name.is_empty() => Some(name.to_string()),
        _ => {
            return Err(format!(
                "注入写法无效：请写 `//@注入 目标` 或 `//@注入 目标 别名 名`：{}",
                spec
            ))
        }
    };
    Ok((target.to_string(), alias))
}

fn valid_inject_segment(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 扫描库源码收集公开的库作用域变量名（`pub .变量`）与公开变量函数名（`[公开变量]名`）。
/// 返回 None 表示库源码不可读（嵌入式 / 编译缓存），跳过静态警告。
fn library_public_vars(lib: &str) -> Option<HashSet<String>> {
    fn collect(dir: &std::path::Path, out: &mut HashSet<String>, saw: &mut bool) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let name = e.file_name().to_string_lossy().into_owned();
                if matches!(name.as_str(), "扩展" | "public" | "node_modules")
                    || name.starts_with('.')
                    || name.starts_with('_')
                {
                    continue;
                }
                collect(&p, out, saw);
                continue;
            }
            if !p.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".n") || name.starts_with('.') || name.starts_with('_') {
                continue;
            }
            let Ok(bytes) = std::fs::read(&p) else {
                continue;
            };
            *saw = true;
            for line in crate::base::util::split_lines(&bytes) {
                let t = line.trim();
                if let Some((v, true)) = crate::lang::syntax::lex_func_list_decl(t) {
                    out.insert(v);
                    continue;
                }
                if let Some(a) = crate::lang::syntax::lex_assign(t) {
                    if a.lib_scope {
                        out.insert(a.key);
                    }
                    continue;
                }
                if let Some(h) = crate::lang::syntax::parse_entry_head(t) {
                    if h.category == "公开变量" && h.class.is_empty() {
                        out.insert(h.name);
                    }
                }
            }
        }
    }
    let dir = crate::base::paths::lib_dir(lib);
    let mut out = HashSet::new();
    let mut saw = false;
    collect(&dir, &mut out, &mut saw);
    saw.then_some(out)
}

/// 目标库源码里函数列表变量（`.变量=函数列表` / `pub .变量=函数列表`）的可见性。
#[derive(PartialEq, Eq)]
enum FuncListDecl {
    Public,
    Private,
    Absent,
    /// 无法读取源码（嵌入式 / 编译缓存库），留给运行期校验。
    Unknown,
}

/// 扫描目标库源码（`pkg/<库名>/*.n`）是否声明了函数列表变量及其可见性。
fn library_func_list_decl(lib: &str, var: &str) -> FuncListDecl {
    let dir = crate::base::paths::lib_dir(lib);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return FuncListDecl::Unknown;
    };
    let mut any = false;
    let mut private = false;
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.to_ascii_lowercase().ends_with(".n") || name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        any = true;
        for line in crate::base::util::split_lines(&bytes) {
            if let Some((decl_name, public)) = crate::lang::syntax::lex_func_list_decl(&line) {
                if decl_name == var {
                    if public {
                        return FuncListDecl::Public;
                    }
                    private = true;
                }
            }
        }
    }
    if private {
        FuncListDecl::Private
    } else if any {
        FuncListDecl::Absent
    } else {
        FuncListDecl::Unknown
    }
}

/// 应用 `//@注入`：找到最终顶层函数实现，生成注入记录（目标校验在此完成）。
fn apply_injection_directives(
    chajian_text: &HashMap<String, Vec<Arc<BuildDic>>>,
    regs: Vec<(String, String, i64)>,
    imported_libs: &HashMap<String, String>,
    func_list_vars: &HashSet<String>,
    source_lib: Option<&str>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
    lines: &[String],
) -> Vec<crate::runtime::core::model::FuncInjection> {
    let mut out = Vec::new();
    for (original, spec, line_no) in regs {
        let Some(src) = ["函数", "公开函数"].iter().find_map(|cat| {
            chajian_text
                .get(*cat)
                .and_then(|list| list.iter().find(|e| e.trigger == original && e.owner.is_none()))
                .cloned()
        }) else {
            continue;
        };
        let column = lines
            .get(line_no.saturating_sub(1) as usize)
            .map(|l| crate::lang::diagnostic::indent_column(l))
            .unwrap_or(0);
        let mut warn = |msg: String| {
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::GENERIC,
                "error",
                dic_path,
                line_no,
                column,
                msg,
            ));
        };
        let (target_raw, alias) = match parse_injection_spec(&spec) {
            Ok(v) => v,
            Err(e) => {
                warn(e);
                continue;
            }
        };
        let target = if let Some((lib_raw, var)) = target_raw.split_once('.') {
            if !valid_inject_segment(lib_raw) || !valid_inject_segment(var) || var.contains('.') {
                warn(format!(
                    "注入目标「{}」写法无效：请写 `变量名` / `库名` / `库名.变量名`",
                    target_raw
                ));
                continue;
            }
            let Some(lib) = imported_libs.get(lib_raw) else {
                warn(format!(
                    "注入目标库「{}」未在文件头部 `$引入`，无法注入函数列表变量",
                    lib_raw
                ));
                continue;
            };
            if library_func_list_decl(lib, var) == FuncListDecl::Absent {
                warn(format!(
                    "注入目标变量「{}.{}」必须是库作用域函数列表：目标库 {} 没有声明 `pub .{}={}`",
                    lib_raw, var, lib, var, "函数列表"
                ));
                continue;
            }
            if library_func_list_decl(lib, var) == FuncListDecl::Private {
                warn(format!(
                    "注入目标变量「{}.{}」是私有的，不能跨库注入：请在目标库写 `pub .{}={}` 声明公开",
                    lib_raw, var, var, "函数列表"
                ));
                continue;
            }
            crate::runtime::core::model::InjectionTarget::LibraryList {
                lib: lib.clone(),
                var: var.to_string(),
                index: alias.unwrap_or_else(|| original.clone()),
            }
        } else if !valid_inject_segment(&target_raw) {
            warn(format!(
                "注入目标「{}」写法无效：请写 `变量名` / `库名` / `库名.变量名`",
                target_raw
            ));
            continue;
        } else if let Some(lib) = imported_libs.get(&target_raw) {
            crate::runtime::core::model::InjectionTarget::Library {
                lib: lib.clone(),
                name: alias.unwrap_or_else(|| original.clone()),
            }
        } else {
            if source_lib.is_none() {
                warn(format!(
                    "注入目标「{}」必须是库作用域函数列表变量，不能用于普通词库",
                    target_raw
                ));
                continue;
            }
            let declared_here = func_list_vars.contains(&target_raw);
            let declared_in_lib = source_lib
                .and_then(|lib| match library_func_list_decl(lib, &target_raw) {
                    FuncListDecl::Public | FuncListDecl::Private => Some(true),
                    FuncListDecl::Absent => Some(false),
                    FuncListDecl::Unknown => None,
                })
                .unwrap_or(true);
            if !declared_here && !declared_in_lib {
                warn(format!(
                    "注入目标变量「{}」必须是库作用域函数列表：请先在库内写 `.{}={}`（跨库注入需写 `pub .{}={}` 公开）",
                    target_raw, target_raw, "函数列表", target_raw, "函数列表"
                ));
                continue;
            }
            crate::runtime::core::model::InjectionTarget::Local {
                var: target_raw,
                index: alias.unwrap_or_else(|| original.clone()),
            }
        };
        let mut entry = (*src).clone();
        if entry.owner.is_none() {
            entry.owner = source_lib.map(Arc::<str>::from).or_else(|| entry.source_lib.clone());
        }
        entry.decorators.clear();
        out.push(crate::runtime::core::model::FuncInjection {
            target,
            entry: Arc::new(entry),
        });
    }
    out
}

/// 按默认值里的 `@名称` / `%名称%` 依赖给 `[JSON]` 常量排序后写入头部：
/// 被复制的结构体必须先存在，否则赋值只会存成字面量 `@名称`。
fn emit_json_consts(
    runheadtext: &mut Vec<String>,
    runhead_line_nums: &mut Vec<i64>,
    pending: &[(String, Vec<(String, i64)>)],
) {
    let index: HashMap<&str, usize> = pending
        .iter()
        .enumerate()
        .map(|(i, (name, _))| (name.as_str(), i))
        .collect();
    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); pending.len()];
    for (i, (_, lines)) in pending.iter().enumerate() {
        for (text, _) in lines {
            for name in json_const_refs(text) {
                if let Some(&j) = index.get(name.as_str()) {
                    if j != i && !deps[i].contains(&j) {
                        deps[i].push(j);
                    }
                }
            }
        }
    }
    let mut order = Vec::with_capacity(pending.len());
    let mut state = vec![0u8; pending.len()];
    for i in 0..pending.len() {
        json_const_visit(i, &deps, &mut state, &mut order);
    }
    for i in order {
        for (text, line_no) in &pending[i].1 {
            runheadtext.push(text.clone());
            runhead_line_nums.push(*line_no);
        }
    }
}

/// 深度优先：先输出被依赖的结构体；成环时按出现顺序收尾。
fn json_const_visit(i: usize, deps: &[Vec<usize>], state: &mut [u8], order: &mut Vec<usize>) {
    if state[i] != 0 {
        return;
    }
    state[i] = 1;
    for &d in &deps[i] {
        if state[d] == 0 {
            json_const_visit(d, deps, state, order);
        }
    }
    state[i] = 2;
    order.push(i);
}

/// 一行常量正文里引用的 `@名称` 与 `%名称%`。
fn json_const_refs(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let sigil = chars[i];
        if sigil == '@' || sigil == '%' {
            let mut j = i + 1;
            let mut name = String::new();
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                name.push(chars[j]);
                j += 1;
            }
            let closed = sigil == '@' || (j < chars.len() && chars[j] == '%');
            if !name.is_empty() && closed {
                out.push(name);
                i = if sigil == '%' { j + 1 } else { j };
                continue;
            }
        }
        i += 1;
    }
    out
}
