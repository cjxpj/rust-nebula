use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::imports::ImportStack;
use crate::model::{
    BuildDic, BuildValue, BuildWarning, DicClass, EnumDecl, EnumVariant, InterfaceDecl,
    InterfaceImpl, InterfaceMethod, HEADER_TRIGGER,
};
use crate::util::val_text_test;
use crate::value::Val;

use crate::syntax::is_any_entry_head_line;
pub use crate::syntax::{
    first_head_like_line, parse_import_line, parse_trigger_prefix,
    valid_import_alias,
};

/// 把整行 `广播 $名称 参数...$` 语句改写为内部调用 `$广播 名称 参数...$`。
/// 注释块与 `"""` / `'''` 文本框内容原样保留。
fn rewrite_broadcast_calls(lines: &[String]) -> Vec<String> {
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
fn rewrite_broadcast_line(line: &str) -> String {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix("广播") else {
        return line.to_string();
    };
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return line.to_string();
    }
    let Some(inner) = rest.trim_start().strip_prefix('$').and_then(|s| s.strip_suffix('$')) else {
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
struct ClassBuild {
    funcs: HashMap<String, Vec<Arc<BuildDic>>>,
    fn_map: HashMap<String, crate::model::NasFunc>,
}

/// 若该行开启文本框（""" / '''，可带变量名前缀），返回（定界符, 变量名）； 变量名为空表示无变量名的普通输出框。
fn text_box_open(line: &str) -> Option<(&'static str, String)> {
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

/// 字面量范围循环的起点不小于终点时报 NEB0041：范围含起点、不含终点，
/// 起点等于终点也是空区间，循环体一次都不会执行。
fn check_reversed_literal_range(
    head: &str,
    line: i64,
    column: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let Some((_, bounds)) = head.split_once('=') else {
        return;
    };
    let Some((start, end)) = bounds.split_once('~') else {
        return;
    };
    let (Ok(start), Ok(end)) = (start.trim().parse::<i64>(), end.trim().parse::<i64>()) else {
        return;
    };
    if start < end {
        return;
    }
    warnings.push(BuildWarning::new(
        crate::diagnostic::code::LOOP_RANGE_REVERSED,
        "error",
        dic_path,
        line,
        column,
        format!(
            "范围循环 {start}~{end} 的起点大于等于终点，循环体不会执行（范围含起点、不含终点，{start}~{end} 相当于从 {start} 到 {}）；需要倒序请改写起点/终点，或改用 条件循环:",
            end - 1
        ),
    ));
}

/// 范围循环只写了一半（`0~` / `~5`）时报 NEB0091：运行时缺失端会被当成 1，
/// 肉眼看到的区间和实际执行完全不同（遍历 0..长度 时会多跑一轮并越界）。
fn check_range_missing_bound(
    head: &str,
    line: i64,
    column: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let Some((_, bounds)) = head.split_once('=') else {
        return;
    };
    let Some((start, end)) = bounds.split_once('~') else {
        return;
    };
    let (start, end) = (start.trim(), end.trim());
    if !start.is_empty() && !end.is_empty() {
        return;
    }
    let missing = if start.is_empty() { "起点" } else { "终点" };
    warnings.push(BuildWarning::new(
        crate::diagnostic::code::LOOP_RANGE_MISSING_BOUND,
        "error",
        dic_path,
        line,
        column,
        format!(
            "范围循环缺少{missing}：`{start}~{end}` 两端都要写（形如 `循环:i=0~%上%`；起点是 0 时也可直接写次数 `循环:i=%上%`）；缺失端运行时会按 1 兜底，实际只跑一轮，和预期区间完全不同"
        ),
    ));
}

/// 字面量次数为 0 时给出 NEB0046：次数默认就是 0，循环体不会执行。
fn warn_zero_literal_count(
    head: &str,
    line: i64,
    column: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let count = head.split_once('=').map_or(head, |(_, count)| count);
    if count.contains('~') {
        return;
    }
    let Ok(count) = count.trim().parse::<i64>() else {
        return;
    };
    if count != 0 {
        return;
    }
    warnings.push(BuildWarning::new(
        crate::diagnostic::code::LOOP_COUNT_ZERO,
        "warning",
        dic_path,
        line,
        column,
        "循环次数为 0，循环体不会执行；次数默认就是 0，请填写实际次数（无限循环请改用 条件循环:）",
    ));
}

/// 预扫描循环框开启行：`LOOP_OPEN` 必须携带 `=` 指定次数（变量=次数 / 变量=起始~终止）。
fn check_loop_count_required(
    lines: &[String],
    line_nums: &[i64],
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
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        let head = t
            .strip_prefix("let ")
            .or_else(|| t.strip_prefix("var "))
            .unwrap_or(t);
        if let Some(rest) = head.strip_prefix(crate::syntax::LOOP_OPEN) {
            let rest = rest
                .strip_prefix("var ")
                .or_else(|| rest.strip_prefix("let "))
                .unwrap_or(rest);
            let line = line_nums.get(i).copied().unwrap_or((i + 1) as i64);
            if !rest.contains('=') && rest.trim().parse::<i64>().is_err() {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::LOOP_COUNT_REQUIRED,
                    "error",
                    dic_path,
                    line,
                    crate::diagnostic::indent_column(&lines[i]),
                    "循环框缺少 `=`：必须写 `循环:i=次数`、`循环:整数次数`（如 `循环:10`）或 `循环:i=起始~终止`；永不自动退出的循环请改用 `条件循环:条件`",
                ));
            } else {
                let column = crate::diagnostic::indent_column(&lines[i]);
                warn_zero_literal_count(rest, line, column, dic_path, warnings);
                check_reversed_literal_range(rest, line, column, dic_path, warnings);
                check_range_missing_bound(rest, line, column, dic_path, warnings);
                warn_zero_start_range(rest, line, column, dic_path, warnings);
            }
        }
        i += 1;
    }
}

/// 范围循环起点写死 0（`循环:i=0~%上%`）时报 NEB0096：`0~N` 与次数写法 `N` 完全等价。
///
/// 文档里两种写法本来就是同一件事（都从 0 开始跑 N 次），起点是 0 时范围纯属多余；
/// 起点不为 0（`2~%上%`）才需要范围写法。缺终点 / 倒序 / 终点为 0 的写法交给
/// NEB0091 / NEB0041 / NEB0046，这里不重复报。
fn warn_zero_start_range(
    head: &str,
    line: i64,
    column: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let Some((var, bounds)) = head.split_once('=') else {
        return;
    };
    let Some((start, end)) = bounds.split_once('~') else {
        return;
    };
    let (var, start, end) = (var.trim(), start.trim(), end.trim());
    if start != "0" || var.is_empty() || end.is_empty() {
        return;
    }
    if let Ok(n) = end.parse::<i64>() {
        if n <= 0 {
            return;
        }
    }
    warnings.push(BuildWarning::new(
        crate::diagnostic::code::LOOP_ZERO_START,
        "warning",
        dic_path,
        line,
        column,
        format!(
            "`循环:{var}=0~{end}` 的起点是 0：范围 `0~{end}` 与次数写法 `{end}` 等价（都从 0 跑 {end} 次），直接写 `循环:{var}={end}` 即可"
        ),
    ));
}

/// 报错：$...$ 函数段未闭合（缺少结尾 $）。
/// `$引入` 只在头部（第一个块外空行之前）生效；写在正文里会被静默忽略，
/// 既不引入任何内容、也不报错。删某个引入时留下的空行会把整个头部截断，
/// 后续 `$引入` 全部掉到正文里失效——这种失效极难自查，直接给一条警告。
fn check_import_outside_header(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let Some(boundary) = crate::syntax::first_blank_outside_block(lines) else {
        return;
    };
    let mut in_comment = false;
    let mut text_delim: Option<String> = None;
    for (i, raw) in lines.iter().enumerate().skip(boundary) {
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
        if let Some((delim, _)) = text_box_open(t) {
            text_delim = Some(delim.to_string());
            continue;
        }
        if crate::syntax::parse_import_line(t).is_none() {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::IMPORT_OUTSIDE_HEADER,
            "warning",
            dic_path,
            (i + 1) as i64,
            crate::diagnostic::indent_column(raw),
            "`$引入` 只在文件头部（第一个块外空行之前）生效；这一行不会引入任何内容，也不会报错",
        ));
    }
}

/// 词库里真正会被执行的代码行（去掉注释块与 `"""` 文本框）。
fn code_lines(lines: &[String]) -> Vec<(usize, String)> {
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
fn is_ref_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 一行里 `:@名称` 形式的引用（赋值右值位置）。跳过 `:=@结构`（JSON 字段类型声明）
/// 与 `%函数@名%`、广播调用 `广播 $名称 数据$` 这类 `@` 不处于值位置的写法。
fn struct_refs(line: &str) -> Vec<String> {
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
fn collect_ref_names(code: &[(usize, String)], out: &mut std::collections::HashSet<String>) {
    for (_, t) in code {
        if t.starts_with('[') {
            let (category, _class, param, name) = crate::syntax::parse_trigger_prefix(t);
            match category.as_str() {
                "JSON" | "公开JSON" => {
                    out.insert(name);
                }
                "函数" | "公开函数" | "广播函数" | "装饰器" | "类型函数"
                | "公开类型函数" => {
                    if !param.is_empty() {
                        for p in crate::inputs::parse_param_spec(&param).names {
                            out.insert(p.name);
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
fn collect_lib_ref_names(dir: &std::path::Path, out: &mut std::collections::HashSet<String>) -> bool {
    collect_lib_ref_names_at(dir, out, 0)
}

fn collect_lib_ref_names_at(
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
fn collect_public_json_names(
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

/// `@名称` 运行期按变量查，查不到就原样输出成文本、不报错。库内完全找不到这个名字时告警。
/// 库根解析不出来（词库不在 `<程序目录>/pkg` 下）时直接跳过：这种场景下无法区分
/// 「真的漏了」和「声明在别的库/别的文件」，报了也是误报。
fn check_unknown_struct_ref(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let code = code_lines(lines);
    let mut refs: Vec<(usize, String)> = Vec::new();
    // `[JSON]` / `[公开JSON]` 词条里的 `键:@名` 是字段类型声明（与 `键:?` 同族），
    // 不产生值，不该当成引用去查库。
    let mut in_json = false;
    for (i, t) in &code {
        if t.starts_with('[') {
            let (category, _, _, _) = crate::syntax::parse_trigger_prefix(t);
            in_json = matches!(category.as_str(), "JSON" | "公开JSON");
            continue;
        }
        if in_json {
            continue;
        }
        for name in struct_refs(t) {
            refs.push((*i, name));
        }
    }
    if refs.is_empty() {
        return;
    }
    let Some(root) = crate::imports::lib_root_of(dic_path) else {
        return;
    };
    let mut known = std::collections::HashSet::new();
    collect_ref_names(&code, &mut known);
    let dir = crate::imports::import_target_abs(&root);
    if !collect_lib_ref_names(&dir, &mut known) {
        return;
    }
    let mut unknown: Vec<(usize, String)> = refs
        .into_iter()
        .filter(|(_, name)| !known.contains(name))
        .collect();
    if unknown.is_empty() {
        return;
    }
    // 本库查不到时才扫全 pkg：`[公开JSON]` 常量是对其他库公开的，`@名称` 可以跨库复制。
    collect_public_json_names(&crate::layout::pkg_root(), &mut known, 0);
    unknown.retain(|(_, name)| !known.contains(name));
    for (i, name) in unknown {
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::UNKNOWN_STRUCT_REF,
            "warning",
            dic_path,
            (i + 1) as i64,
            crate::diagnostic::indent_column(&lines[i]),
            format!(
                "`@{name}` 在本库找不到：`[JSON]{name}` 可能拼错，或它所在的库漏了 `$引入`；运行期会原样输出成文本"
            ),
        ));
    }
}

fn check_unclosed_dollar(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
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
                crate::diagnostic::code::UNCLOSED_DOLLAR,
                "error",
                dic_path,
                (i + 1) as i64,
                crate::diagnostic::indent_column(&lines[i])
                    + t[..pos].chars().count() as i64,
                "`$...$` 未闭合（缺少结尾 `$`）：该段会被当作普通文本原样输出、函数不会执行；请补上结尾 `$`",
            ));
        }
        i += 1;
    }
}

/// 多行数据块的闭合符：结构块 / 结构体数组块。
fn data_block_closer(t: &str) -> Option<char> {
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
fn data_literal_value(t: &str) -> bool {
    let Some(a) = crate::syntax::lex_assign(t) else {
        return false;
    };
    let v = a.value.trim_start();
    v.starts_with('{')
        || v.starts_with('[')
        || v.starts_with("@{")
        || v.starts_with("@[")
}

/// 报错：函数框默认参数写法 `变量:[函数=默认参数]` 已移除，统一写 `变量:[函数]`。
fn check_removed_func_default(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains("[函数=") {
            return;
        }
        let Some(a) = crate::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value || !a.value.trim().starts_with("[函数=") {
            return;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::GENERIC,
            "error",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(raw),
            "`[函数=默认参数]` 已移除：函数框统一写 `变量:[函数]`".to_string(),
        ));
    });
}

/// 报错：函数框头 `变量:[函数]` 后加了空格（参数必须紧跟 `[函数]`）。
fn check_func_box_header_space(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some(a) = crate::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value || a.key.is_empty() {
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
            crate::diagnostic::code::INVALID_FUNC_PARAM,
            "error",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::column_at(raw, pos),
            "`[函数]` 后不要加空格：参数紧跟标记（写 `变量:[函数]甲 乙`）".to_string(),
        ));
    });
}

/// 报错：`[...]` 里再写 `$...$`（嵌套调用已移除）。
fn check_nested_calls(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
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
                crate::diagnostic::code::NESTED_CALL,
                "error",
                dic_path,
                (i + 1) as i64,
                crate::diagnostic::indent_column(&lines[i]) + t[..pos].chars().count() as i64,
                "`$...$` 不能嵌套在 `[...]` 中：先写 `变量:$函数 参数$` 取结果，再在 `[...]` 里用 `%变量%` 参与运算",
            ));
        }
        i += 1;
    }
}

/// 赋值右值整段是 `[...]`，且去掉其中 `$...$` 调用后仍是算术 / 字符串表达式。
fn bracket_call_arith_assignment(line: &str) -> bool {
    let Some(a) = crate::syntax::lex_assign(line) else {
        return false;
    };
    if a.op != crate::syntax::AssignOp::Value {
        return false;
    }
    let v = a.value.trim();
    if !v.starts_with('[') || !v.ends_with(']') || v.len() < 2 {
        return false;
    }
    let inner = &v[1..v.len() - 1];
    let mut kept = String::new();
    crate::interp::build_func_str(
        inner,
        |_| (String::new(), false),
        |s| {
            kept.push_str(s);
            (String::new(), false)
        },
    );
    !kept.trim().is_empty() && crate::count::is_string_or_arith_expr(&kept)
}

/// 返回行内第一个「内部含未转义 `$`」的 `[` 的字节下标。
fn nested_dollar_in_bracket(line: &str) -> Option<usize> {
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

/// 解析返回类型：先按内置类型，再按**先声明**的 `[JSON]` 结构体名。
///
/// 返回类型不再接受内联 `{...}`：结构化返回写 `=> 结构体名`，只校验 JSON 写 `=> JSON`。
fn parse_return_type(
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
fn split_json_field(line: &str) -> Option<(&str, &str, bool)> {
    let colon = line.find(':')?;
    if line[colon..].starts_with("::") {
        Some((&line[..colon], &line[colon + 2..], true))
    } else {
        Some((&line[..colon], &line[colon + 1..], false))
    }
}

/// `[JSON]` 正文是否还在用旧写法：`键=值` / `键:=值`（已统一为 `键::值` / `键:值`）。
fn json_field_uses_old_syntax(line: &str) -> bool {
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

/// `[JSON]` 正文里的字段类型声明：`键:@结构体` / `键:@[]结构体`（只声明类型，不产生值）。
fn json_struct_type_decl(line: &str) -> bool {
    let t = line.trim();
    let Some(colon) = t.find(':') else {
        return false;
    };
    if t[colon..].starts_with("::") {
        return false;
    }
    t[colon + 1..].trim().starts_with('@')
}

/// `[JSON]` 正文里的可缺省字段声明：`键:?`（只声明键，不产生值；未赋值时不出现）。
fn json_optional_field_decl(line: &str) -> bool {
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
fn json_struct_ref_type(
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
    Some(if is_list { Type::List(Box::new(ty)) } else { ty })
}

/// 把 `键=值` / `键:=值` 的默认值推断成字段类型（`=` 视为文本，`:=` 按 JSON 值）。
fn json_default_type(value: &str, as_string: bool) -> crate::types::Type {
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

fn insert_struct_field(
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

/// 收集 `[JSON]名称` 定义的结构体字段类型（附定义行号），供 `=> 名称` 返回类型引用。
fn collect_json_struct_types(lines: &[String]) -> HashMap<String, (usize, crate::types::Type)> {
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
        let mut fields: Vec<(String, Type)> = Vec::new();
        let def_line = i;
        i += 1;
        while i < lines.len() && !lines[i].trim().is_empty() {
            let body = lines[i].trim();
            if !body.starts_with("//") {
                if let Some((key, value, as_string)) = split_json_field(body) {
                    let path: Vec<&str> = key
                        .trim()
                        .split('.')
                        .map(str::trim)
                        .filter(|p| !p.is_empty() && *p != "[]")
                        .collect();
                    if !path.is_empty() {
                        let ty = if as_string {
                            Type::Text
                        } else if value.trim() == "?" {
                            Type::Optional(Box::new(Type::Any))
                        } else {
                            json_struct_ref_type(value, &out)
                                .unwrap_or_else(|| json_default_type(value, false))
                        };
                        insert_struct_field(&mut fields, &path, ty);
                    }
                }
            }
            i += 1;
        }
        out.insert(name.trim().to_string(), (def_line, Type::Record(fields)));
    }
    out
}

/// 报错：函数头参数语法。
fn check_func_header_params(
    lines: &[String],
    structs: &HashMap<String, (usize, crate::types::Type)>,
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
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op == crate::syntax::AssignOp::Value && !a.key.is_empty() {
                let rest = a
                    .value
                    .trim()
                    .strip_prefix(crate::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"));
                if let Some(rest) = rest {
                    let header = crate::syntax::parse_func_box_header(rest);
                    let spec = crate::inputs::parse_param_spec(&header.params);
                    if !header.params.trim().is_empty()
                        && spec.names.is_empty()
                        && header.params.trim() != ".."
                    {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::INVALID_FUNC_PARAM,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[i]),
                            "函数框头只允许空格分隔的命名参数（如 `变量:[函数]甲 乙=默认值`），不支持数字规则",
                        ));
                    }
                    for p in &spec.names {
                        let Some(ty) = p.ty.as_deref() else {
                            continue;
                        };
                        if let Err(e) = crate::types::parse_type_in(ty, &header.type_params) {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::UNKNOWN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::diagnostic::indent_column(&lines[i]),
                                format!("类型标注：{}", e),
                            ));
                        }
                    }
                    if let Some(ret) = &header.ret {
                        if ret.is_empty() {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::MISSING_RETURN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::diagnostic::indent_column(&lines[i]),
                                "返回类型标注：`=>` 后缺少类型",
                            ));
                        } else if let Err(e) =
                            parse_return_type(ret, structs, i, &header.type_params)
                        {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::UNKNOWN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::diagnostic::indent_column(&lines[i]),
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
            let (category, _, param, name) = crate::syntax::parse_trigger_prefix(t);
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
                    let spec = crate::inputs::parse_param_spec(&param);
                    let (_, type_params) = crate::syntax::split_type_params(&name);
                    if spec.names.is_empty() && param.trim() != ".." {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::INVALID_FUNC_PARAM,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[i]),
                            "函数头只允许空格分隔的命名参数（如 `[函数]名称 甲 乙=默认值`），不支持数字规则",
                        ));
                    }
                    for p in &spec.names {
                        let Some(ty) = p.ty.as_deref() else {
                            continue;
                        };
                        if let Err(e) = crate::types::parse_type_in(ty, &type_params) {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::UNKNOWN_TYPE,
                                "error",
                                dic_path,
                                (i + 1) as i64,
                                crate::diagnostic::indent_column(&lines[i]),
                                format!("类型标注：{}", e),
                            ));
                        }
                    }
                }
                if let (_, Some(ret)) = crate::syntax::split_return_annotation(t) {
                    let (_, type_params) = crate::syntax::split_type_params(&name);
                    if ret.is_empty() {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::MISSING_RETURN_TYPE,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[i]),
                            "返回类型标注：`=>` 后缺少类型",
                        ));
                    } else if let Err(e) = parse_return_type(&ret, structs, i, &type_params) {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::UNKNOWN_TYPE,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[i]),
                            format!("返回类型标注：{}", e),
                        ));
                    }
                }
            }
        }
        i += 1;
    }
}

/// 文本里是否存在「未配对的 $」且其后紧跟疑似函数名首字符； 命中时返回该 $ 的字节下标（用于诊断列号）。
fn unclosed_dollar_at(s: &str) -> Option<usize> {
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
        if bs % 2 != 0 {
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

/// 预扫描文本框块：内容本身是合法 JSON 对象/数组时给出告警，建议改用原样 JSON 框 （变量:{ / 变量:[ … } / ]）。仅针对赋值形式（带变量名）：无变量名的输出框 换成原样 JSON 框后不再输出，语义不同，不提示。
fn warn_text_box_json(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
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
        let Some((delim, var_name)) = text_box_open(t) else {
            i += 1;
            continue;
        };
        let start = i;
        let mut content: Vec<String> = Vec::new();
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim() != delim {
            content.push(lines[j].trim().to_string());
            j += 1;
        }
        let closed = j < lines.len();
        if closed && !var_name.is_empty() && !content.is_empty() {
            let joined = content.join("\n");
            if !joined.contains('%') && !joined.contains('$') {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined) {
                    if v.is_object() || v.is_array() {
                        let (open, close) = if v.is_array() { ("[", "]") } else { ("{", "}") };
                        let head = format!("{}:{}", var_name, open);
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::TEXTBOX_JSON,
                            "warning",
                            dic_path,
                            (start + 1) as i64,
                            crate::diagnostic::indent_column(&lines[start]),
                            format!(
                                "文本框内容是一段合法 JSON，建议改用原样 JSON 框（`{}` … `{}`）直接书写，更直观且不用手工拼 JSON 文本",
                                head, close
                            ),
                        ));
                    }
                }
            }
        }
        i = if closed { j + 1 } else { lines.len() };
    }
}

const MAX_INDENT_ISSUES: usize = 20;

/// finally 的静态检查：必须紧跟 try；finally 内的跳出不会改变外层结果，给出警告。
fn check_finally_usage(
    lines: &[String],
    line_nums: &[i64],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut in_finally = false;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let line_no = line_nums.get(i).copied().unwrap_or(0);
        if t == "finally:" {
            let prev = lines[..i]
                .iter()
                .rev()
                .map(|l| l.trim())
                .find(|l| !l.is_empty());
            if prev != Some(crate::syntax::TRY_CLOSE) {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::FINALLY_USAGE,
                    "warning",
                    dic_path,
                    line_no,
                    1,
                    "finally 必须紧跟在 `try` 块的 `结束` 之后（缩进写法要求与 try 同缩进），否则不会与 try 配对",
                ));
            }
            in_finally = true;
            continue;
        }
        if t == crate::syntax::FINALLY_CLOSE {
            in_finally = false;
            continue;
        }
        if !in_finally {
            continue;
        }
        let jump = ["返回", ">跳过", ">中断", "return", "break", "continue"]
            .iter()
            .find(|k| t == **k || t.starts_with(&format!("{k} ")))
            .copied();
        if let Some(k) = jump {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::FINALLY_USAGE,
                "warning",
                dic_path,
                line_no,
                1,
                format!("finally 中的 {k} 会覆盖原有结果；请把返回/终止放到 try 之后"),
            ));
        }
    }
}

/// 判断条件里除 `$...$` 内部外不应出现空格：空格会参与文本判断，可能把条件拆成多段。
fn check_if_condition_spaces(
    lines: &[String],
    line_nums: &[i64],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |i, raw| {
        let t = raw.trim();
        let rest = t
            .strip_prefix("否则如果:")
            .or_else(|| t.strip_prefix("如果:"));
        let Some(rest) = rest else {
            return;
        };
        let Some(rel) = first_space_outside_dollar(rest) else {
            return;
        };
        let offset = raw.len() - rest.len();
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::IF_CONDITION_SPACE,
            "warning",
            dic_path,
            line_nums.get(i).copied().unwrap_or(0),
            crate::diagnostic::column_at(raw, offset + rel),
            "`如果:` 条件里不要写空格：空格会参与文本判断，可能把条件拆成多段；`$...$` 内的空格不受影响",
        ));
    });
}

/// 条件里第一个 `$...$` 之外的空格 / 制表符字节位置。
fn first_space_outside_dollar(text: &str) -> Option<usize> {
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

/// 匹配块静态检查：不可达分支（`NEB0040`）与枚举穷尽性（`NEB0081`），一次扫描。
///
/// 直接在**原始源码行**上按块栈判定，不依赖 `normalize_indent_if` 生成的内部行标记：
/// 块边界由 `结束` / `如果尾` 与分支缩进共同确定。穷尽性只处理能静态确定枚举名的匹配块
/// （`%X.变体%` 且 `X` 唯一来自 `$枚举 名 ...$`），任何一步不能确定就跳过，不做猜测。
fn check_match_blocks(
    lines: &[String],
    enums: &HashMap<String, EnumDecl>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let var_enum = enum_vars(lines, enums);

    struct MatchCtx {
        /// 能静态确定的枚举名（`%X.变体%` 且 X 的枚举唯一）；未知时为 None。
        enum_name: Option<String>,
        branch_indent: Option<usize>,
        /// 已出现的枚举变体（用于穷尽性）。
        covered: std::collections::HashSet<String>,
        /// 已出现的模式原文（用于重复模式判定）。
        seen: std::collections::HashSet<String>,
        /// 已写 `否则`。
        fallback: bool,
        /// 已写 `_` / `%名%` 兜底模式。
        wildcard: bool,
        line: i64,
    }
    enum Frame {
        Match(MatchCtx),
        If,
        Other,
    }
    let mut stack: Vec<Frame> = Vec::new();

    let settle = |ctx: MatchCtx, warnings: &mut Vec<BuildWarning>| {
        if ctx.fallback || ctx.wildcard || ctx.covered.is_empty() {
            return;
        }
        let Some(enum_name) = ctx.enum_name.as_deref() else {
            return;
        };
        let Some(decl) = enums.get(enum_name) else {
            return;
        };
        // 分支里出现非本枚举变体（说明匹配的其实是别的文本），不做穷尽判断。
        if !ctx
            .covered
            .iter()
            .all(|name| decl.variant(name).is_some())
        {
            return;
        }
        let missing: Vec<&str> = decl
            .variants
            .iter()
            .map(|v| v.name.as_str())
            .filter(|name| !ctx.covered.contains(*name))
            .collect();
        if missing.is_empty() {
            return;
        }
        let listed = missing
            .iter()
            .map(|name| format!("「{name}」"))
            .collect::<Vec<_>>()
            .join("、");
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::ENUM_MATCH_INCOMPLETE,
            "warning",
            dic_path,
            ctx.line,
            1,
            format!(
                "枚举「{enum_name}」的匹配没有覆盖全部变体：缺少 {listed}；请补分支，或在末尾写 `否则` / `如果是:_` 兜底"
            ),
        ));
    };

    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        let indent = crate::diagnostic::indent_column(raw).saturating_sub(1) as usize;
        if t == "结束" {
            if let Some(Frame::Match(ctx)) = stack.pop() {
                settle(ctx, warnings);
            }
            continue;
        }
        if t == "如果尾" {
            // 只收到最近的判断块；栈里没有判断块时不动其它块（缺闭合行另有诊断）。
            if let Some(pos) = stack.iter().rposition(|f| matches!(f, Frame::If)) {
                while stack.len() > pos {
                    stack.pop();
                }
            }
            continue;
        }
        // 匹配块内的 `如果是:` / `否则`：首个分支的缩进为基准，更深缩进按嵌套块处理。
        let branch = match stack.last_mut() {
            Some(Frame::Match(ctx)) => {
                let is_branch_head =
                    t.starts_with(crate::syntax::MATCH_CASE_HEAD) || t == "否则";
                is_branch_head
                    && match ctx.branch_indent {
                        None => {
                            ctx.branch_indent = Some(indent);
                            true
                        }
                        Some(base) => indent <= base,
                    }
            }
            _ => false,
        };
        if branch {
            let Some(Frame::Match(ctx)) = stack.last_mut() else {
                continue;
            };
            if t == "否则" {
                if ctx.fallback || ctx.wildcard {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::UNREACHABLE_PATTERN,
                        "warning",
                        dic_path,
                        (i + 1) as i64,
                        1,
                        "该 否则 分支不可达：前面已有兜底分支",
                    ));
                }
                ctx.fallback = true;
                continue;
            }
            let rest = t
                .trim_start_matches(crate::syntax::MATCH_CASE_HEAD)
                .trim();
            if rest.is_empty() {
                continue;
            }
            let (pat, guard) = crate::pattern::split_guard(rest);
            let pat = pat.trim();
            if pat.is_empty() {
                continue;
            }
            let is_wild = pat == "_" || (pat.starts_with('%') && pat.ends_with('%'));
            // 不可达判定与重复判定：带守卫的分支可能落到后面的分支，不参与。
            if guard.is_none() {
                let reason = if ctx.fallback {
                    Some("否则 之后的分支永远不可达")
                } else if ctx.wildcard {
                    Some("通配/绑定模式之后的分支永远不可达")
                } else {
                    None
                };
                if let Some(text) = reason {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::UNREACHABLE_PATTERN,
                        "warning",
                        dic_path,
                        (i + 1) as i64,
                        1,
                        text,
                    ));
                    continue;
                }
                if !ctx.seen.insert(pat.to_string()) {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::UNREACHABLE_PATTERN,
                        "warning",
                        dic_path,
                        (i + 1) as i64,
                        1,
                        format!("模式 {pat} 重复，该分支不可达"),
                    ));
                    continue;
                }
                if is_wild {
                    ctx.wildcard = true;
                    continue;
                }
            }
            if is_wild {
                continue;
            }
            // 复杂模式（对象 / 列表 / 范围 / 正则）不是枚举变体形式。
            if pat.starts_with('{')
                || pat.starts_with('[')
                || pat.starts_with("~=")
                || pat.contains('~')
            {
                continue;
            }
            for one in pat.split('|') {
                let one = one.trim();
                if !one.is_empty() && !one.contains(char::is_whitespace) {
                    ctx.covered.insert(one.to_string());
                }
            }
            continue;
        }
        if t.starts_with("匹配:") {
            // 变量名恰好是 `匹配` 的赋值不是匹配块，按普通行跳过。
            if !crate::syntax::is_match_block_header(lines, i) {
                continue;
            }
            let ctx = MatchCtx {
                enum_name: match_target_enum(t.trim_start_matches("匹配:"), &var_enum),
                branch_indent: None,
                covered: std::collections::HashSet::new(),
                seen: std::collections::HashSet::new(),
                fallback: false,
                wildcard: false,
                line: (i + 1) as i64,
            };
            stack.push(Frame::Match(ctx));
            continue;
        }
        if t.starts_with("如果:") || t.starts_with("否则如果:") {
            stack.push(Frame::If);
            continue;
        }
        if crate::syntax::block_open(t).is_some() {
            stack.push(Frame::Other);
        }
    }
    // 文件末尾未闭合的匹配块（缺 `结束` 不再报错）：仍然结算一次。
    while let Some(frame) = stack.pop() {
        if let Frame::Match(ctx) = frame {
            settle(ctx, warnings);
        }
    }
}

/// 扫描整篇源码，建立「变量名 → 枚举名」映射。
///
/// 只认 `变量:$枚举 枚举名 ...$` 这种唯一形态；同名变量对应多个枚举时视为不确定，
/// 直接移出映射（宁可漏报，也不误报）。
fn enum_vars(
    lines: &[String],
    enums: &HashMap<String, EnumDecl>,
) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut conflicted: Vec<String> = Vec::new();
    for raw in lines {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::syntax::AssignOp::Value {
            continue;
        }
        let Some(name) = enum_ctor_name(&a.value) else {
            continue;
        };
        if !enums.contains_key(&name) {
            continue;
        }
        let key = a.key.trim();
        if key.is_empty() || key.contains('%') {
            continue;
        }
        match map.get(key) {
            Some(prev) if prev != &name => conflicted.push(key.to_string()),
            Some(_) => {}
            None => {
                map.insert(key.to_string(), name);
            }
        }
    }
    for key in conflicted {
        map.remove(&key);
    }
    map
}

/// 从整段 `$枚举 枚举名 变体 ...$` 里取出枚举名；不是这个形态就返回 None。
fn enum_ctor_name(value: &str) -> Option<String> {
    let v = value.trim();
    let rest = v.strip_prefix('$')?.strip_suffix('$')?;
    let mut parts = rest.split_whitespace();
    if parts.next()? != "枚举" {
        return None;
    }
    parts.next().map(str::to_string)
}

/// 匹配对象 `%X.变体%` → 变量名 `X`；其它形态返回 None。
fn match_target_enum(
    expr: &str,
    var_enum: &HashMap<String, String>,
) -> Option<String> {
    let e = expr.trim();
    let e = e.strip_prefix("%@").or_else(|| e.strip_prefix('%'))?;
    let e = e.strip_suffix('%')?;
    let e = e.strip_suffix(".变体")?;
    if e.is_empty() || e.contains('%') {
        return None;
    }
    let root = e.split('.').next()?;
    var_enum.get(root).cloned()
}

/// Nebula2归一化，并把块结构诊断并入编译告警。
fn normalize_indent_body(
    text: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) -> (Vec<String>, Vec<i64>) {
    check_if_condition_spaces(text, line_nums, dic_path, warnings);
    let (out, nums, issues) =
        crate::syntax::normalize_expanded_if(text, line_nums, fallback_line, Vec::new());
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
            crate::diagnostic::code::INDENT_IF_INDENT,
            "error",
            dic_path,
            line,
            1,
            text,
        ));
    }
    (out, nums)
}

/// 逐行遍历参与执行的源码行：跳过块注释、行注释与文本框内容。
fn for_each_code_line<F: FnMut(usize, &str)>(lines: &[String], mut f: F) {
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

/// 函数正文最后一条有效语句是无值 `返回` / `return` 时告警。
///
/// 与「多余的 `如果尾`」同属冗余收尾写法：函数走到正文末尾本来就会结束，
/// 末尾这条不带值的 `返回`（compile.rs 里的 `Op::Halt`）只是 `return rt.output()`，
/// 既不清空已累积的输出、也不阻断调用方，写与不写等价。
/// 块内（判断 / 循环 / try 等）的 `返回` 是提前退出，删掉会改变控制流，不能报。
fn check_tail_empty_return(
    texts: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    trigger: &str,
    category: &str,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if !matches!(
        category,
        "函数" | "公开函数" | "广播函数" | "装饰器" | "内部" | "测试" | "变量" | "公开变量"
    ) && !category.starts_with("类型函数::")
        && !category.starts_with("公开类型函数::")
    {
        return;
    }
    // 最后一条「代码行」：空行、注释、文本框内部都不算收尾语句。
    let mut code_lines: Vec<usize> = Vec::new();
    for_each_code_line(texts, |i, raw| {
        if !raw.trim().is_empty() {
            code_lines.push(i);
        }
    });
    let Some(&i) = code_lines.last() else {
        return;
    };
    if !matches!(texts[i].trim(), "返回" | "return") {
        return;
    }
    // 这一行必须位于正文顶层：回放块状态，块里的 `返回` 是提前退出。
    let mut tracker = crate::syntax::BlockTracker::new();
    for (j, raw) in texts.iter().enumerate().take(i) {
        if raw.trim().is_empty() {
            continue;
        }
        tracker.feed_with_next(raw, crate::syntax::next_nonblank_line(texts, j + 1));
    }
    if tracker.is_open() {
        return;
    }
    let line = line_nums
        .get(i)
        .copied()
        .filter(|n| *n > 0)
        .unwrap_or(fallback_line);
    // 上一条语句就是空对象 / 空数组字面量：`{}` / `[]` 只是先被输出、再由这条 `返回` 带出。
    // 它同时是正文首条语句时才给合并建议——前面若有别的输出，`返回 {}` 会提前截断、丢掉那些输出。
    let bare_literal = if code_lines.len() == 2 {
        let first = texts[code_lines[0]].trim();
        matches!(first, "{}" | "[]").then_some(first)
    } else {
        None
    };
    // 正文只有这一条裸 `返回` 时，函数本身就是无用的空函数：删这一行只是把它变成
    // 真正的空函数（NEB0088），所以提示应指向「删函数 / 写注释」，而不是「删这一行」。
    let message = if code_lines.len() == 1 {
        format!(
            "函数「{trigger}」正文只有一条不带值的 `返回`：等价于空函数，删掉这一行也还是空函数；不需要这个函数就删除整个函数，或写一行注释占位，需要返回值就补上 `返回 值`"
        )
    } else if let Some(v) = bare_literal {
        format!(
            "函数「{trigger}」正文只有一行 `{v}` 和一条不带值的 `{ret}`：`{v}` 先被输出、`{ret}` 再把它当返回值带出；\
             把这一行输出直接改成 `{ret} {v}`（删掉末尾的 `{ret}`），结果一致也更明确，不依赖「输出即返回值」这条隐式规则",
            ret = texts[i].trim()
        )
    } else {
        format!(
            "函数「{trigger}」正文结尾多余的 `返回`：上方的输出在走到正文末尾时就会自动作为返回值带出，末尾这条不带值的 `返回` 不会改变结果；请删除，或补上要返回的值（`返回 值`）"
        )
    };
    warnings.push(BuildWarning::new(
        crate::diagnostic::code::TAIL_EMPTY_RETURN,
        "warning",
        dic_path,
        line,
        crate::diagnostic::indent_column(&texts[i]),
        message,
    ));
}

#[derive(Default)]
struct VarScope {
    names: HashSet<String>,
    dyn_prefixes: Vec<String>,
    allow_unknown: bool,
}

impl VarScope {
    fn declare(&mut self, key: &str) {
        let key = key.trim();
        if key.is_empty() || key.starts_with('.') || key.starts_with('*') || key.contains('.') {
            return;
        }
        if let Some(p) = key.find('%') {
            let prefix = key[..p].trim();
            if !prefix.is_empty() {
                self.dyn_prefixes.push(prefix.to_string());
            }
            return;
        }
        self.names.insert(key.to_string());
    }

    /// 声明 [函数]名 参数 的参数变量：命名参数与 参数1..N。
    fn declare_param_rule(&mut self, rule: &str) {
        let spec = crate::inputs::parse_param_spec(rule);
        for (i, p) in spec.names.iter().enumerate() {
            self.names.insert(p.name.clone());
            self.names.insert(format!("参数{}", i + 1));
        }
        if let Some(max) = spec.max {
            for i in 1..=max {
                self.names.insert(format!("参数{}", i));
            }
        } else if spec.names.is_empty() {
            if let Some(bound) = rule.trim().strip_suffix("..") {
                if let Ok(n) = bound.trim().parse::<usize>() {
                    for i in 1..=n {
                        self.names.insert(format!("参数{}", i));
                    }
                }
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        self.names.contains(name)
            || self
                .dyn_prefixes
                .iter()
                .any(|p| name.starts_with(p.as_str()))
    }
}

/// 块头保留名：如果: / 如果是: / 匹配: 等会被 lex_assign 误认成赋值。
fn is_block_key(key: &str) -> bool {
    matches!(
        key,
        "如果"
            | "如果是"
            | "否则如果"
            | "否则"
            | "匹配"
            | "循环"
            | "遍历"
            | "条件循环"
            | "try"
            | "执行函数"
            | "函数"
            | "测试"
    )
}

/// 循环框头里的变量声明部分：返回（框类型, 去掉声明前缀与内部标记后的头）。
fn loop_head_of(t: &str) -> Option<(&'static str, &str)> {
    let bare = t
        .strip_prefix("var ")
        .or_else(|| t.strip_prefix("let "))
        .unwrap_or(t);
    for (marker, kind) in [
        (crate::syntax::LOOP_OPEN, "loop"),
        (crate::syntax::EACH_OPEN, "each"),
        (crate::syntax::FOREVER_OPEN, "forever"),
    ] {
        if let Some(rest) = t.strip_prefix(marker).or_else(|| bare.strip_prefix(marker)) {
            return Some((kind, rest.strip_prefix("var ").unwrap_or(rest)));
        }
    }
    for (marker, kind) in [
        ("循环:", "loop"),
        ("遍历:", "each"),
        ("条件循环:", "forever"),
    ] {
        if let Some(rest) = bare.strip_prefix(marker) {
            return Some((kind, rest.trim_end_matches(':')));
        }
    }
    None
}

fn collect_var_scope(lines: &[String]) -> VarScope {
    let mut s = VarScope::default();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        // 变量名恰好是 `匹配` 的赋值（内部标记形态）：仍然声明该变量。
        if crate::syntax::match_assign_rest(t).is_some() {
            s.declare("匹配");
        }
        if t.contains("$系统变量") || (t.contains("继承") && t.contains("$执行词库")) {
            s.allow_unknown = true;
        }
        if let Some((kind, rest)) = loop_head_of(t) {
            match kind {
                "each" => {
                    if let Some((names, _)) = rest.split_once('=') {
                        for n in names.split(',') {
                            s.declare(n);
                        }
                    }
                }
                "loop" => {
                    if let Some((name, _)) = rest.split_once('=') {
                        s.declare(name);
                    }
                }
                _ => {
                    let name = rest.trim();
                    if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        s.declare(name);
                    }
                }
            }
        } else if let Some(rest) = t.strip_prefix("try=") {
            s.declare(rest.trim_end_matches(':'));
        } else if let Some(normalized) = crate::syntax::indent_async_assign(t) {
            if let Some((key, _)) = normalized.split_once(':') {
                // `#:` 是匿名异步，不产生变量。
                if key.trim() != "#" {
                    s.declare(key);
                }
            }
        }
        if t.starts_with('[') {
            let (category, class, param, rest) = parse_trigger_prefix(t);
            if matches!(category.as_str(), "JSON" | "公开JSON") {
                s.declare(&rest);
            }
            // `[变量]名` / `[公开变量]名`（顶层）：`%名%` 读到的是变量函数，不算未声明。
            if matches!(category.as_str(), "变量" | "公开变量") && class.is_empty() {
                s.declare(&rest);
            }
            if !param.is_empty() {
                s.declare_param_rule(&param);
            }
        }
        if let Some(a) = crate::syntax::lex_assign(t) {
            if !a.key.is_empty() && !is_block_key(&a.key) {
                for key in a.key.split(',') {
                    s.declare(key);
                }
            }
            // 函数框头 `变量:[函数]甲 乙=默认值 => 类型`：参数名计入作用域。
            if a.op == crate::syntax::AssignOp::Value {
                let rest = a
                    .value
                    .trim()
                    .strip_prefix(crate::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"));
                if let Some(rest) = rest {
                    let header = crate::syntax::parse_func_box_header(rest);
                    s.declare_param_rule(&header.params);
                }
            }
        }
    });
    s
}

/// 系统注入 / 保留变量：不需要在词库里声明。
fn is_system_var(name: &str) -> bool {
    if name.starts_with('_') || name.ends_with('_') {
        return true;
    }
    if matches!(
        name,
        "自己"
            | "本值"
            | "触发"
            | "触发词"
            | "报错"
            | "工作目录"
            | "程序目录"
            | "库目录"
            | "Class"
            | "事件"
            | "事件名"
            | "事件数据"
            | "来源"
            | "群号"
            | "QQ"
            | "昵称"
            | "主人"
            | "频道"
            | "频道私信"
            | "头像"
            | "消息"
            | "消息类型"
            | "类型"
            | "数据"
            | "内容"
            | "连接"
            | "地址"
            | "状态"
            | "时间"
            | "发送者"
            | "接收者"
            | "账号"
            | "群名"
            | "群主"
            | "权限"
            | "引用"
            | "图片"
            | "语音"
            | "视频"
            | "文件"
            | "卡片"
            | "合并转发"
            | "请求"
            | "响应"
            | "请求数据"
            | "响应数据"
            | "方法"
            | "路径"
            | "查询"
            | "正文"
            | "头部"
            | "Cookie"
            | "会话"
            | "用户"
            | "余额"
            | "结果"
            | "错误"
            | "错误信息"
            | "标题"
            | "描述"
            | "版本"
            | "适配版本"
            | "菜单"
            | "路由"
            | "接口"
            | "网站根目录"
            | "WS连接数据"
    ) {
        return true;
    }
    for prefix in ["参数", "括号", "val", "AT", "AtName", "事件", "类型"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// 从 %...% 段里取出「变量基名」；成员访问取点号前的实例名。
fn var_base_name(seg: &str) -> Option<&str> {
    let mut s = seg.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    while let Some(rest) = s.strip_prefix('*') {
        s = rest;
    }
    if let Some(rest) = s.strip_prefix('&') {
        s = rest.trim();
    }
    if let Some(rest) = s.strip_prefix("TYPE@") {
        s = rest;
    }
    if let Some((base, _)) = s.split_once('.') {
        s = base.trim();
    }
    if s.is_empty() || s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !s.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(s)
}

/// 返回一行里的（字节下标, %...% 段内容）。
fn var_refs(line: &str) -> Vec<(usize, String)> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        let mut bs = 0usize;
        let mut j = i;
        while j > 0 && b[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs % 2 == 1 {
            i += 1;
            continue;
        }
        let Some(rel) = line[i + 1..].find('%') else {
            break;
        };
        let end = i + 1 + rel;
        out.push((i, line[i + 1..end].to_string()));
        i = end + 1;
    }
    out
}

/// 是否为全局库目录（<程序目录>/pkg/<库名>/...）内的词库：库依赖宿主 / 引擎注入的变量较多， 未定义变量检查只在普通词库启用，避免大量误报。
fn is_library_path(path: &str) -> bool {
    // 库根目录名统一由 layout 维护（内置 pkg + 可选库 cloud-pkg），
    // 另外兼容按程序目录解析出的库属主。
    crate::layout::is_library_path(path) || crate::imports::lib_owner_from_path(path).is_some()
}

/// WS 会话词库由引擎注入 `%ws%` / `%访问数据%`（见 `inject_ws_context`），静态检查看不到：
/// 会话词库按约定放在 `websocket/` 目录下，跳过未定义变量检查，避免默认模板误报。
fn is_websocket_session_path(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|seg| seg == "websocket")
}

/// 未写值的 `$引入 目标$` 的自动模块名：取目标末段并去掉 `.n`。
fn auto_import_alias(target: &str) -> Option<String> {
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
fn same_library_root(root: &str, target: &str) -> bool {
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
fn is_code_entry(head: &crate::syntax::EntryHead) -> bool {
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

/// 标记哪些行参与静态检查（未定义变量 / 函数）：头部脚本 + 代码词条正文。
fn static_check_lines(lines: &[String]) -> Vec<bool> {
    let head_end = crate::syntax::first_blank_outside_block(lines).unwrap_or(lines.len());
    let mut out = vec![true; lines.len()];
    let mut tracker = crate::syntax::BlockTracker::new();
    let mut at_entry_start = head_end < lines.len();
    let mut in_code = false;
    for (i, raw) in lines.iter().enumerate() {
        if i < head_end {
            tracker.feed_with_next(raw, crate::syntax::next_nonblank_line(lines, i + 1));
            continue;
        }
        let t = raw.trim();
        if t.is_empty() {
            let next = crate::syntax::next_code_line(lines, i + 1);
            if next.is_some() && !tracker.is_open_at_blank(next) {
                at_entry_start = true;
                in_code = false;
            }
            out[i] = in_code;
            continue;
        }
        if at_entry_start {
            at_entry_start = false;
            in_code = crate::syntax::parse_entry_head(t).is_some_and(|h| is_code_entry(&h));
        }
        out[i] = in_code;
        tracker.feed_with_next(raw, crate::syntax::next_nonblank_line(lines, i + 1));
    }
    out
}

fn check_undefined_vars(
    lines: &[String],
    scope: &VarScope,
    modules: &HashSet<String>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if scope.allow_unknown {
        return;
    }
    let checked = static_check_lines(lines);
    let mut reported: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |idx, raw| {
        if !checked.get(idx).copied().unwrap_or(true) {
            return;
        }
        let t = raw.trim();
        for (pos, seg) in var_refs(t) {
            let Some(name) = var_base_name(&seg) else {
                continue;
            };
            // `%库名.变量%`：库名限定读取不按本地变量检查。
            if seg.contains('.') && modules.contains(name) {
                continue;
            }
            if is_system_var(name) || scope.has(name) || !reported.insert(name.to_string()) {
                continue;
            }
            let mut msg = format!(
                "`%{}%` 在本词库内没有声明或赋值：运行期会原样输出 `%{}%`；若来自其他执行链路，请先显式赋值（引入库模块变量请写 `%库名.变量%`）",
                name, name
            );
            if let Some(near) =
                crate::diagnostic::nearest_name(name, scope.names.iter().map(|s| s.as_str()))
            {
                msg.push_str(&format!("；是否想写 `%{}%`？", near));
            }
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::UNDEFINED_VAR,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + pos),
                msg,
            ));
        }
    });
}

/// 死代码检查：赋值后从未被引用的变量报一次 warning。
fn check_unused_vars(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    if lines.iter().any(|l| {
        let t = l.trim();
        t.contains("$执行词库") || t.contains("$执行词库文件")
    }) {
        return;
    }
    let mut excluded: HashSet<usize> = HashSet::new();
    if is_library_path(dic_path) {
        let head_end = match crate::syntax::first_blank_outside_block(lines) {
            Some(i) => i,
            None if crate::syntax::first_head_like_line(lines) => lines.len(),
            None => 0,
        };
        excluded.extend(0..head_end);
        let mut in_excluded_entry = false;
        for_each_code_line(lines, |idx, raw| {
            let t = raw.trim();
            if t.starts_with('[') {
                let (category, class, _, name) = parse_trigger_prefix(t);
                let name = name.trim();
                in_excluded_entry = category == "内部"
                    || (matches!(category.as_str(), "函数" | "公开函数")
                        && class.is_empty()
                        && (name == "初始化" || name.starts_with("库初始化::")));
            }
            if in_excluded_entry {
                excluded.insert(idx);
            }
        });
    }
    let mut skip: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        if !t.starts_with('[') {
            return;
        }
        let (_, _, param, _) = parse_trigger_prefix(t);
        if !param.is_empty() {
            let spec = crate::inputs::parse_param_spec(&param);
            for (i, p) in spec.names.iter().enumerate() {
                skip.insert(p.name.clone());
                skip.insert(format!("参数{}", i + 1));
            }
            if let Some(max) = spec.max {
                for i in 1..=max {
                    skip.insert(format!("参数{}", i));
                }
            }
        }
    });

    let mut first: HashMap<String, usize> = HashMap::new();
    let mut assigned: HashMap<String, usize> = HashMap::new();
    for_each_code_line(lines, |idx, raw| {
        if excluded.contains(&idx) {
            return;
        }
        let Some(a) = crate::syntax::lex_assign(raw.trim()) else {
            return;
        };
        // 库内（含 [JSON] 模板字段）的隐式赋值写库模块，可能被库内其它文件读取：
        // 文件级看不到跨文件引用，不做只赋不读判断；显式 let / var 的本地变量仍照常检查。
        if is_library_path(dic_path) && a.decl == crate::syntax::Decl::None {
            return;
        }
        for key in a.key.split(',') {
            let key = key.trim();
            if key.is_empty()
                || key.starts_with('.')
                || key.starts_with('*')
                || key.contains('%')
                || key.contains('.')
                || is_block_key(key)
                || key.chars().all(|c| c.is_ascii_digit())
            {
                continue;
            }
            first.entry(key.to_string()).or_insert(idx);
            *assigned.entry(key.to_string()).or_default() += 1;
        }
    });

    let mut mentions: HashMap<String, usize> = first.keys().map(|k| (k.clone(), 0)).collect();
    for_each_code_line(lines, |_, raw| {
        for tok in raw.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if let Some(n) = mentions.get_mut(tok) {
                *n += 1;
            }
        }
    });

    let mut items: Vec<(&String, &usize)> = first.iter().collect();
    items.sort_by_key(|(_, idx)| **idx);
    for (name, idx) in items {
        if name == "_" || name == "忽" || skip.contains(name) || is_system_var(name) {
            continue;
        }
        let used = mentions.get(name).copied().unwrap_or(0);
        let declared = assigned.get(name).copied().unwrap_or(0);
        if used > declared {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::UNUSED_VAR,
            "warning",
            dic_path,
            (*idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[*idx]),
            format!(
                "`{}` 只有赋值、从未被引用：可能是死代码；若通过动态名字或其他词库读取，可忽略本提示",
                name
            ),
        ));
    }
}

/// 空变量：`x:` 只声明为空、之后再也没有赋值，后面又整行 / 整段输出 `%x%`（NEB0105）。
///
/// 这种变量不承载任何值，输出只会得到空：失败 / 无内容的分支直接写 `返回`，
/// 函数末尾直接结束即可。与 NEB0019 互补：那边管「赋了值没人读」，这里管「没人赋值却有人输出」。
/// 只看同一个词条、只看 `%x%` 独占一行（或 `返回 %x%`）的写法：`x:` 会把变量重置成空文本，
/// 同词条里没再赋非空值时，这些输出一定是空。`%x%` 当空实参（`$临时读 键 %x%$`）是另一回事，不报。
fn check_empty_var_reads(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut decls: Vec<(String, usize)> = Vec::new();
    for_each_code_line(lines, |idx, raw| {
        let Some(a) = crate::syntax::lex_assign(raw.trim()) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value || !a.value.trim().is_empty() {
            return;
        }
        // 块头 / 动态键 / 解构写法不是普通空变量。
        for key in a.key.split(',') {
            let key = key.trim();
            if plain_read_target(key) && !is_block_key(key) {
                decls.push((key.to_string(), idx));
            }
        }
    });
    for (name, idx) in decls {
        if name == "_" || name == "忽" || is_system_var(&name) {
            continue;
        }
        let (start, end) = entry_bounds(lines, idx);
        // 同名参数本来就能直接读取，这行空赋值只是影子变量：交给未使用检查，不在这里报。
        if entry_params(&lines.get(start).map(String::as_str).unwrap_or_default())
            .iter()
            .any(|p| p == &name)
        {
            continue;
        }
        // 同一词条里重新赋过非空值（普通赋值 / 复合赋值 / 原样文本）：不是空占位。
        if (start..end).any(|k| k != idx && assigns_value(lines[k].trim(), &name)) {
            continue;
        }
        // 只认「整行就是 %x%」或「返回 %x%」：这才是把空值当输出用、可以直接删掉的写法。
        if !(idx + 1..end).any(|k| is_empty_output_line(lines[k].trim(), &name)) {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::EMPTY_VAR,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{name}` 在本词条里只声明为空（`{name}:`）、之后没再赋值，却被整行输出：看到的永远只是空；删掉这个变量，失败 / 无内容的分支直接写 `返回`，函数末尾直接结束，需要空实参时再单独处理"
            ),
        ));
    }
}

/// 空声明紧跟同变量非空赋值（NEB0107）：
///
/// ```text
/// 文:
/// 文:$!事.发送 %类型% %请求数据%$
/// ```
///
/// 空声明只把变量重置为空、下一行立刻覆盖成非空值，中间没有任何读取，第一行是多余的预赋值。
/// 只认相邻两行（中间不隔空行 / 注释）、同缩进、两行都没有显式 `let` / `var` 声明；
/// 下一行是复合赋值（会读旧值）、或右值引用了同名变量时不报。
fn check_redundant_empty_decl(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let Some(a) = crate::syntax::lex_assign(raw.trim()) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value || !a.value.trim().is_empty() {
            return;
        }
        // 显式声明可能影响作用域（`let` / `var`），删掉这行会改语义。
        if a.decl != crate::syntax::Decl::None {
            return;
        }
        let key = a.key.trim();
        if !plain_read_target(key) || is_block_key(key) || is_system_var(key) {
            return;
        }
        let Some(next) = lines.get(idx + 1) else {
            return;
        };
        let Some(b) = crate::syntax::lex_assign(next.trim()) else {
            return;
        };
        if b.decl != crate::syntax::Decl::None || b.key.trim() != key || b.value.trim().is_empty() {
            return;
        }
        // 复合赋值会读旧值；普通赋值 / 原样文本 / 实例化都会直接覆盖。
        if !matches!(
            b.op,
            crate::syntax::AssignOp::Value
                | crate::syntax::AssignOp::RawText
                | crate::syntax::AssignOp::New
        ) {
            return;
        }
        // 右值引用同名变量（`%key%` / `%key.字段%`）：空重置会改变取值。
        if b.value.contains(&format!("%{key}")) {
            return;
        }
        // 缩进不同：下一行可能在块里（不一定执行），空重置可能是有意为之。
        if crate::diagnostic::indent_column(next) != crate::diagnostic::indent_column(raw) {
            return;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::REDUNDANT_EMPTY_DECL,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(raw),
            format!(
                "`{key}:` 是多余的预赋值：下一行 `{}` 立刻覆盖成非空值，期间没有任何读取，删掉本行输出与作用域都不变",
                next.trim()
            ),
        ));
    });
}

/// 同值连续赋值的一行：变量名、右值原文、声明关键字、缩进列。
struct SameValueAssign {
    key: String,
    value: String,
    decl: crate::syntax::Decl,
    indent: i64,
}

/// 正文不是赋值的数据块（结构块 / 原样 JSON 块 / 值链）。
enum DataBlock {
    /// 结构块：闭合行是单独的 `}` / `]`。
    Brace(char),
    /// 原样 JSON 文本块：按行尾 `{` / `[` 与单独 `}` / `]` 计算嵌套。
    Json(i32),
    /// 值链：固定闭合行 `<<<`。
    Line(&'static str),
}

impl DataBlock {
    /// 吃进一行，返回是否已闭合。
    fn feed(&mut self, t: &str) -> bool {
        match self {
            DataBlock::Brace(c) => t.len() == 1 && t.starts_with(*c),
            DataBlock::Json(depth) => {
                if t.ends_with('{') || t.ends_with('[') {
                    *depth += 1;
                }
                if matches!(t, "}" | "]" | "}," | "],") {
                    *depth -= 1;
                }
                *depth <= 0 && (t == "}" || t == "]")
            }
            DataBlock::Line(close) => t == *close,
        }
    }
}

/// 识别数据块开启行。
fn data_block_open(t: &str) -> Option<DataBlock> {
    if t == "#:>>>" {
        return Some(DataBlock::Line("<<<"));
    }
    if let Some(a) = crate::syntax::lex_assign(t) {
        if a.op == crate::syntax::AssignOp::Value {
            match a.value.trim() {
                ">>>" => return Some(DataBlock::Line("<<<")),
                "{" | "[" => return Some(DataBlock::Json(1)),
                _ => {}
            }
        }
    }
    if let Some(kind) = crate::syntax::struct_block_open(t) {
        return Some(match kind {
            crate::syntax::StructBlockKind::InlineJson => DataBlock::Json(1),
            other => DataBlock::Brace(other.closer()),
        });
    }
    None
}

/// 同值赋值的候选行：普通赋值、单变量名、右值是纯值（不含调用 / 值链 / 结构复制）。
fn same_value_assign_part(t: &str, indent: i64) -> Option<SameValueAssign> {
    // 块开启行（如果 / 循环 / 匹配 / 事务 / 函数框 / 值链 / 文本框…）不是赋值。
    if crate::syntax::block_open(t).is_some()
        || crate::syntax::python_if_header(t).is_some()
        || crate::syntax::is_bare_if(t)
    {
        return None;
    }
    let a = crate::syntax::lex_assign(t)?;
    if a.op != crate::syntax::AssignOp::Value {
        return None;
    }
    let key = a.key.trim();
    if !plain_read_target(key) {
        return None;
    }
    // 含调用的右值合并后只求值一次，结果可能不同；值链 / 结构复制 / 文本框合并后会变语义。
    // 空声明（`甲:` / `乙:`）常用于预留变量，保持原样，不提示。
    if a.value.is_empty()
        || a.value.contains('$')
        || a.value.contains(">>>")
        || a.value.starts_with('@')
        || a.value.starts_with("#:")
        || a.value.starts_with("\"\"\"")
        || a.value.starts_with("'''")
    {
        return None;
    }
    Some(SameValueAssign {
        key: key.to_string(),
        value: a.value,
        decl: a.decl,
        indent,
    })
}

/// 连续多行给不同变量赋同一个值（NEB0108）：
///
/// ```text
/// 横:0
/// 纵:0
/// 宽:0
/// 高:0
/// ```
///
/// 等价于多值赋值 `横,纵,宽,高:0`（右值只求值一次）。只认相邻代码行、同缩进、
/// 同声明关键字、右值原文相同；右值含 `$` / `>>>`、以 `@` / `#:` / 文本框开头、
/// 或本身是块开启行时不提示：合并后会改求值次数或语义。
/// `[JSON]` 结构体正文、结构块 / 原样 JSON 块 / 值链正文里的 `键:值` 不是赋值，整段跳过。
fn check_same_value_assigns(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let code = code_lines(lines);
    let mut in_json = false;
    let mut data_blocks: Vec<DataBlock> = Vec::new();
    let mut candidates: Vec<(usize, SameValueAssign)> = Vec::new();
    for (idx, t) in &code {
        if let Some(block) = data_blocks.last_mut() {
            if block.feed(t) {
                data_blocks.pop();
                continue;
            }
        }
        if !data_blocks.is_empty() {
            // 结构块里的嵌套数据块（`键:@名{` / `键:{` 等）也要入栈，闭合后再回到外层正文。
            if matches!(data_blocks.last(), Some(DataBlock::Brace(_))) {
                if let Some(nested) = data_block_open(t) {
                    data_blocks.push(nested);
                }
            }
            continue;
        }
        if t.starts_with('[') {
            let (category, _, _, _) = crate::syntax::parse_trigger_prefix(t);
            in_json = matches!(category.as_str(), "JSON" | "公开JSON");
            continue;
        }
        if let Some(block) = data_block_open(t) {
            data_blocks.push(block);
            continue;
        }
        if in_json {
            continue;
        }
        let indent = crate::diagnostic::indent_column(&lines[*idx]);
        if let Some(a) = same_value_assign_part(t, indent) {
            candidates.push((*idx, a));
        }
    }
    let mut pos = 0usize;
    while pos < candidates.len() {
        let (start, first) = &candidates[pos];
        // 相邻（中间不隔空行 / 注释）、同缩进、同声明、右值原文相同、键不重复。
        let mut end = pos + 1;
        let mut keys: Vec<&str> = vec![first.key.as_str()];
        while end < candidates.len() {
            let (idx, cur) = &candidates[end];
            if *idx != candidates[end - 1].0 + 1
                || cur.value != first.value
                || cur.decl != first.decl
                || cur.indent != first.indent
                || keys.contains(&cur.key.as_str())
            {
                break;
            }
            keys.push(cur.key.as_str());
            end += 1;
        }
        let merged_key = keys.join(",");
        // 合并后的键名同样受 `变量名 ≤ 32 字节` 限制。
        if keys.len() >= 2 && merged_key.len() <= 32 {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::SAME_VALUE_ASSIGN,
                "warning",
                dic_path,
                (*start + 1) as i64,
                first.indent,
                format!(
                    "连续 {} 行给不同变量赋同一个值：可合并成一行 `{}:{}`",
                    keys.len(),
                    merged_key,
                    first.value
                ),
            ));
            pos = end;
            continue;
        }
        pos += 1;
    }
}

/// 一行是否只是把 `name` 当空输出用：整行 `%name%`，或 `返回 %name%` / `return %name%`。
fn is_empty_output_line(t: &str, name: &str) -> bool {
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
fn check_default_if_ternary(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let Some(a) = crate::syntax::lex_assign(raw.trim()) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value {
            return;
        }
        let name = a.key.trim();
        let default = a.value.trim();
        if !plain_read_target(name) || !is_zero_literal(default) {
            return;
        }
        // 四行必须紧挨着，且默认值与 `如果:` 同缩进、块体更深、`如果尾` 回到同缩进。
        let (Some(if_line), Some(body_line), Some(close_line)) = (
            lines.get(idx + 1),
            lines.get(idx + 2),
            lines.get(idx + 3),
        ) else {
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
        let Some(body) = crate::syntax::lex_assign(body_line.trim()) else {
            return;
        };
        if body.op != crate::syntax::AssignOp::Value
            || body.key.trim() != name
            || body.value.trim() != format!("%{src}%")
        {
            return;
        }
        let if_indent = crate::diagnostic::indent_column(if_line);
        if crate::diagnostic::indent_column(raw) != if_indent
            || crate::diagnostic::indent_column(body_line) <= if_indent
            || crate::diagnostic::indent_column(close_line) != if_indent
        {
            return;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::DEFAULT_IF_TERNARY,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(raw),
            format!(
                "`{name}:{default}` 后紧跟 `如果:%{src}%!=` / `{name}:%{src}%` / `如果尾`：源为空时取默认值、非空时取源值，\
                 用 `[...]` 里的 elvis 可合并成 `{name}:[%{src}%?:{default}]`，四行变一行，源值按文本处理时两条路径结果一致"
            ),
        ));
    });
}

/// `%名%` 形式且不含嵌套百分号时返回变量名。
fn lone_percent_name(s: &str) -> Option<&str> {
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
fn is_zero_literal(raw: &str) -> bool {
    raw.trim() == "0"
}

/// 一行是否给 `name` 赋了非空值：普通赋值有非空右值，或复合赋值 / 原样文本等改写形态。
fn assigns_value(t: &str, name: &str) -> bool {
    let Some(a) = crate::syntax::lex_assign(t) else {
        return false;
    };
    if !a.key.split(',').any(|k| k.trim() == name) {
        return false;
    }
    a.op != crate::syntax::AssignOp::Value || !a.value.trim().is_empty()
}

/// 收集本词库可静态确认的可调用名：词条函数、函数框变量、函数指针变量。
fn collect_known_funcs(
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
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.key.is_empty() {
                return;
            }
            let v = a.value.trim();
            if v.starts_with(crate::syntax::FUNC_OPEN) || v.starts_with("[函数") {
                names.insert(a.key.clone());
            }
        }
    });
    names
}

/// 内置 / 语法层特判的调用名（不经 funcs 注册表也要放行）。
fn is_system_call(name: &str) -> bool {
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
            | "系统变量"
            | "临时写"
            | "临时读"
            | "重定向触发词"
            | "继续执行"
            | "跳行"
            | "回调"
            | "STOP"
    )
}

/// 返回一行里所有 $...$ 段的内层文本与起始字节下标（不处理嵌套）。
fn dollar_spans(line: &str) -> Vec<(usize, String)> {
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

fn check_undefined_funcs(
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
        let ctor = crate::syntax::new_ctor_open(t);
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
                            crate::diagnostic::code::TYPE_METHOD_MISSING,
                            "error",
                            dic_path,
                            (idx + 1) as i64,
                            crate::diagnostic::column_at(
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
                || crate::funcs::has_func_owned(first, owner)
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
                crate::funcs::list_funcs_owned(owner)
                    .into_iter()
                    .map(|(n, _)| n),
            );
            if let Some(near) =
                crate::diagnostic::nearest_name(target, cands.iter().map(|s| s.as_str()))
            {
                msg.push_str(&format!("；是否想写 `${}$`？", near));
            }
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::UNDEFINED_FUNC,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + pos),
                msg,
            ));
        }
    });
}

/// 收集本词库函数声明的参数上限：名字 → 每个声明的（最多参数个数、是否无上限）。
fn collect_local_arity(lines: &[String]) -> HashMap<String, Vec<(usize, bool)>> {
    let mut out: HashMap<String, Vec<(usize, bool)>> = HashMap::new();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        // 函数框头也声明参数上限：`变量:[函数]甲 乙` 与 `[函数]名 甲 乙` 同样检查。
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op == crate::syntax::AssignOp::Value && !a.key.is_empty() {
                let rest = a
                    .value
                    .trim()
                    .strip_prefix(crate::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"));
                if let Some(rest) = rest {
                    let header = crate::syntax::parse_func_box_header(rest);
                    let spec = crate::inputs::parse_param_spec(&header.params);
                    if !header.params.trim().is_empty()
                        && (spec.names.is_empty() && header.params.trim() != "..")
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
        let sig = match crate::inputs::parse_param_spec(&param).max {
            None => (0, true),
            Some(max) => (max, false),
        };
        out.entry(name.to_string()).or_default().push(sig);
    });
    out
}

/// 实参个数检查：$函数 参数...$ 超过声明上限时运行期会报「参数数量错误」。
fn check_too_many_args(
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
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op == crate::syntax::AssignOp::RawText {
                return;
            }
        }
        // `变量:new $类名 参数...$` 的 `$...$` 是构造段，不按普通函数检查参数上限。
        let ctor = crate::syntax::new_ctor_open(t);
        for (start, end) in crate::interp::func_spans(t) {
            if ctor == start.checked_sub(1) {
                continue;
            }
            let inner = &t[start..end];
            let args = crate::interp::split_with_escape(inner);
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
                crate::diagnostic::code::TOO_MANY_ARGS,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + start),
                format!(
                    "`${}$` 传了 {} 个参数，但声明最多 {} 个：运行期会报「参数数量错误」（声明处写 `[函数]名 参数1 参数2`）",
                    name, argc, max
                ),
            ));
        }
    });
}

/// [...] 里的内容是否形如正则字符类（0-9 / 1-9 / ^0-9 等）。
fn looks_like_char_class(inner: &str) -> bool {
    let s = inner.strip_prefix('^').unwrap_or(inner).trim();
    if s.len() < 3 || !s.contains('-') {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && s.chars().any(|c| c.is_ascii_digit())
}

/// 正则字符类陷阱检查：[0-9] 这类内容会被 [...] 算术求值成 -9。
fn check_regex_char_class(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains('[') {
            return;
        }
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op == crate::syntax::AssignOp::RawText {
                return;
            }
        }
        let mut from = 0usize;
        while let Some(rel) = t[from..].find('[') {
            let open = from + rel;
            let Some(close_rel) = t[open + 1..].find(']') else {
                break;
            };
            let close = open + 1 + close_rel;
            let inner = &t[open + 1..close];
            if looks_like_char_class(inner) && crate::count::is_string_or_arith_expr(inner) {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::REGEX_CHAR_CLASS,
                    "warning",
                    dic_path,
                    (idx + 1) as i64,
                    crate::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + open),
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
fn check_bracket_spaces(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains('[') {
            return;
        }
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op == crate::syntax::AssignOp::RawText {
                return;
            }
        }
        let base = raw.len() - raw.trim_start().len();
        let mut i = 0usize;
        while i < t.len() {
            match t.as_bytes()[i] {
                b'"' => i = skip_quoted_literal(t, i),
                b'r' => match crate::syntax::parse_raw_literal_at(t, i) {
                    Some((_, end)) => i = end,
                    None => i += 1,
                },
                b'\\' => i += 2,
                b'[' => {
                    let Some(close) = bracket_close(t, i) else {
                        break;
                    };
                    let inner = &t[i + 1..close];
                    if !looks_like_char_class(inner)
                        && crate::count::is_string_or_arith_expr(inner)
                    {
                        if let Some(space) = first_space_outside_literals(inner) {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::BRACKET_SPACE,
                                "warning",
                                dic_path,
                                (idx + 1) as i64,
                                crate::diagnostic::column_at(raw, base + i + 1 + space),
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

/// 从 `open`（指向 `[`）起找配对的 `]`，跳过字符串与原始字面量；返回 `]` 的字节下标。
fn bracket_close(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => i = skip_quoted_literal(s, i),
            b'r' => match crate::syntax::parse_raw_literal_at(s, i) {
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
fn skip_quoted_literal(s: &str, start: usize) -> usize {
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
fn first_space_outside_literals(text: &str) -> Option<usize> {
    let mut i = 0usize;
    while i < text.len() {
        let c = text[i..].chars().next()?;
        match c {
            '"' => i = skip_quoted_literal(text, i),
            'r' => match crate::syntax::parse_raw_literal_at(text, i) {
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
fn check_compound_shortcut(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some(a) = crate::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value {
            return;
        }
        let key = a.key.trim();
        if key.is_empty() || key.contains('%') || key.contains(',') {
            return;
        }
        let Some((name, op, operand)) = parse_shortcut_value(a.value.trim()) else {
            return;
        };
        if name != key {
            return;
        }
        let msg = if is_json_object_literal(&operand) {
            format!(
                "`{}` 是固定结构，可写成 `{}+:@{{ … }}` 块：字段一行一个，比单行 JSON 好读，也不受 `$...$` 实参切分影响",
                t, key
            )
        } else {
            format!("`{}` 可直接写 `{}{}{}`", t, key, op, operand)
        };
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::CALC_SHORTCUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            msg,
        ));
    });
}

/// NEB0093：`变量:$JSON设置 %变量% 键 值$` 的键是固定名时，可直接写 `变量.键:值`。
///
/// 键来自 `%变量%` 的动态写法不提示（改写后键名会被当成字面量）。
fn check_json_member_shortcut(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some(a) = crate::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::syntax::AssignOp::Value {
            return;
        }
        let base = a.key.trim();
        if base.is_empty() || !plain_json_key(base) {
            return;
        }
        let v = a.value.trim();
        let Some(call) = v.strip_prefix('$').and_then(|r| r.strip_suffix('$')) else {
            return;
        };
        let (fname, rest) = match call.split_once(char::is_whitespace) {
            Some((n, r)) => (n.trim(), r.trim()),
            None => return,
        };
        let str_ = match fname {
            "JSON设置" => false,
            "JSON设置文本" => true,
            _ => return,
        };
        let args: Vec<&str> = rest.split_whitespace().collect();
        // 两参（键 值）与四参（数组 下标 键 值）：第一个实参必须是 `%同名变量%`。
        let (path_prefix, key, value) = match args.len() {
            3 => ("", args[1], args[2]),
            4 => (args[1], args[2], args[3]),
            _ => return,
        };
        if var_ref(args[0]) != Some(base) || !plain_json_key(key) {
            return;
        }
        let colon = if str_ { "::" } else { ":" };
        // 参数带双引号时去掉引号：`::` 是原样文本，留着引号会把引号一起写进值里。
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        let target = if path_prefix.is_empty() {
            format!("{base}.{key}{colon}{value}")
        } else {
            format!("{base}.{path_prefix}.{key}{colon}{value}")
        };
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::JSON_MEMBER_SHORTCUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            format!("`{t}` 的键是固定名，可直接写 `{target}`"),
        ));
    });
}

/// JSON 键 / 变量名：字母、数字、下划线组成。
fn plain_json_key(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// NEB0103：`变量:$JSON解析 %源% 键…$`（每层一个参数）的结果只读取一次时，读取处可直接写 `%源.键%`。
///
/// 结果被读取多次、结果变量还有复合赋值 / 字段写入、源变量之后被重新赋值时都不提示：
/// 这几种写法下内联会改变取值时机或次数。相邻多行解析同一个源变量时视为一组解构，
/// 整组都不提示（这种写法是成批取字段，逐行内联反而难读）。
fn check_json_read_shortcut(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.is_empty() {
        return;
    }
    let code_set: HashSet<usize> = code.iter().copied().collect();
    let grouped = json_parse_groups(&code, lines);
    let mut entry_start = 0usize;
    for &idx in &code {
        if grouped.contains(&idx) {
            continue;
        }
        if !lines[idx].starts_with([' ', '\t'])
            && crate::syntax::parse_entry_head(lines[idx].trim()).is_some()
        {
            entry_start = idx;
        }
        let t = lines[idx].trim();
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::syntax::AssignOp::Value {
            continue;
        }
        let key = a.key.trim();
        if !plain_read_target(key) {
            continue;
        }
        let Some((base, path)) = json_parse_fixed_key(a.value.trim()) else {
            continue;
        };
        if key_used_before(lines, entry_start, idx, key) {
            continue;
        }
        // 下一行就是 `%key%` 输出时交给 NEB0092：那种改法不用内联点路径。
        let output_like = format!("%{key}%");
        if crate::syntax::next_code_line(lines, idx + 1).is_some_and(|l| l.trim() == output_like) {
            continue;
        }
        let Some(read_idx) = json_read_once_line(lines, &code_set, idx + 1, key, &base) else {
            continue;
        };
        // 只认「同一次运行」：赋值与唯一读取缩进相同，才不会被循环 / 分支带成多次执行。
        if leading_width(&lines[read_idx]) != leading_width(&lines[idx]) {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::JSON_READ_SHORTCUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{key}` 只读取一次，可删掉这行赋值，把读取处的 `%{key}%` 改成 `%{base}.{path}%`"
            ),
        ));
    }
}

/// 一行是否是 `变量:$JSON解析 %源% 键…$`：返回源变量名。
fn json_parse_line_source(line: &str) -> Option<String> {
    let a = crate::syntax::lex_assign(line.trim())?;
    if a.op != crate::syntax::AssignOp::Value {
        return None;
    }
    json_parse_fixed_key(a.value.trim()).map(|(base, _)| base)
}

/// 相邻多行解析同一个源变量时整组跳过：成批取字段不逐行内联。
fn json_parse_groups(code: &[usize], lines: &[String]) -> HashSet<usize> {
    let mut grouped: HashSet<usize> = HashSet::new();
    let mut i = 0usize;
    while i < code.len() {
        let Some(src) = json_parse_line_source(&lines[code[i]]) else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < code.len()
            && code[j] == code[j - 1] + 1
            && json_parse_line_source(&lines[code[j]]).as_deref() == Some(src.as_str())
        {
            j += 1;
        }
        if j - i >= 2 {
            grouped.extend(code[i..j].iter().copied());
        }
        i = if j > i { j } else { i + 1 };
    }
    grouped
}

/// 右值是单个 `$JSON解析 %源% 键…$`：返回（源变量名, 键路径）。
fn json_parse_fixed_key(v: &str) -> Option<(String, String)> {
    let call = v.strip_prefix('$')?.strip_suffix('$')?;
    let (fname, rest) = call.split_once(char::is_whitespace)?;
    if !matches!(fname.trim(), "JSON解析" | "json解析") {
        return None;
    }
    let args: Vec<&str> = rest.split_whitespace().collect();
    if args.len() < 2 {
        return None;
    }
    let base = var_ref(args[0])?;
    if !plain_json_key(base) {
        return None;
    }
    // 固定键：每层都是标识符 / 数字下标；`%变量%` 动态键不提示。
    if !args[1..].iter().all(|k| plain_json_key(k)) {
        return None;
    }
    Some((base.to_string(), args[1..].join(".")))
}

/// 可内联的结果变量名：普通可写变量，排除块头 / 系统变量 / 路径与解构写法。
fn plain_read_target(key: &str) -> bool {
    !key.is_empty()
        && !key.contains('%')
        && !key.contains(',')
        && !key.contains('.')
        && !key.starts_with('*')
        && key != "_"
        && key != "忽"
        && !key.chars().all(|c| c.is_ascii_digit())
        && !(is_system_var(key) && !key.starts_with('_') && !key.ends_with('_'))
        && !is_block_key(key)
}

/// `from` 之后结果变量唯一一次读取所在的行；以下情况返回 None：
/// 读取不止一次、读取前结果变量已被重新赋值、读取前源变量被改写、
/// 出现复合赋值或字段写入（需要结果变量本身继续存在）。
fn json_read_once_line(
    lines: &[String],
    code: &HashSet<usize>,
    from: usize,
    key: &str,
    base: &str,
) -> Option<usize> {
    let mut read_idx: Option<usize> = None;
    for (i, raw) in lines.iter().enumerate().skip(from) {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let reads = var_refs(t)
            .iter()
            .filter(|(_, seg)| var_base_name(seg) == Some(key))
            .count();
        if reads > 0 {
            if read_idx.is_some() || reads > 1 {
                return None;
            }
            read_idx = Some(i);
        }
        if !code.contains(&i) {
            // 文本框内容按原样扫描插值，但里面的 `键:值` 只是文本，不算写入。
            continue;
        }
        if crate::syntax::json_member_write_path(t)
            .is_some_and(|(b, ..)| b == key || b == base)
        {
            // 结果变量的字段写入需要它本身继续存在；源变量的字段写入会改变内联取值。
            return None;
        }
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        let k = a.key.trim();
        if k == key {
            match a.op {
                // 读取前的整体重新赋值：唯一那次读取拿到的已是新值。
                crate::syntax::AssignOp::Value
                | crate::syntax::AssignOp::RawText
                | crate::syntax::AssignOp::New => {
                    if read_idx.is_none() {
                        return None;
                    }
                }
                // 复合赋值先读旧值，无法简单内联。
                _ => return None,
            }
        }
        if k == base && read_idx.is_none() {
            // 源变量在读取前被改写，`%源.键%` 会取到新值。
            return None;
        }
    }
    read_idx
}

/// 行首空白宽度（空格 / TAB 都按字节计），用于判断赋值与读取是否在同一次运行里。
fn leading_width(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// `%名%` → `名`。
fn var_ref(s: &str) -> Option<&str> {
    s.strip_prefix('%')?.strip_suffix('%').filter(|x| !x.is_empty())
}

/// 拆 `$计算 %名% <op> 操作数$`（+ - * /）与 `$JSON追加[字符] %名% 值$`；只认单个变量。
///
/// `$JSON追加文本` 按文本追加，对应 `+::`；`$JSON追加` 会解析右值结构，对应 `+:`。
fn parse_shortcut_value(v: &str) -> Option<(String, &'static str, String)> {
    if let Some(inner) = v.strip_prefix("$计算") {
        let inner = inner.trim_start().strip_suffix('$')?;
        let rest = inner.trim_start().strip_prefix('%')?;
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
        return Some((name.to_string(), op, operand.to_string()));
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

/// 是否是完整的 JSON 对象字面量：以 `{` 开头且能解析成对象。
fn is_json_object_literal(s: &str) -> bool {
    s.starts_with('{')
        && serde_json::from_str::<serde_json::Value>(s)
            .map(|v| v.is_object())
            .unwrap_or(false)
}

/// 右值是否是单个变量引用：`%名%`（中间不再有 `%`，名非空）。
fn is_plain_var_ref(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('%').and_then(|x| x.strip_suffix('%')) else {
        return false;
    };
    !inner.trim().is_empty() && !inner.contains('%')
}

/// 右值是否是单个 `[JSON]` 结构体复制：`@名称`（不带参数、不带块）。
fn is_plain_struct_ref(s: &str) -> bool {
    let Some(name) = s.strip_prefix('@') else {
        return false;
    };
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `@结构体名 参数...`：首段是当前可见的结构体名，且后面还有参数。
fn struct_ref_with_args(
    s: &str,
    structs: &HashMap<String, Vec<(String, crate::types::Type)>>,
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
fn is_terminal_return(line: &str) -> bool {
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
fn check_redundant_assign_output(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::types::Type)>>,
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
            && crate::syntax::parse_entry_head(lines[idx].trim()).is_some()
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
                match crate::syntax::struct_block_header(lines[idx].trim()) {
                    Some(crate::syntax::StructHead::Struct { target, name }) => (
                        target.trim().to_string(),
                        format!("@{name}{{ … }}"),
                        out,
                        true,
                        false,
                        false,
                        false,
                    ),
                    Some(crate::syntax::StructHead::Object { target }) => (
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
                let Some(a) = crate::syntax::lex_assign(lines[idx].trim()) else {
                    continue;
                };
                if a.op != crate::syntax::AssignOp::Value {
                    continue;
                }
                let value = a.value.trim();
                let is_call = crate::syntax::is_call_line(value);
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
            // `_体` 之类下划线变量照常提示（系统变量只按保留名过滤）。
            || (is_system_var(key) && !key.starts_with('_') && !key.ends_with('_'))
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
        let tail_return = crate::syntax::next_code_line(lines, out_idx + 1)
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
            crate::diagnostic::code::REDUNDANT_ASSIGN_OUTPUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            text,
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
fn check_redundant_alias_assign(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.is_empty() {
        return;
    }
    // 模块顶层（第一个词条前）与 `[f]初始化` 里建立的是模块状态。
    let module_keys = module_scope_keys(lines);
    for &idx in &code {
        let t = lines[idx].trim();
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::syntax::AssignOp::Value {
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
            .map(|k| crate::lint::indent_width(&lines[k]))
            .min()
            .unwrap_or(0);
        if crate::lint::indent_width(&lines[idx]) > body_indent {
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
        if crate::syntax::next_code_line(lines, idx + 1)
            .is_some_and(|l| l.trim() == format!("%{key}%"))
        {
            continue;
        }
        // 后面没有任何读取：属于未使用变量（NEB0019）。
        if !(idx + 1..end).any(|k| line_reads_key(lines[k].trim(), key)) {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::REDUNDANT_ALIAS_ASSIGN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{t}` 只是把参数 `{value}` 原样复制成 `{key}`：`{src}` 在本词条里没有再赋值，后面读取 `%{key}%` 的地方直接写 `{value}` 即可，这行可以删掉；若后面还要单独修改 `{key}`，保留不动"
            ),
        ));
    }
}

/// 模块级变量名：第一个词条前的顶层赋值，以及 `[f]初始化` 词条里的赋值。
fn module_scope_keys(lines: &[String]) -> HashSet<String> {
    let is_head = |k: usize| {
        crate::lint::indent_width(&lines[k]) == 0
            && crate::syntax::is_any_entry_head_line(&lines[k])
    };
    let mut keys = HashSet::new();
    let first_head = (0..lines.len())
        .find(|&k| is_head(k))
        .unwrap_or(lines.len());
    for line in &lines[..first_head] {
        if let Some(a) = crate::syntax::lex_assign(line.trim()) {
            keys.insert(a.key.trim().to_string());
        }
    }
    let init_head = (0..lines.len()).find(|&k| {
        is_head(k)
            && crate::syntax::parse_entry_head(lines[k].trim())
                .is_some_and(|h| h.name == "初始化")
    });
    if let Some(head) = init_head {
        let end = (head + 1..lines.len())
            .find(|&k| is_head(k))
            .unwrap_or(lines.len());
        for line in &lines[head + 1..end] {
            if let Some(a) = crate::syntax::lex_assign(line.trim()) {
                keys.insert(a.key.trim().to_string());
            }
        }
    }
    keys
}

/// 词条范围 `[start, end)`：由缩进 0 的 `[类别]名称` 词条头划分，找不到时取整段。
fn entry_bounds(lines: &[String], idx: usize) -> (usize, usize) {
    let is_head = |k: usize| {
        crate::lint::indent_width(&lines[k]) == 0
            && crate::syntax::is_any_entry_head_line(&lines[k])
    };
    let start = (0..idx).rev().find(|&k| is_head(k)).unwrap_or(0);
    let end = (idx + 1..lines.len()).find(|&k| is_head(k)).unwrap_or(lines.len());
    (start, end)
}

/// 词条头声明的参数名（`[函数]名 参数1 参数2=默认`）；非函数类词条返回空。
fn entry_params(head: &str) -> Vec<String> {
    let Some(h) = crate::syntax::parse_entry_head(head.trim()) else {
        return Vec::new();
    };
    crate::inputs::parse_param_spec(&h.param)
        .names
        .into_iter()
        .map(|p| p.name)
        .collect()
}

/// 一行是否给变量写值：赋值 / 复合赋值 / 字段写入 / 循环绑定 / try 捕获 / JSON 函数改写。
fn line_writes_var(t: &str, name: &str) -> bool {
    if t.is_empty() {
        return false;
    }
    if crate::syntax::json_member_write_path(t).is_some_and(|(base, ..)| base == name) {
        return true;
    }
    for call in ["$JSON设置 %", "$JSON设置文本 %", "$JSON追加 %", "$JSON追加文本 %"] {
        if let Some(rest) = t.split_once(call).map(|(_, rest)| rest) {
            // 第一个实参是 `%变量%` / `%变量.字段%`：按变量基名判断有没有被改写。
            if let Some(end) = rest.find('%') {
                let base = rest[..end]
                    .split(['.', '['])
                    .next()
                    .unwrap_or_default()
                    .trim();
                if base == name {
                    return true;
                }
            }
        }
    }
    if let Some(rest) = t.strip_prefix("try=") {
        if rest.trim_end_matches(':').trim() == name {
            return true;
        }
    }
    if let Some((kind, rest)) = loop_head_of(t) {
        match kind {
            "each" => {
                if let Some((names, _)) = rest.split_once('=') {
                    if names.split(',').any(|n| n.trim() == name) {
                        return true;
                    }
                }
            }
            "loop" => {
                if let Some((n, _)) = rest.split_once('=') {
                    if n.trim() == name {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    crate::syntax::lex_assign(t).is_some_and(|a| a.key.trim() == name)
}

/// 结构块闭合后紧跟同一变量的字段写入：`变量:@{ … }` 紧接 `变量.键:值` / `变量.键::值`。
///
/// 块内直接子行在展开期会被改写成 `路径.键:值`（见 syntax.rs 里 `frames.last()` 那条分支），
/// 与块外那行逐字等价，所以两处写法能合并：块内省掉重复的变量名，也少一次 JSON 读写。
/// 只认「块后紧跟」这个顺序——写在块**前**不等价，块的 `变量:{}` 会把之前那份对象整个覆盖。
fn check_member_after_struct_block(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 2 {
        return;
    }
    for &idx in &code {
        // 匿名块、内联 JSON 块、追加块没有可续写的变量名，统一由 close / target 返回 None。
        let Some(close) = struct_block_close(lines, idx) else {
            continue;
        };
        let Some(target) = struct_block_target(lines[idx].trim()) else {
            continue;
        };
        if is_system_var(target) {
            continue;
        }
        let Ok(cpos) = code.binary_search(&close) else {
            continue;
        };
        // 块后可能连着好几行都在写这个变量的字段：合成一条提示，免得刷屏。
        let mut first = None;
        let mut fields: Vec<String> = Vec::new();
        let mut inner: Vec<String> = Vec::new();
        for &next in &code[cpos + 1..] {
            let t = lines[next].trim();
            let Some((base, path, _, _)) = crate::syntax::json_member_write_path(t) else {
                break;
            };
            if base != target {
                break;
            }
            let Some(dot) = t.find('.') else {
                break;
            };
            first.get_or_insert(next);
            fields.push(path.join("."));
            inner.push(t[dot + 1..].trim().to_string());
        }
        let Some(first) = first else {
            continue;
        };
        let head = lines[idx].trim();
        let text = if fields.len() == 1 {
            format!(
                "`{target}` 的字段写入紧跟在第 {} 行的 `{head}` 结构块后：可以直接写进块里 `{}`",
                idx + 1,
                inner[0]
            )
        } else {
            format!(
                "`{target}` 的 {} 处字段写入紧跟在第 {} 行的 `{head}` 结构块后：可以直接并进块里（`{}`），少一次 JSON 读写",
                fields.len(),
                idx + 1,
                fields.join("` / `")
            )
        };
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::MEMBER_AFTER_STRUCT_BLOCK,
            "warning",
            dic_path,
            (first + 1) as i64,
            crate::diagnostic::indent_column(&lines[first]),
            text,
        ));
    }
}

/// 单行结构体复制声明：`let 名:@结构` / `名:@结构`，返回（变量名, 结构体名）。
fn struct_copy_decl(t: &str) -> Option<(String, String)> {
    let a = crate::syntax::lex_assign(t)?;
    if a.op != crate::syntax::AssignOp::Value {
        return None;
    }
    let value = a.value.trim();
    if !is_plain_struct_ref(value) {
        return None;
    }
    let key = a.key.trim();
    if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((key.to_string(), value[1..].trim().to_string()))
}

/// 结构体复制后逐字段赋值、最后整体追加进数组：`let 项:@名` + `项.键:值`… + `列+:%项%`。
///
/// 三段等价于追加对象块 `列+:@名{ … }`：块内直接子行就是 `键:值` / `键::值`，
/// 闭合处把复制好的实例整体追加进数组，省掉中间变量与逐次 JSON 读写。
fn check_struct_copy_append(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::types::Type)>>,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 3 {
        return;
    }
    let code_set: HashSet<usize> = code.iter().copied().collect();
    let mut entry_start = 0usize;
    for (pos, &idx) in code.iter().enumerate() {
        if !lines[idx].starts_with([' ', '\t'])
            && crate::syntax::parse_entry_head(lines[idx].trim()).is_some()
        {
            entry_start = idx;
        }
        let Some((var, name)) = struct_copy_decl(lines[idx].trim()) else {
            continue;
        };
        if is_system_var(&var) || is_block_key(&var) || !structs.contains_key(&name) {
            continue;
        }
        let indent = crate::lint::indent_width(&lines[idx]);
        // 紧随其后的同缩进字段写入：换变量 / 换缩进（可能在分支里）就停。
        let mut fields: Vec<String> = Vec::new();
        let mut next_pos = pos + 1;
        while let Some(&next) = code.get(next_pos) {
            if crate::lint::indent_width(&lines[next]) != indent {
                break;
            }
            let t = lines[next].trim();
            let Some((base, path, value_at, _)) = crate::syntax::json_member_write_path(t) else {
                break;
            };
            if base != var.as_str() {
                break;
            }
            // 字段值里读到这个变量本身：块内没有同名变量，合并会改语义。
            if var_refs(t[value_at..].trim())
                .iter()
                .any(|(_, seg)| var_base_name(seg) == Some(var.as_str()))
            {
                fields.clear();
                break;
            }
            fields.push(path.join("."));
            next_pos += 1;
        }
        if fields.is_empty() {
            continue;
        }
        // 字段写完后必须紧接着把这个实例整体追加进数组。
        let Some(&append_idx) = code.get(next_pos) else {
            continue;
        };
        let Some(a) = crate::syntax::lex_assign(lines[append_idx].trim()) else {
            continue;
        };
        if a.op != crate::syntax::AssignOp::Inc
            || a.key.trim().is_empty()
            || a.key.trim() == var.as_str()
            || a.value.trim() != format!("%{var}%")
            || crate::lint::indent_width(&lines[append_idx]) != indent
        {
            continue;
        }
        if key_used_before(lines, entry_start, idx, &var)
            || key_used_after(lines, &code_set, append_idx + 1, &var)
        {
            continue;
        }
        let target = a.key.trim();
        let head = lines[idx].trim();
        let text = if fields.len() == 1 {
            format!(
                "`{head}` 复制后只写 `{}`，再 `{target}+:%{var}%` 追加：可直接写追加对象块 `{target}+:@{name}{{ … }}`（块内省略变量名，少一次 JSON 读写）",
                fields[0]
            )
        } else {
            format!(
                "`{head}` 复制后写 {} 个字段（`{}`），再 `{target}+:%{var}%` 追加：可直接写追加对象块 `{target}+:@{name}{{ … }}`（块内直接写 `键:值` / `键::值`，省略变量名，少一次 JSON 读写）",
                fields.len(),
                fields.join("` / `")
            )
        };
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::STRUCT_COPY_APPEND_BLOCK,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            text,
        ));
    }
}

/// 结构块头里的变量名（`变量:@名{` / `变量:@{`）；匿名块与内联 JSON 块返回 None。
fn struct_block_target(t: &str) -> Option<&str> {
    match crate::syntax::struct_block_header(t)? {
        crate::syntax::StructHead::Struct { target, .. }
        | crate::syntax::StructHead::Object { target } => (!target.is_empty()).then_some(target),
        crate::syntax::StructHead::Json { .. } => None,
    }
}

/// 赋值右侧只有一个变量引用的方括号：`变量:[%原变量%]`。
///
/// `[...]` 只有在内容构成算术 / 字符串表达式时才在文本行里求值（`interp::should_eval_bracket`
/// 走 `count::is_string_or_arith_expr`），但赋值路径会把值整体交给 `count_text` 算一遍：
/// 同一个 `[%数%]` 在赋值里得到 `3`、在文本行里又原样印出 `[3]` —— 同一写法两种结果。
/// 这种「一半功能」的包装没有意义；如果这个中间变量只在本词条的循环上界读过一次
/// （`循环:i=0~%上%`），整行都能删掉，直接把原变量写进上界。
fn check_bare_bracket_assign(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.is_empty() {
        return;
    }
    for (pos, &idx) in code.iter().enumerate() {
        let t = lines[idx].trim();
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::syntax::AssignOp::Value {
            continue;
        }
        let key = a.key.trim();
        if key.is_empty()
            || key.contains('.')
            || key.contains(',')
            || key.contains('%')
            || is_system_var(key)
        {
            continue;
        }
        let Some(inner) = bare_bracket_var(&a.value) else {
            continue;
        };
        // 本词条内、赋值之后读过 `%变量%` 的行（跨词条就换了作用域，不算）。
        let var_text = format!("%{key}%");
        let mut reads: Vec<usize> = Vec::new();
        for &later in &code[pos + 1..] {
            let raw = &lines[later];
            if !raw.starts_with([' ', '\t'])
                && crate::syntax::parse_entry_head(raw.trim()).is_some()
            {
                break;
            }
            if raw.contains(&var_text) {
                reads.push(later);
            }
        }
        let only_bound = reads
            .len()
            .eq(&1)
            .then(|| loop_bound_with(lines[reads[0]].trim(), &var_text, inner))
            .flatten();
        let text = match only_bound {
            Some(head) => format!(
                "`{t}` 的方括号里只有一个变量引用，不是算术表达式：赋值里会被算一次、文本行里又会原样留下 `[...]`；\
                 `{var_text}` 在本词条里只当循环上界用：直接写 `{head}`，这两行都能删"
            ),
            None => format!(
                "`{t}` 的方括号里只有一个变量引用，不是算术表达式：赋值里会被算一次、文本行里又会原样留下 `[...]`；\
                 去掉方括号写 `{key}:{inner}` 即可，确实要算就补上运算（如 `[{inner}+0]`）"
            ),
        };
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::BARE_BRACKET_ASSIGN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[idx]),
            text,
        ));
    }
}

/// `变量:[%原变量%]` 右侧方括号里的内容；带运算符、不是整段方括号、或没有变量引用时返回 None。
///
/// 带运算符（`[%数%+0]`）是真的算术，两条路径都会求值，不存在两套行为，不提示。
/// 方括号只是值的一部分（`[img=%键%]` 这类模板前缀 / 多段拼接）也不算「多余包装」，同样不提示。
fn bare_bracket_var(value: &str) -> Option<&str> {
    let v = value.trim();
    if !v.starts_with('[') {
        return None;
    }
    let close = bracket_close(v, 0)?;
    if close + 1 != v.len() {
        return None;
    }
    let inner = v[1..close].trim();
    if !is_bare_var_ref(inner) || crate::count::is_string_or_arith_expr(inner) {
        return None;
    }
    Some(inner)
}

/// 整段只有一个 `%变量%` 引用：`%数%` 是，`img=%键%` / `%a%%b%` / `[%a%]` 都不是。
fn is_bare_var_ref(inner: &str) -> bool {
    const OPS: &str = "+-*/=<>!&|,;:()[]{}@$#'\"";
    let Some(rest) = inner.strip_prefix('%') else {
        return false;
    };
    let Some(name) = rest.strip_suffix('%') else {
        return false;
    };
    if name.is_empty() || name.contains('%') {
        return false;
    }
    !name.chars().any(|c| c.is_whitespace() || OPS.contains(c))
}

/// 匿名结构块紧跟无值 `返回`：`@{ … }` + `返回` 可以合并成 `返回 @{ … }`。
///
/// 匿名块闭合处的展开是 `%临时%`（输出实例），随后那条 `返回` 再把「上方输出」当返回值带出；
/// 写成 `返回 @{ … }` 时闭合处展开成 `返回 %临时%`，块直接把实例作为返回值，不经过输出缓冲。
/// 两条路径的调用结果一致（`params_and_lint` 里比对输出）。
///
/// 函数正文末尾那条 `返回` 归 NEB0090 管（它的建议是整行删掉），这里不重复报；
/// 带变量名的块（`出:@{ … }`）闭合时不输出实例，两种写法不等价，也不报。
fn check_block_before_return(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 3 {
        return;
    }
    for &idx in &code {
        let Some(close) = anonymous_block_close(lines, idx) else {
            continue;
        };
        let Ok(cpos) = code.binary_search(&close) else {
            continue;
        };
        let Some(&ret) = code.get(cpos + 1) else {
            continue;
        };
        let t = lines[ret].trim();
        if t != "返回" && t != "return" {
            continue;
        }
        // 词条末尾的无值 `返回`：NEB0090 已经建议整行删掉，两处提示会打架。
        let entry_end = code[cpos + 2..]
            .iter()
            .copied()
            .find(|&n| crate::syntax::parse_entry_head(lines[n].trim()).is_some())
            .unwrap_or(lines.len());
        if !code[cpos + 2..].iter().any(|&n| n < entry_end) {
            continue;
        }
        let head = lines[idx].trim();
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::STRUCT_BLOCK_BEFORE_RETURN,
            "warning",
            dic_path,
            (ret + 1) as i64,
            crate::diagnostic::indent_column(&lines[ret]),
            format!(
                "匿名结构块 `{head}` 后紧跟无值 `{t}`：块在 `}}` 处先输出实例、`{t}` 再把输出当返回值带出；\
                 直接写 `{t} {head}` 把实例当返回值返回，两步合一，也不依赖「输出即返回值」这条隐式规则"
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
fn check_true_compare(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    const HEADS: [&str; 3] = ["否则如果:", "条件循环:", "如果:"];
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some((head, rest)) = HEADS
            .iter()
            .find_map(|h| t.strip_prefix(h).map(|rest| (*h, rest)))
        else {
            return;
        };
        let Some(value) = rest.trim_end().strip_suffix("true") else {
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
                crate::diagnostic::code::NEGATED_TRUE_COMPARE,
                format!(
                    "`{head}{value}!=true` 可以写成 `{head}!{value}`：`$函数$` 的结果本来就是 `true` / `false`，\
                     `!=true` 与单目 `!` 等价，直接写 `{head}!{value}` 即可，两条路径结果一致"
                ),
            )
        } else {
            (
                crate::diagnostic::code::REDUNDANT_TRUE_COMPARE,
                format!(
                    "`{head}{value}==true` 的 `==true` 是多余的：`$函数$` 的结果本来就是 `true` / `false`，\
                     直接写 `{head}{value}` 即可，两条路径结果一致"
                ),
            )
        };
        warnings.push(BuildWarning::new(
            code,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::indent_column(raw),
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
/// 另外方括号没有包到条件末尾（`如果:[%a%]>0`）或括号里再套方括号时不报：前者括号确实参与求值，
/// 后者运行期的剥离是纯深度计数、与静态判断可能不一致。
fn check_cond_bracket_group(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    const HEADS: [&str; 3] = ["否则如果:", "条件循环:", "如果:"];
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some((head, tail)) = HEADS
            .iter()
            .find_map(|h| t.strip_prefix(h).map(|rest| (*h, rest)))
        else {
            return;
        };
        let rest = tail.trim_start();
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
        if crate::interp::bracket_logical_op(inner).is_some() {
            return;
        }
        // 行首缩进 + 行内相对位置：`t` 是 raw 去掉首尾空白后的主体，`rest` 是它的后缀。
        let bracket_at = (raw.len() - raw.trim_start().len()) + (t.len() - rest.len());
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::COND_BRACKET_GROUP,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::diagnostic::column_at(raw, bracket_at),
            format!(
                "`{head}[{inner}]` 的方括号不参与逻辑分组：整对 `[]` 会被先剥掉再按普通条件求值，\
                 与 `{head}{inner}` 完全等价；直接去掉方括号即可"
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
fn check_trigger_anchor(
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
        crate::diagnostic::code::TRIGGER_ANCHOR,
        "warning",
        dic_path,
        line,
        crate::diagnostic::indent_column(raw),
        format!(
            "触发词「{t}」{what}：匹配以整条消息为准（正则分支由引擎包成 `^…$`，\
             纯文本触发词直接全等比较），锚点是多余的，去掉后写 `{bare}` 命中范围一致"
        ),
    ));
}

/// 匿名结构块（`@{ … }` / `@名{ … }`）的闭合行；带变量名、内联 JSON、块内混控制流时返回 None。
fn anonymous_block_close(lines: &[String], idx: usize) -> Option<usize> {
    match crate::syntax::struct_block_header(lines[idx].trim())? {
        crate::syntax::StructHead::Struct { target, .. }
        | crate::syntax::StructHead::Object { target }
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
        if crate::syntax::struct_block_header(t).is_some() {
            depth += 1;
            continue;
        }
        // 块里混进控制流 / 词条头 / 数组块：不是纯结构块，交给其它诊断。
        if t.starts_with('[')
            || crate::syntax::block_open(t).is_some()
            || crate::syntax::block_close(t).is_some()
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
fn loop_bound_with(t: &str, var_text: &str, inner: &str) -> Option<String> {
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
fn struct_block_close(lines: &[String], idx: usize) -> Option<usize> {
    let head = crate::syntax::struct_block_header(lines[idx].trim())?;
    let target = match &head {
        crate::syntax::StructHead::Struct { target, .. }
        | crate::syntax::StructHead::Object { target } => *target,
        crate::syntax::StructHead::Json { .. } => return None,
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
        if crate::syntax::struct_block_header(t).is_some() {
            depth += 1;
            continue;
        }
        // 块里混进控制流 / 词条头：不是纯结构块，交给其它诊断。
        if t.starts_with('[')
            || crate::syntax::block_open(t).is_some()
            || crate::syntax::block_close(t).is_some()
        {
            return None;
        }
    }
    None
}

/// 词条内 `entry_start..idx` 之间是否读过 `%key%`：读过说明这份结果不是唯一来源。
fn key_used_before(lines: &[String], entry_start: usize, idx: usize, key: &str) -> bool {
    lines[entry_start..idx]
        .iter()
        .any(|raw| line_reads_key(raw.trim(), key))
}

/// 一行是否读取 `key`：`%key%` 插值、`key.字段:值`（先读再写）、复合赋值（`key+:值`）。
fn line_reads_key(t: &str, key: &str) -> bool {
    if t.is_empty() {
        return false;
    }
    if var_refs(t).iter().any(|(_, seg)| var_base_name(seg) == Some(key)) {
        return true;
    }
    if crate::syntax::json_member_write_path(t).is_some_and(|(base, ..)| base == key) {
        return true;
    }
    match crate::syntax::lex_assign(t) {
        Some(a) => {
            a.key.trim() == key
                && !matches!(
                    a.op,
                    crate::syntax::AssignOp::Value
                        | crate::syntax::AssignOp::RawText
                        | crate::syntax::AssignOp::New
                )
        }
        None => false,
    }
}

/// `from` 之后的代码里，`%key%` 是否在重新赋值前又被读取：读到说明这份结果确实要复用。
///
/// 复合赋值（`key+:值`）与 `key.字段:值` 都会先读旧值，同样算读取；文本框内容按
/// 原样扫描（里面的 `%key%` 也是插值读取），但其中的 `键:值` 只是文本，不算重新赋值。
fn key_used_after(lines: &[String], code: &HashSet<usize>, from: usize, key: &str) -> bool {
    for (i, raw) in lines.iter().enumerate().skip(from) {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if var_refs(t).iter().any(|(_, seg)| var_base_name(seg) == Some(key)) {
            return true;
        }
        if !code.contains(&i) {
            continue;
        }
        if crate::syntax::json_member_write_path(t).is_some_and(|(base, ..)| base == key) {
            return true;
        }
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        if a.key.trim() != key {
            continue;
        }
        match a.op {
            crate::syntax::AssignOp::Value
            | crate::syntax::AssignOp::RawText
            | crate::syntax::AssignOp::New => return false,
            _ => return true,
        }
    }
    false
}

/// 编译词库源码为 BuildValue（发布模式：剥离 [测试] 词条）。
pub fn build_dic(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(dic_path));
    build_dic_opts(dic_path, lines, false, &mut stack)
}

/// 编译词库源码为 BuildValue；keep_tests 为真时保留 [测试] 词条（测试运行器专用）。
pub fn build_dic_with_tests(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(dic_path));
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
fn parse_interface_method(line: &str) -> Option<InterfaceMethod> {
    let t = line.trim();
    if t.is_empty() || t.starts_with("//") || t.starts_with("/*") {
        return None;
    }
    let (head, ret) = crate::syntax::split_return_annotation(t);
    let head = head.trim();
    if head.is_empty() {
        return None;
    }
    let (raw_name, params) = crate::syntax::split_param_suffix(head);
    let name = raw_name.trim();
    if name.is_empty() || name.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let params = if params.trim().is_empty() {
        None
    } else {
        Some(
            crate::inputs::split_top_level_ws(&params)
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
fn parse_enum_variant(line: &str) -> Result<EnumVariant, String> {
    let parts: Vec<&str> = crate::inputs::split_top_level_ws(line)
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
fn valid_enum_ident(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}


/// 编译期校验 `[实现:类]接口`：方法存在、参数个数与返回类型一致。
fn check_interface_impls(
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
                    crate::diagnostic::code::INTERFACE_UNKNOWN,
                    "error",
                    dic_path,
                    imp.line,
                    1,
                    msg,
                ));
                continue;
            };
            for method in &iface.methods {
                let Some(entry) =
                    crate::model::class_find_method(class, &imp.class, &method.name)
                else {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::INTERFACE_METHOD_MISSING,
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
                let actual = crate::inputs::parse_param_spec(entry.param_rule.as_str()).max;
                if let Some(expected) = method.params {
                    let actual_num = actual.unwrap_or(usize::MAX);
                    if actual_num != expected {
                        let actual_text = actual
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "不限".to_string());
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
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
                    match crate::types::parse_type(raw) {
                        Err(e) => warnings.push(BuildWarning::new(
                            crate::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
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
                                crate::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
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
                                crate::diagnostic::code::INTERFACE_SIGNATURE_MISMATCH,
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

fn build_dic_opts(
    dic_path: &str,
    lines: &[String],
    keep_tests: bool,
    stack: &mut ImportStack,
) -> BuildValue {
    let mut warnings: Vec<BuildWarning> = Vec::new();
    // 枚举穷尽性检查在文件末尾做（此时枚举表完整），但要用**原始**源码行：
    // 块展开会重排缩进并把 `结束` 改写成注释，那份文本已经看不出分支结构。
    let raw_lines: Vec<String> = lines.to_vec();
    // 函数框头空格的检查要用原始行：展开阶段会把 `[函数]` 改写成内部标记并丢掉空格。
    check_func_box_header_space(&raw_lines, dic_path, &mut warnings);
    // 源码块写法：先统一展开（判断块用 `如果尾`、其它块用 `结束`），文件末尾缺失的闭合行按隐式收尾。
    let expanded_end;
    let base_lines: &[String] = if crate::syntax::has_block_syntax(lines) {
        let expansion = crate::syntax::expand_end_blocks_full(lines, &[]);
        for (line, text) in expansion.issues {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::INDENT_IF_INDENT,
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
                crate::diagnostic::code::ENTRY_IN_BLOCK,
                "warning",
                dic_path,
                entry_line,
                lines
                    .get(entry_line.max(1) as usize - 1)
                    .map(|l| crate::diagnostic::indent_column(l))
                    .unwrap_or(1),
                format!(
                    "块未闭合就遇到词条头：第 {} 行的块一直延伸到这里，该词条及其正文会被并进块里（运行期不存在）",
                    header_line
                ),
            ));
        }
        expanded_end = expansion.lines;
        &expanded_end
    } else {
        lines
    };
    // `广播 $名称 参数...$` 统一改写为内部调用 `$广播 名称 参数...$`，其余检查只看改写后的行。
    let rewritten_lines = rewrite_broadcast_calls(base_lines);
    let lines: &[String] = &rewritten_lines;
    let mut import_aliases: HashSet<String> = HashSet::new();
    let mut module_names: HashSet<String> = HashSet::new();
    let source_lib: Option<Arc<str>> = crate::runner::lib_name_of_path(dic_path).map(Arc::from);
    let mut resources: HashMap<String, crate::value::Value> = HashMap::new();
    let once_resources: HashSet<String> = HashSet::new();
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
    let mut f_ret_type: Option<crate::types::Type> = None;
    let mut f_type_params: Vec<String> = Vec::new();
    let mut json_const = false;
    let mut json_public = false;
    let mut json_fields: HashMap<String, Vec<(String, crate::types::Type)>> = HashMap::new();
    let mut public_json: HashMap<String, Vec<String>> = HashMap::new();

    let mut pending_comment: Vec<String> = Vec::new();
    let mut pending_decorators: Vec<crate::model::DecoratorCall> = Vec::new();
    // `//@注册 类名.方法`：紧邻下一个顶层函数时注入该类，构建后统一注册。
    let mut pending_registrations: Vec<(String, i64)> = Vec::new();
    // (原函数名, 注册目标, 指令行号)：装饰器求值后应用，避免被移除的词条留下注册名。
    let mut registration_regs: Vec<(String, String, i64)> = Vec::new();
    // `[f]a|b|c` 中主名之后的额外可调用名，构建后与主函数一起注册。
    let mut f_extra_names: Vec<String> = Vec::new();
    let mut current_func_desc = String::new();

    let lines_num = lines.len().saturating_sub(1);

    let header_blank = crate::syntax::first_blank_outside_block(lines);
    let has_blank = header_blank.is_some();
    runhead = false;
    if let Some(i) = header_blank {
        runhead = i > 0;
    }
    if !has_blank && first_head_like_line(lines) {
        runhead = true;
    }
    let mut head_tracker = crate::syntax::BlockTracker::new();
    let mut body_tracker = crate::syntax::BlockTracker::new();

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
                    crate::diagnostic::code::HEADER_ENTRY_DEF,
                    "warning",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(raw),
                    msg,
                ));
            }
        }
    }

    warn_text_box_json(lines, dic_path, &mut warnings);

    // `$...$` 配对检查用原始行：块展开会把结构块子行改写成 `变量.键:值`，
    // 其中的 `$set` 之类 JSON 键会被误当成未闭合调用。
    check_unclosed_dollar(&raw_lines, dic_path, &mut warnings);

    check_import_outside_header(lines, dic_path, &mut warnings);

    check_unknown_struct_ref(lines, dic_path, &mut warnings);

    check_nested_calls(lines, dic_path, &mut warnings);

    check_removed_func_default(lines, dic_path, &mut warnings);

    let struct_types = collect_json_struct_types(lines);
    check_func_header_params(lines, &struct_types, dic_path, &mut warnings);

    for dic_i in 0..lines.len() {
        let mut line = lines[dic_i].clone();
        if line.trim().is_empty() {
            line.clear();
        }
        let tline = line.trim();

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
                        crate::diagnostic::code::RESOURCE_LOAD_FAILED,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
                        format!("资源加载失败：{}", e),
                    ));
                }
                continue;
            } else {
                resource_block = None;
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
                        crate::diagnostic::code::DECORATOR_INVALID,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
                        "装饰器行缺少结尾 `$`：请写 `@$装饰器 参数...$`".to_string(),
                    ));
                } else {
                    let (name, args_raw) = match rest.find(char::is_whitespace) {
                        Some(i) => (&rest[..i], rest[i..].trim()),
                        None => (rest, ""),
                    };
                    if name.is_empty() {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::DECORATOR_INVALID,
                            "error",
                            dic_path,
                            (dic_i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[dic_i]),
                            "装饰器行缺少名称：请写 `@$装饰器 参数...$`".to_string(),
                        ));
                    } else {
                        let args = crate::inputs::split_top_level_ws(args_raw)
                            .into_iter()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        pending_decorators.push(crate::model::DecoratorCall {
                            name: name.to_string(),
                            args,
                            line: (dic_i + 1) as i64,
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
                        crate::diagnostic::code::REGISTER_INVALID,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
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
                    pending_registrations.push((target.to_string(), (dic_i + 1) as i64));
                }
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
                        crate::diagnostic::code::ENUM_INVALID,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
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
                        line: (dic_i + 1) as i64,
                    });
                    local_enums.insert(class.clone());
                    enum_mode = Some(class.clone());
                    if existed {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::ENUM_INVALID,
                            "error",
                            dic_path,
                            (dic_i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[dic_i]),
                            format!("枚举「{}」重复声明；同一文件只应声明一次", class),
                        ));
                    }
                } else {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::ENUM_INVALID,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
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
                            line: (dic_i + 1) as i64,
                        });
                    interface_mode = Some(class);
                } else {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::INTERFACE_UNKNOWN,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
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
                        crate::diagnostic::code::INTERFACE_UNKNOWN,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
                        format!("实现声明「{}」未指定接口名", class),
                    ));
                } else {
                    interface_impls.push(InterfaceImpl {
                        class,
                        interfaces: names,
                        line: (dic_i + 1) as i64,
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
                                crate::diagnostic::code::MODULE_ALIAS,
                                "error",
                                dic_path,
                                (dic_i + 1) as i64,
                                crate::diagnostic::indent_column(&lines[dic_i]),
                                "注入函数不支持赋予值".to_string(),
                            ));
                            continue;
                        }
                        // 单段库名（目录库）按 `%库名.变量%` 显式读取模块变量。
                        if !li.is_file {
                            if let Some(n) = crate::imports::lib_target_name(&target) {
                                module_names.insert(n);
                            }
                        }
                        // 枚举声明与引入方式无关：始终合并，供 $枚举$ 校验变体与载荷。
                        for (k, v) in li.value.enums.iter() {
                            enums.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                        // JSON 结构体字段元数据随引入合并，供 `@结构体名 参数...` 按位置填值。
                        for (k, v) in li.value.json_fields.iter() {
                            json_fields.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                        // `*:$引入 目标$`：平铺全部公开函数（等同 from 目标 import *），不绑定模块名。
                        let star = var_name == "*";
                        // 库内文件引入本库根下的子包：库内互调依赖裸名，保持全平铺。
                        let same_lib = !star
                            && crate::imports::lib_root_of(dic_path)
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
                        if var_name == "_" {
                            // 丢弃实例：只并入库生命周期与广播函数，不把公开函数放进全局名字表。
                            for (k, v) in li.value.dic_funcs.iter() {
                                for e in v {
                                    if k == "广播函数"
                                        || e.trigger.starts_with(crate::model::LIB_INIT_PREFIX)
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
                                    chajian_text
                                        .entry(k.clone())
                                        .or_default()
                                        .push(e.clone());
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
                                let mut names: Vec<&String> =
                                    li.value.public_json.keys().collect();
                                names.sort();
                                for name in names {
                                    let body = &li.value.public_json[name];
                                    let exists = runheadtext
                                        .iter()
                                        .any(|l| l.trim() == format!("{}:{{}}", name));
                                    if exists {
                                        continue;
                                    }
                                    if body.is_empty() {
                                        runheadtext.push(format!("{}:{{}}", name));
                                        runhead_line_nums.push((dic_i + 1) as i64);
                                    } else {
                                        runheadtext.push(format!("{}:{{}}", name));
                                        runhead_line_nums.push((dic_i + 1) as i64);
                                        for l in body {
                                            let field = l.trim();
                                            if field.is_empty() || field.starts_with("//") {
                                                continue;
                                            }
                                            runheadtext.push(format!("{}.{}", name, field));
                                            runhead_line_nums.push((dic_i + 1) as i64);
                                        }
                                    }
                                }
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
                                runhead_line_nums.push((dic_i + 1) as i64);
                            }
                            warnings.extend(li.value.warnings.iter().cloned());
                        } else {
                            // 绑定值（默认写法）：库外引入只绑定模块名。全部词条并入运行表，
                            // 公开函数标成 private（只对同库 owner 放行）：引入方裸名 `$函数$`
                            // 不命中，必须写 `$模块.函数$`；模块方法 / 库初始化内部互调照常解析。
                            // 私有目录里的本地库没有 owner，这里补上模块名，内部调用才认得自己的库。
                            let owner_name = bind_name
                                .clone()
                                .or_else(|| crate::imports::lib_target_name(&target))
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
                                runhead_line_nums.push((dic_i + 1) as i64);
                            }
                            warnings.extend(li.value.warnings.iter().cloned());
                        }
                    }
                    Err(e) => warnings.push(BuildWarning::new(
                        crate::diagnostic::code::IMPORT_FAILED,
                        "error",
                        dic_path,
                        (dic_i + 1) as i64,
                        crate::diagnostic::indent_column(&lines[dic_i]),
                        format!("引入失败：{}", e),
                    )),
                }
                continue;
            }
            if line.is_empty() {
                if head_tracker.is_open_at_blank(crate::syntax::next_code_line(lines, dic_i + 1)) {
                    runheadtext.push(String::new());
                    runhead_line_nums.push((dic_i + 1) as i64);
                    continue;
                }
                runhead = false;
                continue;
            }
            head_tracker.feed_with_next(&line, crate::syntax::next_nonblank_line(lines, dic_i + 1));
            runheadtext.push(line.clone());
            runhead_line_nums.push((dic_i + 1) as i64);
            continue;
        }

        let blank_in_block = line.is_empty()
            && body_tracker.is_open_at_blank(crate::syntax::next_code_line(lines, dic_i + 1));
        if line.is_empty() && !blank_in_block && dic_trigger.is_empty() {
            if let Some(d) = pending_decorators.first() {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::DECORATOR_INVALID,
                    "error",
                    dic_path,
                    d.line,
                    crate::diagnostic::indent_column(&lines[d.line as usize - 1]),
                    "装饰器行与目标词条之间不能有空行：请紧邻下一个函数词条".to_string(),
                ));
                pending_decorators.clear();
            }
            if let Some(line_no) = pending_registrations.first().map(|x| x.1) {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::REGISTER_INVALID,
                    "error",
                    dic_path,
                    line_no,
                    crate::diagnostic::indent_column(&lines[line_no as usize - 1]),
                    "注册行与目标函数之间不能有空行：请紧邻下一个顶层函数词条".to_string(),
                ));
                pending_registrations.clear();
            }
        }
        if !line.is_empty() || blank_in_block {
            if !dic_trigger.is_empty() {
                dic_texts.push(line.clone());
                dic_text_line_nums.push((dic_i + 1) as i64);
                if !line.is_empty() {
                    body_tracker.feed_with_next(
                        &line,
                        crate::syntax::next_nonblank_line(lines, dic_i + 1),
                    );
                }
            } else {
                dic_trigger = tline.to_string();
                dic_trigger_line = (dic_i + 1) as i64;

                let (category, class, param, rest) = parse_trigger_prefix(tline);
                match category.as_str() {
                    "函数" | "公开函数" | "私有函数" | "广播函数" | "装饰器" => {
                        chajian = true;
                        class_n = class;
                        build_category = category.clone();
                        // 显式私有函数已移除：`[函数]` 本身就是本库私有，类方法统一写 `[函数:类名]`。
                        // 这里仍按函数解析，保证正文被正常吞掉、只报一条「已移除」错误。
                        if build_category == "私有函数" {
                            if class_n.is_empty() {
                                warnings.push(BuildWarning::new(
                                    crate::diagnostic::code::GENERIC,
                                    "error",
                                    dic_path,
                                    dic_trigger_line,
                                    crate::diagnostic::indent_column(&lines[dic_i]),
                                    "`[私有函数]` 已移除：`[函数]` / `[f]` 本身就是本库私有".to_string(),
                                ));
                            } else {
                                warnings.push(BuildWarning::new(
                                    crate::diagnostic::code::GENERIC,
                                    "error",
                                    dic_path,
                                    dic_trigger_line,
                                    crate::diagnostic::indent_column(&lines[dic_i]),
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
                        let (name, type_params) = crate::syntax::split_type_params(&full_name);
                        f_type_params = type_params;
                        let (_, ret_raw) = crate::syntax::split_return_annotation(tline);
                        f_ret_type = ret_raw.as_deref().filter(|s| !s.is_empty()).and_then(|s| {
                            parse_return_type(s, &struct_types, dic_i, &f_type_params).ok()
                        });
                        if name.contains('|') {
                            match split_multi_names(&name) {
                                Ok((primary, extras)) if class_n.is_empty()
                                    && matches!(category.as_str(), "函数" | "公开函数") =>
                                {
                                    dic_trigger = primary;
                                    f_extra_names = extras;
                                }
                                Ok((primary, _)) => {
                                    warnings.push(BuildWarning::new(
                                        crate::diagnostic::code::GENERIC,
                                        "error",
                                        dic_path,
                                        dic_trigger_line,
                                        crate::diagnostic::indent_column(&lines[dic_i]),
                                        "多名称只支持顶层 `[函数]` / `[公开函数]`：类方法、广播函数、装饰器请写单名".to_string(),
                                    ));
                                    dic_trigger = primary;
                                    f_extra_names.clear();
                                }
                                Err(msg) => {
                                    warnings.push(BuildWarning::new(
                                        crate::diagnostic::code::GENERIC,
                                        "error",
                                        dic_path,
                                        dic_trigger_line,
                                        crate::diagnostic::indent_column(&lines[dic_i]),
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
                            crate::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            dic_trigger_line,
                            crate::diagnostic::indent_column(&lines[dic_i]),
                            "`[静态函数]` 已移除：改用顶层 `[函数]` / `[公开函数]`，并在上方写 `//@注册 类名.方法`".to_string(),
                        ));
                        f_param_rule = param;
                        let (name, type_params) = crate::syntax::split_type_params(&rest);
                        f_type_params = type_params;
                        dic_trigger = name;
                    }
                    "类型函数" | "公开类型函数" => {
                        special = category.clone();
                        let kind = class.trim().to_string();
                        if kind.is_empty() {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::GENERIC,
                                "error",
                                dic_path,
                                dic_trigger_line,
                                crate::diagnostic::indent_column(&lines[dic_i]),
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
                        let (name, type_params) = crate::syntax::split_type_params(&rest);
                        f_type_params = type_params;
                        dic_trigger = name;
                        if crate::builtins::type_methods::get(&kind, dic_trigger.as_str()).is_some()
                        {
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::TYPE_METHOD_SHADOWED,
                                "warning",
                                dic_path,
                                dic_trigger_line,
                                crate::diagnostic::indent_column(&lines[dic_i]),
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
                            crate::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            dic_trigger_line,
                            crate::diagnostic::indent_column(&lines[dic_i]),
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
                let empty_body = lines
                    .get(dic_i + 1)
                    .map_or(true, |l| l.trim().is_empty());
                if empty_body
                    && (matches!(
                        build_category.as_str(),
                        "函数" | "公开函数" | "广播函数" | "装饰器" | "变量" | "公开变量"
                    ) || build_category.starts_with("类型函数::")
                        || build_category.starts_with("公开类型函数::"))
                {
                    warnings.push(BuildWarning::new(
                        crate::diagnostic::code::EMPTY_FUNCTION,
                        "warning",
                        dic_path,
                        dic_trigger_line,
                        crate::diagnostic::indent_column(&lines[dic_i]),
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
                            crate::diagnostic::code::DECORATOR_INVALID,
                            "error",
                            dic_path,
                            line_no,
                            crate::diagnostic::indent_column(&lines[line_no as usize - 1]),
                            msg.to_string(),
                        ));
                        pending_decorators.clear();
                    }
                }
                if json_const {
                    // [JSON]名称：只定义模块级结构体常量；实例由 `变量:@结构体名` 复制后逐字段赋值。
                    let warn_line = crate::diagnostic::indent_column(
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
                        Some("正文不能为空，需写 `键:值` / `键::值`".to_string())
                    } else if first_is_open {
                        Some(
                            "正文原样 JSON 框（`{`/`[`）写法已移除，请改用 `键:值` / `键::值` 行"
                                .to_string(),
                        )
                    } else if dic_texts.iter().any(|l| json_field_uses_old_syntax(l)) {
                        Some(
                            "正文写法已统一：`键=值` 改成 `键::值`，`键:=值` 改成 `键:值`，`键:=?` 改成 `键:?`，`键:=@结构体` 改成 `键:@结构体`"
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
                    // `键:@结构体` / `键:?` 只声明字段、不产生值：构建常量正文时剔除。
                    let (kept_texts, kept_nums): (Vec<String>, Vec<i64>) = dic_texts
                        .iter()
                        .cloned()
                        .zip(dic_text_line_nums.iter().copied())
                        .filter(|(l, _)| {
                            !json_struct_type_decl(l) && !json_optional_field_decl(l)
                        })
                        .collect();
                    dic_texts = kept_texts;
                    dic_text_line_nums = kept_nums;
                    match bad {
                        Some(why) => warnings.push(BuildWarning::new(
                            crate::diagnostic::code::GENERIC,
                            "error",
                            dic_path,
                            dic_trigger_line,
                            warn_line,
                            format!("JSON 结构体「{}」{}", dic_trigger, why),
                        )),
                        None => {
                            // 记录字段顺序与类型，供 `变量:@结构体名 参数...` 按位置填值。
                            if let Some((_, crate::types::Type::Record(fields))) =
                                struct_types.get(&dic_trigger)
                            {
                                json_fields
                                    .entry(dic_trigger.clone())
                                    .or_insert_with(|| fields.clone());
                            }
                            // [公开JSON] 正文随库公开，引入完整库时并入引入方头部。
                            if json_public {
                                public_json
                                    .entry(dic_trigger.clone())
                                    .or_insert_with(|| dic_texts.clone());
                            }
                            // 正文只剩类型 / 可缺省声明时，常量就是空对象。
                            runheadtext.push(format!("{}:{{}}", dic_trigger));
                            runhead_line_nums.push(dic_trigger_line);
                            for (l, n) in dic_texts.iter().zip(dic_text_line_nums.iter()) {
                                let field = l.trim();
                                if field.is_empty() || field.starts_with("//") {
                                    continue;
                                }
                                runheadtext.push(format!("{}.{}", dic_trigger, field));
                                runhead_line_nums.push(*n);
                            }
                        }
                    }
                }
                if !json_const {
                    check_tail_empty_return(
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
                            && dic_trigger != crate::model::INIT_TRIGGER,
                        auto_import: false,
                        decorators: std::mem::take(&mut pending_decorators),
                        compiled: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
                        compiled_lines: Arc::new(std::sync::Mutex::new(
                            crate::model::CompiledBody::None,
                        )),
                        compiled_debug: Arc::new(std::sync::Mutex::new(
                            crate::model::CompiledBody::None,
                        )),
                        compiled_lines_debug: Arc::new(std::sync::Mutex::new(
                            crate::model::CompiledBody::None,
                        )),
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
                            crate::diagnostic::code::REGISTER_INVALID,
                            "error",
                            dic_path,
                            line_no,
                            crate::diagnostic::indent_column(&lines[line_no as usize - 1]),
                            "注册只能用于顶层 `[函数]` / `[公开函数]`：不能用于类方法、静态值、JSON 结构体等；多个可调用名请写在函数头 `[f]a|b|c`".to_string(),
                        ));
                    }
                }
                dic_trigger.clear();
                dic_trigger_line = 0;
                class_n.clear();
                build_category.clear();
                f_param_rule.clear();
                f_ret_type = None;
                f_type_params.clear();
                f_extra_names.clear();
                json_const = false;
                json_public = false;
                current_func_desc.clear();
                dic_texts.clear();
                dic_text_line_nums.clear();
                body_tracker = crate::syntax::BlockTracker::new();
            }
        }
    }

    if let Some(d) = pending_decorators.first() {
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::DECORATOR_INVALID,
            "error",
            dic_path,
            d.line,
            crate::diagnostic::indent_column(&lines[d.line as usize - 1]),
            "装饰器行后面没有词条：`@$装饰器 参数...$` 必须紧邻下一个函数词条".to_string(),
        ));
        pending_decorators.clear();
    }

    if let Some(line_no) = pending_registrations.first().map(|x| x.1) {
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::REGISTER_INVALID,
            "error",
            dic_path,
            line_no,
            crate::diagnostic::indent_column(&lines[line_no as usize - 1]),
            "注册行后面没有函数词条：`//@注册` 必须紧邻下一个顶层函数".to_string(),
        ));
        pending_registrations.clear();
    }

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
            compiled: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
            compiled_lines: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
            compiled_debug: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
            compiled_lines_debug: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
            var_needs: std::sync::OnceLock::new(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit: Arc::new(Default::default()),
        });
        chajian_text
            .entry("函数".to_string())
            .or_default()
            .push(head);
    }

    for lib in crate::imports::auto_import_values() {
        for (category, funcs) in lib.dic_funcs.iter() {
            let list = chajian_text.entry(category.clone()).or_default();
            for f in funcs {
                if crate::model::is_merge_reserved(&f.trigger) {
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

    for (name, methods) in crate::imports::injected_classes() {
        class_text.entry(name).or_insert_with(|| ClassBuild {
            funcs: HashMap::new(),
            fn_map: methods,
        });
    }

    warnings.extend(crate::imports::lib_private_conflict_warnings(
        &chajian_text,
        dic_path,
    ));

    // 构建期装饰器：在未定义函数 / 类型检查之前求值，被 false 移除的词条不再参与后续检查。
    crate::decorator::apply_decorators(dic_path, &mut chajian_text, &mut dic_text, &mut warnings);

    // `//@注册`：装饰器求值后再注册，被移除的词条不会留下注册名。
    apply_registrations(
        &mut chajian_text,
        &mut class_text,
        registration_regs,
        dic_path,
        &mut warnings,
        lines,
    );

    // 库文件依赖宿主 / 引擎注入的变量与函数（如机器人回复函数），文件级未定义检查误报率高：
    // 未定义变量 / 函数只在普通词库检查；只赋不读仍检查，但库内的隐式赋值按库模块变量处理。
    let in_library = is_library_path(dic_path);
    let var_scope = collect_var_scope(lines);
    if !in_library && !is_websocket_session_path(dic_path) {
        check_undefined_vars(lines, &var_scope, &module_names, dic_path, &mut warnings);
    }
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
        .any(|l| match crate::syntax::parse_import_line(l.trim()) {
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
        let owner = crate::imports::lib_owner_from_path(dic_path);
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
    check_compound_shortcut(lines, dic_path, &mut warnings);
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
    // 方括号里只有一个变量：文本行不求值、赋值求值，两套行为；只当循环上界时整行可删。
    check_bare_bracket_assign(&raw_lines, dic_path, &mut warnings);
    // 匿名块紧跟无值返回：`@{ … }` + `返回` 可合并成 `返回 @{ … }`。
    check_block_before_return(&raw_lines, dic_path, &mut warnings);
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

    crate::model::apply_class_metadata(&class);

    // 本文件声明的枚举至少要有变体，且不能与类同名。
    for name in local_enums.iter() {
        let Some(decl) = enums.get(name) else {
            continue;
        };
        let line_no = decl.line;
        let raw = lines
            .get(line_no.saturating_sub(1) as usize)
            .map(String::as_str);
        let column = raw.map(crate::diagnostic::indent_column).unwrap_or(1);
        if decl.variants.is_empty() {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::ENUM_INVALID,
                "error",
                dic_path,
                line_no,
                column,
                format!("枚举「{}」没有任何变体", name),
            ));
        }
        if class.contains_key(name) {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::ENUM_INVALID,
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
    let _ = crate::value::intern("_继承_");
    BuildValue {
        dic: dic_text,
        dic_funcs: chajian_text,
        class,
        interfaces,
        interface_impls,
        enums,
        json_fields,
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
        deps: stack.deps.clone(),
        dir: String::new(),
        sandbox: false,
        func_sandbox: true,
        sandbox_funcs: HashSet::new(),
        sandbox_allow: HashSet::new(),
        in_header: std::sync::atomic::AtomicBool::new(false),
        func_index: std::sync::Mutex::new(None),
        trigger_index: std::sync::Mutex::new(None),
        class_values: std::sync::Mutex::new(None),
        callable_names: std::sync::Mutex::new(None),
        fold_env: std::sync::Mutex::new(None),
        method_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        jit_budget: crate::jit::JitBudget::default(),
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        func_gen: std::sync::atomic::AtomicU64::new(0),
    }
}

fn push_func(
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
fn split_multi_names(name: &str) -> Result<(String, Vec<String>), String> {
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
                c.is_whitespace() || matches!(c, '$' | '%' | '[' | ']' | ':' | '@' | '/' | '\\' | '|')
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
fn valid_registration(name: &str) -> bool {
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
        } else if c.is_whitespace() || matches!(c, '$' | '%' | '[' | ']' | ':' | '@' | '/' | '\\')
        {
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
fn apply_registrations(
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
            // 原函数被装饰器移除：注册名一并丢弃。
            continue;
        };
        let column = lines
            .get(line_no.saturating_sub(1) as usize)
            .map(|l| crate::diagnostic::indent_column(l))
            .unwrap_or(0);
        let mut warn = |level: &str, msg: String| {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::REGISTER_INVALID,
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
                entry.private = false;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        build_dic(
            "测试.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings
    }

    fn has_code(warnings: &[BuildWarning], code: &str) -> bool {
        warnings.iter().any(|w| w.code == code)
    }

    /// 只报告从未声明 / 赋值的变量；参数、成员、系统变量不误报。
    #[test]
    fn undefined_var_warns_once_and_skips_known_names() {
        let src = r#"a:1

[函数]测试 甲 乙
let 局部:%参数1%
结果:%a%%b%%局部%%参数2%%自己.成员%%_魔术_%
"#;
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::diagnostic::code::UNDEFINED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告未声明的 b：{:?}", hits);
        assert!(hits[0].text.contains("%b%"), "{}", hits[0].text);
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
            .filter(|x| x.code == crate::diagnostic::code::UNDEFINED_FUNC)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告 不存在：{:?}", hits);
        assert!(hits[0].text.contains("不存在"), "{}", hits[0].text);
        assert!(!has_code(&w, crate::diagnostic::code::UNCLOSED_DOLLAR));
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
            !has_code(&w, crate::diagnostic::code::UNCLOSED_DOLLAR),
            "{:?}",
            w.iter()
                .map(|x| (x.line, &x.code, &x.text))
                .collect::<Vec<_>>()
        );
        // 真正的漏结尾 $ 仍然要报。
        let bad = build("[f]main\n$世界.提示 %玩家名% \"坏\"\n");
        assert!(has_code(&bad, crate::diagnostic::code::UNCLOSED_DOLLAR));
    }

    /// $系统变量$ / 继承场景无法静态枚举变量来源：整体放行，避免误报。
    #[test]
    fn dynamic_variable_sources_disable_check() {
        let src = "$系统变量 业务状态 开启$\n\n[函数]入口\n%业务状态%\n";
        let w = build(src);
        assert!(!has_code(&w, crate::diagnostic::code::UNDEFINED_VAR));
    }

    /// WS 会话词库由引擎注入 `%ws%`，`websocket/` 目录下不报未定义变量。
    #[test]
    fn websocket_session_vars_are_injected() {
        crate::init();
        let src = "\n[内部]连接成功\n服务器WS:%ws%\n";
        let w = build_dic(
            "private/websocket/server.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings;
        assert!(!has_code(&w, crate::diagnostic::code::UNDEFINED_VAR));
    }

    /// 死代码：只赋不读的变量报一次 UNUSED_VAR；参数 / 已引用变量不报。
    #[test]
    fn unused_var_warns_once_and_skips_params() {
        let src = r#"已用:1

[函数]入口 甲
未用:2
局部:%甲%%已用%
%局部%
"#;
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::diagnostic::code::UNUSED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告 未用：{:?}", hits);
        assert!(hits[0].text.contains("未用"), "{}", hits[0].text);
    }

    /// 变量名以独立 token 出现在动态读取处（$临时读 名$）时，不报死代码。
    #[test]
    fn unused_var_skips_dynamic_name_mentions() {
        let src = "[函数]入口\n动态:1\n$临时读 动态$\n";
        let w = build(src);
        assert!(!has_code(&w, crate::diagnostic::code::UNUSED_VAR));
    }

    /// $执行词库$ 会把调用方变量快照交给子词库：整体跳过死代码检查。
    #[test]
    fn exec_dic_disables_unused_check() {
        let src = "[函数]入口\n留着:1\n$执行词库 子.n$\n";
        let w = build(src);
        assert!(!has_code(&w, crate::diagnostic::code::UNUSED_VAR));
    }

    /// 库文件：头部 / [内部] 事件词条 / 模块初始化词条的赋值不判死（可能被同库其他文件引用）；
    /// 隐式赋值写库模块，也不判死；显式 let / var 的本地变量照查。
    #[test]
    fn unused_var_library_skips_header_and_module_init() {
        let lines: Vec<String> = [
            "头部变量:1",
            "",
            "[f]初始化",
            "init变量:2",
            "",
            "[内部]连接成功",
            "内变:4",
            "",
            "[函数]普通",
            "let 死变量:3",
            "%参数1%",
            "",
            "[函数]写模块",
            "模块变量:5",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let w = super::build_dic("pkg/测试库/main.n", &lines).warnings;
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::diagnostic::code::UNUSED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告普通词条里的 死变量：{:?}", hits);
        assert!(hits[0].text.contains("死变量"), "{}", hits[0].text);
    }

    /// 可选库源码放在仓库根 cloud-pkg/<库名>/，与内置 pkg/<库名>/ 一样按库内文件检查。
    #[test]
    fn library_checks_apply_to_cloud_pkg_sources() {
        assert!(super::is_library_path("pkg/测试库/main.n"));
        assert!(super::is_library_path("E:/repo/cloud-pkg/Ngrok/main.n"));
        assert!(super::is_library_path("/e:/repo/cloud-pkg/QQ官方机器人/协议/main.n"));
        assert!(super::is_library_path("cloud-pkg/云湖机器人/子目录/main.n"));
        assert!(!super::is_library_path("E:/repo/cloud-pkg/main.n"));
        assert!(!super::is_library_path("E:/repo/notes/main.n"));

        let lines: Vec<String> = ["[f]入口", "未定义:%外部变量%", "只赋不读:1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        crate::init();
        let w = build_dic("E:/repo/cloud-pkg/测试库/子文件/main.n", &lines).warnings;
        assert!(!has_code(&w, crate::diagnostic::code::UNDEFINED_VAR), "{:?}", w);
        assert!(!has_code(&w, crate::diagnostic::code::UNUSED_VAR), "{:?}", w);
    }

    /// 迁移到 cloud-pkg 的库不得再报跨文件变量误判（真实文件回归）。
    #[test]
    fn cloud_pkg_real_sources_have_no_cross_file_false_positives() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cloud-pkg");
        for rel in [
            "Ngrok/main.n",
            "云湖机器人/入口/面板.n",
            "QQ官方机器人/令牌.n",
            "QQ官方机器人/协议/main.n",
            "QQ官方机器人/用户端/main.n",
            "Secluded机器人/协议/main.n",
        ] {
            let path = root.join(rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            crate::init();
            let warnings = crate::runner::check_dic(&path.to_string_lossy(), &text).unwrap();
            let false_positives: Vec<&BuildWarning> = warnings
                .iter()
                .filter(|w| {
                    w.code == crate::diagnostic::code::UNDEFINED_VAR
                        || w.code == crate::diagnostic::code::UNUSED_VAR
                })
                .collect();
            assert!(false_positives.is_empty(), "{rel}: {false_positives:?}");
        }
    }

    /// 上传图片的 image_key 直接作为输出行，不再经过 `像` 中转。
    #[test]
    fn feishu_upload_image_has_no_temp_output_var() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../cloud-pkg/飞书机器人/用户端/main.n");
        let text = std::fs::read_to_string(&path).unwrap();
        crate::init();
        let warnings = crate::runner::check_dic(&path.to_string_lossy(), &text).unwrap();
        let hits: Vec<&BuildWarning> = warnings
            .iter()
            .filter(|w| {
                w.code == crate::diagnostic::code::REDUNDANT_ASSIGN_OUTPUT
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
                .filter(|w| w.code == crate::diagnostic::code::CALC_SHORTCUT)
                .map(|w| w.text)
                .collect()
        };
        let calc = hits("[f]main\nn:0\nn:$计算 %n% - 1$\nn:$计算 %n% * 2$\nn:$计算 %n% / 2$\nn:$计算 %n% + %步%$\n");
        assert_eq!(calc.len(), 4, "{:?}", calc);
        assert!(calc[0].contains("n-:1"), "{}", calc[0]);
        assert!(calc[1].contains("n*:2"), "{}", calc[1]);
        assert!(calc[2].contains("n/:2"), "{}", calc[2]);
        assert!(calc[3].contains("n+:%步%"), "{}", calc[3]);
        let json = hits("[函数]入口\n列:[]\n列:$JSON追加文本 %列% %值%$\n列:$JSON追加 %列% %条%$\n");
        assert_eq!(json.len(), 2, "{:?}", json);
        assert!(json[0].contains("列+::%值%"), "{}", json[0]);
        assert!(json[1].contains("列+:%条%"), "{}", json[1]);
        assert!(hits("[f]main\nm:0\nn:$计算 %m% + 1$\n").is_empty());
    }

    /// finally 必须紧跟 try；正常配对不报，孤立 finally 给出 NEB0038。
    #[test]
    fn finally_must_follow_try() {
        let ok = "[f]main\ntry=错:\n    正文\n结束\nfinally:\n    清理\n结束\n";
        assert!(!has_code(
            &build(ok),
            crate::diagnostic::code::FINALLY_USAGE
        ));
        let bad = "[f]main\nfinally:\n    清理\n结束\n";
        assert!(has_code(
            &build(bad),
            crate::diagnostic::code::FINALLY_USAGE
        ));
    }

    /// finally 内的返回不会改变外层结果，静态检查应提示。
    #[test]
    fn jump_in_finally_warns() {
        let src = "[f]main\ntry=错:\n    正文\n结束\nfinally:\n    返回\n结束\n";
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::diagnostic::code::FINALLY_USAGE)
            .collect();
        assert_eq!(hits.len(), 1, "{:?}", hits);
        assert!(hits[0].text.contains("返回"), "{}", hits[0].text);
    }
}
