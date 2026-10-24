//! 词库源码（`.n`）解析：把源码行编译为 `BuildValue`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::imports::ImportStack;
use crate::model::{BuildDic, BuildValue, BuildWarning, DicClass, HEADER_TRIGGER};
use crate::util::val_text_test;
use crate::value::Val;

fn trim_left_ws(line: &str) -> String {
    line.trim_start_matches([' ', '\t']).to_string()
}

use crate::syntax::is_entry_definition_line;
/// 头部判定 / 触发词前缀 / 引入行解析统一由 [`crate::syntax`] 提供（语法唯一实现）。
pub use crate::syntax::{first_head_like_line, parse_import_line, parse_trigger_prefix};

/// 类构建器。
#[derive(Default)]
struct ClassBuild {
    funcs: HashMap<String, Vec<Arc<BuildDic>>>,
    /// 类内原生方法（库自带 / 插件注入的类）。
    fn_map: HashMap<String, crate::model::NasFunc>,
}

/// 若该行开启文本框（`"""` / `'''`，可带变量名前缀），返回（定界符, 变量名）；
/// 变量名为空表示无变量名的普通输出框。
fn text_box_open(line: &str) -> Option<(&'static str, String)> {
    if line.starts_with("\"\"\"") {
        return Some(("\"\"\"", String::new()));
    }
    if line.starts_with("'''") {
        return Some(("'''", String::new()));
    }
    let (vt, vp, vs) = val_text_test(line);
    if vt == 6 {
        if vs.starts_with("\"\"\"") {
            return Some(("\"\"\"", vp));
        }
        if vs.starts_with("'''") {
            return Some(("'''", vp));
        }
    }
    None
}

/// 预扫描循环框开启行：`循环>` 必须携带 `=` 指定次数（`循环>变量=次数` / `循环>变量=起始~结束`）。
/// 不带 `=` 的 `循环>变量` 报错（死循环请写 `死循环>`）；文本框 / 块注释 / 原样块内的内容不参与校验。
fn check_loop_count_required(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        // 文本框（`"""` / `'''`）内容按字面处理，整段跳过以免误报。
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        // `判断循环>` 不是本规则的对象（它以 `循环>` 结尾，但开头不匹配）。
        if let Some(rest) = t.strip_prefix("循环>") {
            // `循环>10`：自动匹配整数次数，合法（不带 `=`）。
            if !rest.contains('=') && rest.trim().parse::<i64>().is_err() {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::LOOP_COUNT_REQUIRED,
                    "error",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(&lines[i]),
                    "循环框缺少 `=`：必须写 `循环>变量=次数`、`循环>整数次数`（如 `循环>10`）或 `循环>变量=起始~结束`；永不自动退出的循环请改用 `死循环>` … `<循环`",
                ));
            }
        }
        i += 1;
    }
}

/// 报错：`$...$` 函数段未闭合（缺少结尾 `$`）。
///
/// 未闭合时引擎会把该段整体当作普通文本原样输出（如 `元素:$取前字符 1 %元素%$` 漏掉结尾 `$`
/// 后 `%元素首%` 会变成字面量），极易造成「函数没执行」的隐性 bug，故编译期直接报错。
///
/// 跳过：块注释、行注释整行、`#{`…`}#` 运行块、文本框（`"""` / `'''`）内容；
/// 且仅当未配对的 `$` 后面紧跟「函数名首字符」（非空白、非数字）时才判定，避免把
/// `价格:$100`、`发送 $ 符号` 这类普通文本误判为调用段。
fn check_unclosed_dollar(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        if t.starts_with("//") {
            i += 1;
            continue;
        }
        // 文本框（`"""` / `'''`）内容按字面处理，整段跳过。
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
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

/// 报错：`>终止` 不再接受文案（`>终止 文案` 会退化成普通输出行，不再终止）；
/// 需要「终止并输出文案」请改用 `>返回 文案`。
fn check_stop_with_text(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        if t.starts_with("//") {
            i += 1;
            continue;
        }
        // 文本框（`"""` / `'''`）内容按字面处理，整段跳过。
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix(">终止 ") {
            if !rest.trim().is_empty() {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::STOP_WITH_TEXT,
                    "error",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(&lines[i]),
                    "`>终止` 不接受文案：该行会退化成普通输出、不再终止；终止并输出文案请改用 `>返回 文案`",
                ));
            }
        }
        i += 1;
    }
}

/// 报错：函数头参数语法。
///
/// - 旧写法 `[函数=规则]名称` 已移除，改为 `[函数]名称(参数)`；
/// - 括号内只允许命名参数（`名称` / `名称=默认值`），数字规则不再支持。
fn check_func_header_params(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        if t.starts_with("//") {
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
        if crate::syntax::legacy_param_rule(t).is_some() {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::LEGACY_FUNC_PARAM,
                "error",
                dic_path,
                (i + 1) as i64,
                crate::diagnostic::indent_column(&lines[i]),
                "`[函数=规则]名称` 旧写法已移除：请改用 `[函数]名称(参数1,参数2=默认值)`",
            ));
        } else if t.starts_with('[') {
            let (category, _, param, _) = crate::syntax::parse_trigger_prefix(t);
            if matches!(category.as_str(), "函数" | "公开函数" | "私有函数")
                && !param.is_empty()
                && crate::inputs::parse_param_spec(&param).names.is_empty()
                && param.trim() != ".."
            {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::INVALID_FUNC_PARAM,
                    "error",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(&lines[i]),
                    "函数头括号内只允许命名参数（如 `[函数]名称(甲,乙=默认值)`），不支持数字规则",
                ));
            }
        }
        i += 1;
    }
}

/// 报错：Nebula2 冒号块头与普通赋值共用 `键:值` 形式。旧语法（头部 `//@Nebula`）下
/// `循环:i=3` / `try:错` / `JSON:obj={}` 等会被静默当成赋值，
/// 这里在编译前把「保留键名」拦下来。
fn check_reserved_block_keys(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        // 文本框（`"""` / `'''`）内容按字面处理，整段跳过以免误报。
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        if let Some(a) = crate::syntax::lex_assign(t) {
            // Nebula2 函数框头 `变量:[函数=参数]` 在旧语法下会被当成赋值。
            if a.op == crate::syntax::AssignOp::Value && !a.key.is_empty() {
                let v = a.value.trim();
                if let Some(inner) = v.strip_prefix("[函数").and_then(|r| r.strip_suffix(']')) {
                    if inner.is_empty() || inner.starts_with('=') {
                        warnings.push(BuildWarning::new(
                            crate::diagnostic::code::RESERVED_BLOCK_KEY,
                            "error",
                            dic_path,
                            (i + 1) as i64,
                            crate::diagnostic::indent_column(&lines[i]),
                            "`变量:[函数=参数]` 是 Nebula2 函数框头，旧语法（`//@Nebula`）下不能当作赋值；请去掉 `//@Nebula` 或改用 `变量:函数>参数`",
                        ));
                        i += 1;
                        continue;
                    }
                }
            }
            // `键:=值` 可能是 JSON 框内的类型保留写法，不当成普通赋值。
            if !a.value.starts_with('=') {
                let tip = match a.key.as_str() {
                    "判断循环" => {
                        "`判断循环:` 已并入 Nebula2 的 `死循环:条件`，不能作为赋值键"
                    }
                    "循环" | "遍历" | "死循环" | "匹配" | "try" | "JSON" => {
                        "该名字已被 Nebula2 冒号块头占用，不能作为赋值键"
                    }
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::RESERVED_BLOCK_KEY,
                    "error",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(&lines[i]),
                    format!(
                        "`{}:` {tip}；请改用其他变量名，或去掉头部 `//@Nebula` 后按 Nebula2 缩进块书写",
                        a.key
                    ),
                ));
            }
        }
        i += 1;
    }
}

/// 文本里是否存在「未配对的 `$`」且其后紧跟疑似函数名首字符；
/// 命中时返回该 `$` 的字节下标（用于诊断列号）。
/// 转义判定与 [`crate::interp`] 的 `find_unescaped` 一致：前置连续反斜杠为**偶数**才算未转义。
fn unclosed_dollar_at(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut count = 0usize;
    let mut callable = false;
    let mut last = 0usize;
    for i in 0..b.len() {
        if b[i] != b'$' {
            continue;
        }
        // `:$:` 赋值算子的 `$` 不是函数段边界：`a:$:值` / `.成员:$:$函数 1$`。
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
            continue; // `\$` 转义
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

/// 预扫描文本框块：内容本身是合法 JSON 对象/数组时给出告警，建议改用新建 JSON 框
/// （`变量:{` / `变量:[` … `}` / `]`）。仅针对赋值形式（带变量名）：无变量名的输出框
/// 换成 JSON 框后不再输出，语义不同，不提示。
fn warn_text_box_json(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    // 块注释与原样块（`… #{`…`}#`）内的 `"""` / `'''` 不是文本框，整段跳过以免误报。
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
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
            // 含 `%变量%` / `$函数$` 时文本框会插值/执行，而 JSON 框按字面解析，语义不同，不提示。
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
                                "文本框内容是一段合法 JSON，建议改用新建 JSON 框（`{}` … `{}`）直接书写，更直观且不用手工拼 JSON 文本",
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

/// 单文件最多逐条列出的缩进诊断条数（其余合并为一条汇总）。
const MAX_INDENT_ISSUES: usize = 20;

/// Nebula2归一化，并把缩进诊断并入编译告警。
///
/// 同类问题只报一次（避免整文件几十行同一条错误刷屏）；未写语法指令的文件
/// 额外给出「旧写法请加 `//@Nebula`」的迁移提示。
fn normalize_indent_body(
    text: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) -> (Vec<String>, Vec<i64>) {
    let (out, nums, issues) = crate::syntax::normalize_indent_if(text, line_nums, fallback_line);
    let has_directive = text.iter().any(|l| {
        let t = l.trim();
        t == crate::syntax::INDENT_IF_DIRECTIVE || t == crate::syntax::LEGACY_SYNTAX_DIRECTIVE
    });
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut merged: Vec<(i64, String)> = Vec::new();
    for it in issues {
        if seen.insert(it.text.clone()) {
            merged.push((it.line, it.text));
        }
    }
    if !has_directive {
        if let Some((_, text)) = merged.first_mut() {
            text.push_str(
                "（整文件按 Nebula2 缩进语法解析；若为旧写法，请在文件头部加 `//@Nebula`）",
            );
        }
    }
    if merged.len() > MAX_INDENT_ISSUES {
        let extra = merged.len() - MAX_INDENT_ISSUES;
        let last_line = merged.last().map(|(l, _)| *l).unwrap_or(fallback_line);
        merged.truncate(MAX_INDENT_ISSUES);
        merged.push((last_line, format!("另有 {extra} 处缩进问题未逐条列出")));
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

// ===================== 静态检查：未定义变量 / 未定义函数 =====================
//
// 运行期对「没赋值过的变量」与「不存在的函数」都是**静默原样输出**
// （`%名%` / `$名 参数$`），拼写错误看起来像"执行成功但没效果"。
// 这里在编译期做一次保守检查，只报 warning，不改变任何运行时语义。

/// 逐行遍历参与执行的源码行：跳过块注释、行注释、`#{`…`}#` 运行块与文本框内容。
fn for_each_code_line<F: FnMut(usize, &str)>(lines: &[String], mut f: F) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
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
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.starts_with("//") {
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        if let Some((delim, _)) = text_box_open(t) {
            // 开启行本身参与（`变量:"""` 要收集变量名）；内容行跳过。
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

/// 本词库内可静态确认「已声明」的变量集合。
#[derive(Default)]
struct VarScope {
    names: HashSet<String>,
    /// 动态键声明的前缀（`var AT%n%` → `AT`）：以该前缀开头的变量视为已声明。
    dyn_prefixes: Vec<String>,
    /// 存在无法静态枚举的变量来源（`$设置系统变量$` / `继承`），放宽为不报未定义。
    allow_unknown: bool,
}

impl VarScope {
    fn declare(&mut self, key: &str) {
        let key = key.trim();
        if key.is_empty() || key.starts_with('.') || key.starts_with('*') || key.contains("->") {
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

    /// 声明 `[函数]名(参数)` 的参数变量：命名参数与 `参数1..N`。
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
            // `N..`：下限 N 个参数。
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

/// 块头保留名：`如果:` / `匹配:` / `JSON:k={}` 等会被 `lex_assign` 误认成赋值。
fn is_block_key(key: &str) -> bool {
    matches!(
        key,
        "如果"
            | "否则如果"
            | "否则"
            | "匹配"
            | "循环"
            | "遍历"
            | "死循环"
            | "判断循环"
            | "try"
            | "JSON"
            | "执行函数"
            | "函数"
            | "测试"
    )
}

fn collect_var_scope(lines: &[String]) -> VarScope {
    let mut s = VarScope::default();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        // 无法静态枚举的变量来源：设置系统变量 / 继承子词库。
        if t.contains("$设置系统变量") || (t.contains("继承") && t.contains("$执行词库")) {
            s.allow_unknown = true;
        }
        // 循环 / 遍历 / try / JSON 框头（Nebula2 冒号写法与显式框写法都认）。
        let loop_rest = t
            .strip_prefix("循环:")
            .or_else(|| t.strip_prefix("循环>"));
        let each_rest = t
            .strip_prefix("遍历:")
            .or_else(|| t.strip_prefix("遍历>"));
        let forever_rest = t
            .strip_prefix("死循环:")
            .or_else(|| t.strip_prefix("死循环>"));
        if let Some(rest) = loop_rest {
            if let Some((name, _)) = rest.split_once('=') {
                s.declare(name);
            }
        } else if let Some(rest) = each_rest {
            if let Some((names, _)) = rest.split_once('=') {
                for n in names.split(',') {
                    s.declare(n);
                }
            }
        } else if let Some(rest) = forever_rest {
            let name = rest.trim();
            if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                s.declare(name);
            }
        } else if let Some(rest) = t.strip_prefix("try:") {
            s.declare(rest);
        } else if let Some(rest) = t.strip_prefix("JSON>") {
            if let Some((name, _)) = rest.split_once('=') {
                s.declare(name);
            }
        } else if let Some(rest) = t.strip_prefix("JSON:") {
            if let Some((name, _)) = rest.split_once('=') {
                s.declare(name);
            }
        }
        // 词条头：参数规则 + 传出变量（`[函数]名->变量1,变量2`）。
        if t.starts_with('[') {
            let (_, _, param, rest) = parse_trigger_prefix(t);
            if !param.is_empty() {
                s.declare_param_rule(&param);
            }
            if let Some((_, outs)) = rest.split_once("->") {
                for n in outs.split(',') {
                    s.declare(n);
                }
            }
        }
        // 赋值行（含 let / var / const）。
        if let Some(a) = crate::syntax::lex_assign(t) {
            if !a.key.is_empty() && !is_block_key(&a.key) {
                s.declare(&a.key);
            }
        }
    });
    s
}

/// 系统注入 / 保留变量：不需要在词库里声明。
///
/// 覆盖引擎与各类机器人 / 服务端库的注入变量（QQ、NapCat、云湖、飞书、WS、HTTP 等）；
/// 外部插件注入的变量若不在名单内，可用头部指令 `//@关闭未定义检查` 整体关闭。
fn is_system_var(name: &str) -> bool {
    if name.starts_with('_') || name.ends_with('_') {
        return true;
    }
    if matches!(
        name,
        "自己"
            | "触发"
            | "触发词"
            | "报错"
            | "应用目录"
            | "库名"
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

/// 从 `%...%` 段里取出「变量基名」；成员访问取点号前的实例名。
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

/// 返回一行里的（字节下标, `%...%` 段内容）。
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

/// 是否为库目录（`pkg/<库名>/...`）内的词库：库依赖宿主 / 引擎注入的变量较多，
/// 未定义变量检查只在普通词库启用，避免大量误报。
fn is_library_path(path: &str) -> bool {
    let p = path.replace('\\', "/");
    p.contains("/pkg/") || p.starts_with("pkg/")
}

fn check_undefined_vars(
    lines: &[String],
    scope: &VarScope,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if scope.allow_unknown {
        return;
    }
    let mut reported: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        for (pos, seg) in var_refs(t) {
            let Some(name) = var_base_name(&seg) else {
                continue;
            };
            if is_system_var(name) || scope.has(name) || !reported.insert(name.to_string()) {
                continue;
            }
            let mut msg = format!(
                "`%{}%` 在本词库内没有声明或赋值：运行期会原样输出 `%{}%`；若来自其他执行链路，请先显式赋值（库内可读库模块变量 / 用 `$线程变量$`）",
                name, name
            );
            // 拼写纠错：最接近的已声明变量名（只差 1~2 个字符时提示）。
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
///
/// 保守策略（宁可漏报，不误报）：
/// - 参数、传出变量（`[函数]名->出参`）、系统变量、成员（`.名`）、指针（`*名`）、
///   动态名（含 `%`）、`->` 链赋值不参与；
/// - 变量名只要在本文件以独立 token 出现（`%名%` / `$变量文本 名$` / `$临时读 名$` 等）就视为已引用；
/// - 存在 `$执行词库$`（子词库继承调用方变量快照）时整体跳过；
/// - 库文件（`pkg/`）只查普通词条：跳过头部、`[内部]` 事件词条与模块初始化词条
///   （`初始化` / `库初始化::…`），这些位置的变量会被同库其他文件读写，不能按单文件判死；
/// - `忽` 是约定的丢弃变量（`忽:$!...$`），不判死；
/// - 与未定义检查同一逃生口：头部 `//@关闭未定义检查` / `//@宽松检查` 整体关闭。
fn check_unused_vars(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    if lines.iter().any(|l| {
        let t = l.trim();
        t.contains("$执行词库") || t.contains("$执行词库文件")
    }) {
        return;
    }
    // 库文件：头部与模块初始化词条的行号（其中的变量可能被同库其他文件引用）。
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
                    || (matches!(category.as_str(), "函数" | "公开函数" | "私有函数")
                        && class.is_empty()
                        && (name == "初始化" || name.starts_with("库初始化::")));
            }
            if in_excluded_entry {
                excluded.insert(idx);
            }
        });
    }
    // 参数与传出变量是接口的一部分：允许只赋不读。
    let mut skip: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        if !t.starts_with('[') {
            return;
        }
        let (_, _, param, rest) = parse_trigger_prefix(t);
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
        if let Some((_, outs)) = rest.split_once("->") {
            for n in outs.split(',') {
                skip.insert(n.trim().to_string());
            }
        }
    });

    // 赋值点（首次出现的行用于报点）与赋值行数。
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut assigned: HashMap<String, usize> = HashMap::new();
    for_each_code_line(lines, |idx, raw| {
        if excluded.contains(&idx) {
            return;
        }
        let Some(a) = crate::syntax::lex_assign(raw.trim()) else {
            return;
        };
        let key = a.key.trim();
        if key.is_empty()
            || key.starts_with('.')
            || key.starts_with('*')
            || key.contains('%')
            || key.contains("->")
            || is_block_key(key)
            || key.chars().all(|c| c.is_ascii_digit())
        {
            return;
        }
        first.entry(key.to_string()).or_insert(idx);
        *assigned.entry(key.to_string()).or_default() += 1;
    });

    // 引用次数：独立 token（字母 / 数字 / 下划线连续段）出现次数；赋值行自身也计一次。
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
        if name == "忽" || skip.contains(name) || is_system_var(name) {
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

/// 收集本词库可静态确认的可调用名：词条函数、函数框变量、函数指针变量。
fn collect_known_funcs(
    chajian_text: &HashMap<String, Vec<Arc<BuildDic>>>,
    lines: &[String],
) -> HashSet<String> {
    let mut names: HashSet<String> = HashSet::new();
    for list in chajian_text.values() {
        for f in list {
            let name = f.trigger.split("->").next().unwrap_or("").trim();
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
            // 函数框变量：`k:函数>` / `k:[函数]`（Nebula2 头）；
            // 函数指针变量：`k:$指针 文件 函数$`。
            if v.starts_with("函数>")
                || v.starts_with("[函数")
                || v.starts_with("执行函数>")
                || v.starts_with("$指针 ")
                || v.starts_with("$指针$")
            {
                names.insert(a.key.clone());
            }
        }
    });
    names
}

/// 内置 / 语法层特判的调用名（不经 `funcs` 注册表也要放行）。
fn is_system_call(name: &str) -> bool {
    matches!(
        name,
        "new"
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
            | "指针"
            | "设置系统变量"
            | "全局变量"
            | "线程变量"
            | "插件变量"
            | "临时写"
            | "临时读"
            | "重定向触发词"
            | "继续执行"
            | "跳行"
            | "回调"
            | "STOP"
    )
}

/// 返回一行里所有 `$...$` 段的内层文本与起始字节下标（不处理嵌套）。
fn dollar_spans(line: &str) -> Vec<(usize, String)> {
    let b = line.as_bytes();
    let mut marks: Vec<usize> = Vec::new();
    for i in 0..b.len() {
        if b[i] != b'$' {
            continue;
        }
        // `:$:` 赋值算子的 `$` 不是段边界。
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
    warnings: &mut Vec<BuildWarning>,
) {
    let mut reported: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if t.starts_with(">") {
            return;
        }
        for (pos, inner) in dollar_spans(t) {
            let Some(first) = inner.split_whitespace().next() else {
                continue;
            };
            // 动态名 / 方法调用 / 表达式 / 转义串：不做静态判断。
            if first.is_empty()
                || first.contains('.')
                || first.contains('%')
                || !first.chars().all(|c| c.is_alphanumeric() || c == '_')
                || first.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                continue;
            }
            if is_system_call(first)
                || known.contains(first)
                || crate::funcs::has_func(first)
                || !reported.insert(first.to_string())
            {
                continue;
            }
            let target = first.strip_prefix('!').unwrap_or(first);
            let mut msg = format!(
                "`${}$` 既不是本词库函数，也不是内置函数：运行期会原样输出 `$...$`；动态函数名 / 插件扩展函数可忽略本提示",
                first
            );
            // 拼写纠错：本词库函数 + 内置函数里最接近的名字。
            let mut cands: Vec<String> = known.iter().cloned().collect();
            cands.extend(crate::funcs::list_funcs().into_iter().map(|(n, _)| n));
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
///
/// 只收 `[函数]名(参数)` / `[公开函数]名(参数)`（含缩写）这类**全局函数**：
/// 类方法走 `$.类 方法$`，不按名字调用，不参与按名实参检查。
/// 同名可以有多条声明（按参数个数重载），所以每个名字保留全部声明。
fn collect_local_arity(lines: &[String]) -> HashMap<String, Vec<(usize, bool)>> {
    let mut out: HashMap<String, Vec<(usize, bool)>> = HashMap::new();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        if !t.starts_with('[') {
            return;
        }
        let (category, class, param, name) = parse_trigger_prefix(t);
        if !matches!(category.as_str(), "函数" | "公开函数" | "私有函数") || !class.is_empty() {
            return;
        }
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let sig = match crate::inputs::parse_param_spec(&param).max {
            // 无上限（`..`）：不检查上限。
            None => (0, true),
            Some(max) => (max, false),
        };
        out.entry(name.to_string()).or_default().push(sig);
    });
    out
}

/// 实参个数检查：`$函数 参数...$` 超过声明上限时运行期会报「参数数量错误」。
///
/// 与 `interp::run_func_indexed` 保持同一判定（只看上限，不足上限由函数体自行处理）；
/// `::` 原样赋值行里的 `$...$` 不会执行，跳过。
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
            if a.op.v_type() == 5 {
                return;
            }
        }
        for (start, end) in crate::interp::func_spans(t) {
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
            // 与运行期 `run_func_indexed` 一致：同名取首个声明，超出上限即报参数数量错误。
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
                    "`${}$` 传了 {} 个参数，但声明最多 {} 个：运行期会报「参数数量错误」（声明处写 `[函数]名(参数)`）",
                    name, argc, max
                ),
            ));
        }
    });
}

/// `[...]` 里的内容是否形如正则字符类（`0-9` / `1-9` / `^0-9` 等）。
fn looks_like_char_class(inner: &str) -> bool {
    let s = inner.strip_prefix('^').unwrap_or(inner).trim();
    if s.len() < 3 || !s.contains('-') {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && s.chars().any(|c| c.is_ascii_digit())
}

/// 正则字符类陷阱检查：`[0-9]` 这类内容会被 `[...]` 算术求值成 `-9`。
///
/// 只报「确实会被求值」的段（[`crate::interp::is_safe_arith`]）；`::` 原样赋值跳过。
fn check_regex_char_class(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.contains('[') {
            return;
        }
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op.v_type() == 5 {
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
            if looks_like_char_class(inner) && crate::interp::is_safe_arith(inner) {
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

/// 编译词库源码为 `BuildValue`。
pub fn build_dic(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut warnings: Vec<BuildWarning> = Vec::new();
    // 词条定义文件所属库（`pkg/<库名>/…`，含库内子包）：随词条落库，运行期据此挂模块作用域，
    // 使库内子包被用户词库引入后也能读写库初始化声明的模块级变量（Python 模块变量语义）。
    let source_lib: Option<Arc<str>> = crate::runner::lib_name_of_path(dic_path).map(Arc::from);
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(dic_path));
    let mut resources: HashMap<String, crate::value::Value> = HashMap::new();
    let once_resources: HashSet<String> = HashSet::new();
    // None=关闭；Some(once) 表示处于 //@资源(false) / //@一次性资源(true) 的多行资源块中。
    let mut resource_block: Option<bool> = None;
    let mut dic_text: Vec<Arc<BuildDic>> = Vec::new();
    let mut chajian_text: HashMap<String, Vec<Arc<BuildDic>>> = HashMap::new();
    let mut class_text: HashMap<String, ClassBuild> = HashMap::new();

    let mut dic_trigger = String::new();
    let mut dic_trigger_line: i64 = 0;
    let mut dic_texts: Vec<String> = Vec::new();
    let mut dic_text_line_nums: Vec<i64> = Vec::new();

    let mut neibu = false;
    let mut special = String::new();
    let mut build_category = String::new();

    let mut chajian = false;
    let mut runheadtext: Vec<String> = Vec::new();
    let mut runhead_line_nums: Vec<i64> = Vec::new();
    let mut runhead;
    let mut zhushi = false;
    let mut duohang = false;
    let mut class_n = String::new();
    let mut f_run_all = false;
    let mut suojin = false;
    let mut f_header_name = String::new();
    let mut f_param_rule = String::new();

    let mut pending_comment: Vec<String> = Vec::new();
    let mut current_func_desc = String::new();

    let lines_num = lines.len().saturating_sub(1);

    // 头部区域判定：第一个**不在未闭合块内**的空行是边界（块内允许空行）。
    let header_blank = crate::syntax::first_blank_outside_block(lines);
    let has_blank = header_blank.is_some();
    runhead = false;
    if let Some(i) = header_blank {
        runhead = i > 0;
    }
    if !has_blank && first_head_like_line(lines) {
        runhead = true;
    }
    // Nebula2（缩进语法）是默认；只有头部写 `//@Nebula` 时才切回旧语法。
    let indent_if = !lines
        .iter()
        .any(|l| crate::syntax::is_legacy_syntax_directive(l));

    // 报错：`#引入=` 已移除，统一改用 `$引入 目标$`。
    {
        let head_end = header_blank.unwrap_or(lines.len());
        let mut in_block_comment = false;
        for (i, raw) in lines.iter().take(head_end).enumerate() {
            let t = raw.trim();
            if in_block_comment {
                if t.contains("*/") {
                    in_block_comment = false;
                }
                continue;
            }
            if t.starts_with("/*") {
                if !t.contains("*/") {
                    in_block_comment = true;
                }
                continue;
            }
            if t.starts_with("//") {
                continue;
            }
            if t.starts_with("#引入=") {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::LEGACY_IMPORT_REMOVED,
                    "error",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(raw),
                    "`#引入=` 已移除，请改用 `$引入 目标$`",
                ));
            }
        }
    }
    // 头部 / 正文各自的块深度跟踪器：空行在未闭合块内不结束头部 / 词条。
    let mut head_tracker = crate::syntax::BlockTracker::new();
    let mut body_tracker = crate::syntax::BlockTracker::new();

    // 告警：头部（首个空行之前）内若出现词条定义行（[函数]/[内部]/[类…]），该定义会被并入
    // 头部中间件、不会被注册为独立词条。此处额外给出编译期告警，
    // 便于排查「函数未注册」类问题。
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
            if is_entry_definition_line(raw) {
                warnings.push(BuildWarning::new(
                    crate::diagnostic::code::HEADER_ENTRY_DEF,
                    "warning",
                    dic_path,
                    (i + 1) as i64,
                    crate::diagnostic::indent_column(raw),
                    "词条定义位于文件头部（第一个块外空行之前），会被并入 头部 而不注册为独立词条；如需注册为词条，请在文件开头留一个空行",
                ));
            }
        }
    }

    // 告警：文本框（`"""` / `'''`）内容若是合法 JSON 对象/数组，建议改用新建 JSON 框。
    warn_text_box_json(lines, dic_path, &mut warnings);

    // 报错：`循环>` 必须携带 `=` 指定次数（不带 `=` 的死循环已禁止）。
    check_loop_count_required(lines, dic_path, &mut warnings);

    // 报错：`$...$` 函数段未闭合（缺结尾 `$`，会退化成普通文本）。
    check_unclosed_dollar(lines, dic_path, &mut warnings);

    // 报错：`>终止` 不接受文案（带文案请改用 `>返回 文案`）。
    check_stop_with_text(lines, dic_path, &mut warnings);

    // 报错：函数头旧写法 `[函数=规则]名称` 已移除；括号内只允许命名参数。
    check_func_header_params(lines, dic_path, &mut warnings);

    // 报错：Nebula2 冒号块头（`循环:` / `try:` / `JSON:` …）不能当赋值键。
    if !indent_if {
        check_reserved_block_keys(lines, dic_path, &mut warnings);
    }

    for dic_i in 0..lines.len() {
        let mut line = lines[dic_i].clone();
        if indent_if {
            // 缩进有语义：只把纯空白行归一为空行，其余保留行首缩进待归一化。
            if line.trim().is_empty() {
                line.clear();
            }
        } else if !line.is_empty() && !suojin {
            line = trim_left_ws(&line);
        }
        // 分类判定用「去掉行首缩进」的视图；Nebula2 模式下正文行仍保留原始缩进，
        // 供 `normalize_indent_if` 切分块边界。
        let tline = if indent_if {
            line.trim()
        } else {
            line.as_str()
        };

        // 块注释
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

        // 多行 //@资源 / //@一次性资源 块：指令单独一行后，后续「变量名:路径」行逐个声明资源。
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

        // 注释行与预编译指令（`//` 单独一行也是空注释，不能当正文输出）
        if tline.starts_with("//") {
            match tline {
                "//@关闭缩进" => suojin = true,
                "//@启用缩进" => suojin = false,
                _ => {}
            }
            if let Some(rest) = tline.strip_prefix("//@函数头=") {
                f_header_name = rest.to_string();
            }
            if tline == "//@资源" || tline == "//@一次性资源" {
                resource_block = Some(tline == "//@一次性资源");
            }
            if !tline.starts_with("//@") {
                let content = tline[2..].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            }
            continue;
        }

        // 头部区域
        if runhead {
            if let Some((var_name, target)) = parse_import_line(tline) {
                match stack.load_import(dic_path, &target, &f_header_name) {
                    Ok(li) => {
                        if !var_name.is_empty() && !li.is_dir {
                            // 赋予值形式：变量:$引入 目标$ → 导入全部函数组成包并返回实例
                            class_text.insert(
                                var_name.clone(),
                                ClassBuild {
                                    funcs: li.value.dic_funcs.clone(),
                                    fn_map: HashMap::new(),
                                },
                            );
                            runheadtext.push(format!("{}:$new {}$", var_name, var_name));
                            runhead_line_nums.push((dic_i + 1) as i64);
                        } else {
                            for (k, v) in li.value.dic_funcs.iter() {
                                chajian_text
                                    .entry(k.clone())
                                    .or_default()
                                    .extend(v.iter().cloned());
                            }
                            for (k, c) in li.value.class.iter() {
                                class_text.entry(k.clone()).or_insert_with(|| ClassBuild {
                                    funcs: (*c.dic_funcs).clone(),
                                    fn_map: (*c.fn_map).clone(),
                                });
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
                // 块内空行是合法换行，不结束头部；原样保留到中间件正文。
                if head_tracker.is_open_at_blank(crate::syntax::next_code_line(lines, dic_i + 1)) {
                    runheadtext.push(String::new());
                    runhead_line_nums.push((dic_i + 1) as i64);
                    continue;
                }
                runhead = false;
                continue;
            }
            if tline.starts_with("#引入=") {
                // 已在上方报 `NEB0012`；不再作为中间件正文执行。
                continue;
            }
            head_tracker.feed(&line);
            runheadtext.push(line.clone());
            runhead_line_nums.push((dic_i + 1) as i64);
            continue;
        }

        // 正文
        // 块内空行属于正文内容，不结束词条（不再依赖 `#{`…`}#` / `<?n`…`?>`）。
        let blank_in_block = line.is_empty()
            && body_tracker.is_open_at_blank(crate::syntax::next_code_line(lines, dic_i + 1));
        if !line.is_empty()
            || blank_in_block
            || (line.is_empty() && duohang)
            || (line.is_empty() && f_run_all)
        {
            if !dic_trigger.is_empty() {
                if f_run_all {
                    if tline == "}#" {
                        f_run_all = false;
                    } else {
                        dic_texts.push(line.clone());
                        dic_text_line_nums.push((dic_i + 1) as i64);
                    }
                } else {
                    if !duohang && tline == "<?n" {
                        duohang = true;
                        continue;
                    }
                    if duohang && tline == "?>" {
                        duohang = false;
                    } else {
                        dic_texts.push(line.clone());
                        dic_text_line_nums.push((dic_i + 1) as i64);
                        // 包装器内部不参与块深度跟踪（空行已被包装器放行）。
                        if !duohang && !f_run_all && !line.is_empty() {
                            body_tracker.feed(&line);
                        }
                    }
                }
            } else {
                dic_trigger = tline.to_string();
                dic_trigger_line = (dic_i + 1) as i64;

                let (category, class, param, rest) = parse_trigger_prefix(tline);
                match category.as_str() {
                    "函数" | "公开函数" | "私有函数" => {
                        chajian = true;
                        class_n = class;
                        build_category = category.clone();
                        f_param_rule = param;
                        dic_trigger = if !f_header_name.is_empty() {
                            format!("{}{}", f_header_name, rest)
                        } else {
                            rest
                        };
                    }
                    "内部" => {
                        neibu = true;
                        class_n = class;
                        build_category = "内部".to_string();
                        dic_trigger = rest;
                    }
                    "" => {}
                    _ => {
                        special = category.clone();
                        class_n = class;
                        build_category = category;
                        dic_trigger = rest;
                    }
                }

                if build_category == "函数" || build_category == "公开函数" {
                    current_func_desc = pending_comment.join("\n");
                } else {
                    current_func_desc.clear();
                }
                pending_comment.clear();

                if let Some(stripped) = dic_trigger.strip_suffix(" #{") {
                    f_run_all = true;
                    dic_trigger = stripped.to_string();
                }
            }
        }

        if !dic_trigger.is_empty() {
            if line.is_empty() && f_run_all {
                continue;
            }
            if line.is_empty() && duohang {
                continue;
            }
            // 块内空行不结束词条；只有块外空行或文件结束才是边界。
            if line.is_empty() && blank_in_block && dic_i != lines_num {
                continue;
            }
            if line.is_empty() || dic_i == lines_num {
                let (text, line_nums) = if indent_if {
                    normalize_indent_body(
                        &dic_texts,
                        &dic_text_line_nums,
                        dic_trigger_line,
                        dic_path,
                        &mut warnings,
                    )
                } else {
                    (dic_texts.clone(), dic_text_line_nums.clone())
                };
                let item = Arc::new(BuildDic {
                    trigger: dic_trigger.clone(),
                    text,
                    line_nums,
                    param_rule: f_param_rule.clone(),
                    desc: current_func_desc.clone(),
                    trigger_line: dic_trigger_line,
                    owner: None,
                    source_lib: source_lib.clone(),
                    // 「私有全局函数」= `[函数]X`（无类名）且非生命周期钩子。
                    // 带类名的 `[函数:类]` 由类的私有语义负责，不在此列。
                    private: build_category == "函数"
                        && class_n.is_empty()
                        && dic_trigger != crate::model::INIT_TRIGGER,
                    auto_import: false,
                    indent_if,
                    compiled: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
                    compiled_lines: Arc::new(std::sync::Mutex::new(
                        crate::model::CompiledBody::None,
                    )),
                    var_needs: std::sync::OnceLock::new(),
                    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                    jit: Arc::new(Default::default()),
                });
                if neibu {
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
                    dic_text.push(item);
                }
                dic_trigger.clear();
                dic_trigger_line = 0;
                class_n.clear();
                build_category.clear();
                f_param_rule.clear();
                current_func_desc.clear();
                dic_texts.clear();
                dic_text_line_nums.clear();
                body_tracker = crate::syntax::BlockTracker::new();
            }
        }
    }

    // 头部中间件：中间件只能写在文件头部（`[f]中间件` 已移除，按普通私有函数处理）。
    if !runheadtext.is_empty() {
        let (text, line_nums) = if indent_if {
            normalize_indent_body(
                &runheadtext,
                &runhead_line_nums,
                runhead_line_nums.first().copied().unwrap_or(0),
                dic_path,
                &mut warnings,
            )
        } else {
            (runheadtext, runhead_line_nums)
        };
        let head = Arc::new(BuildDic {
            trigger: HEADER_TRIGGER.to_string(),
            text,
            line_nums,
            param_rule: String::new(),
            desc: String::new(),
            trigger_line: 0,
            owner: None,
            source_lib: source_lib.clone(),
            private: false,
            auto_import: false,
            indent_if,
            compiled: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
            compiled_lines: Arc::new(std::sync::Mutex::new(
                crate::model::CompiledBody::None,
            )),
            var_needs: std::sync::OnceLock::new(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit: Arc::new(Default::default()),
        });
        chajian_text
            .entry("函数".to_string())
            .or_default()
            .push(head);
    }

    // 自动引入库（引擎 / 插件内嵌自带库，如 `assets/lib/*.n`）：函数 / 类并入本词库，任何词库可直接调用。
    // 在最后并入 → 词库自身定义与显式 `$引入` 的同名函数优先（函数查找取首个命中）。
    for lib in crate::imports::auto_import_values() {
        for (category, funcs) in lib.dic_funcs.iter() {
            let list = chajian_text.entry(category.clone()).or_default();
            for f in funcs {
                // 库的生命周期词条（`初始化` / 头部 / 库初始化）不并入，避免替别的词库跑初始化。
                if crate::model::is_merge_reserved(&f.trigger) {
                    continue;
                }
                // 私有全局函数（`[函数]`，无类名）不并入；仅 `[公开函数]` 类别对外暴露。
                if category == "函数" {
                    continue;
                }
                if !list.iter().any(|x| x.trigger == f.trigger) {
                    // 标记来源为自动引入库：运行时据此把调用方局部变量表透传给
                    // 其中的执行器快捷函数（`执行词库` / `执行词库文件`）。
                    let mut e = (**f).clone();
                    e.auto_import = true;
                    list.push(Arc::new(e));
                }
            }
        }
        for (name, cls) in lib.class.iter() {
            // 注入原生类由下方 `injected_classes()` 统一补入，不从库快照搬运：
            // 否则 `clear_injected_classes()` 后残留的 fn_map 会阻塞编译缓存序列化。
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
        // 库自身的报错（越界 / 引入失败等）透传给使用它的词库，便于排查。
        warnings.extend(lib.warnings.iter().filter(|w| w.level == "error").cloned());
    }

    // 插件注入的原生类（如库加载器登记的 `机器人`）：任何词库都能 `$new <类名>$` 后调用其方法。
    // `or_insert_with` ⇒ 词库 / 库自身定义的同名类优先，注入类只做兜底（无 `$引入` 也可用）。
    for (name, methods) in crate::imports::injected_classes() {
        class_text.entry(name).or_insert_with(|| ClassBuild {
            funcs: HashMap::new(),
            fn_map: methods,
        });
    }

    // 撞名编译告警：显式 `$引入 <库名>$` 带入的**私有全局函数**（`[函数]`，owner=Some）
    // 若与引入方自身（owner=None）的同名 `函数`/`公开函数` 冲突 —— 私有函数运行时按 owner
    // 过滤不外泄，故 `$同名$` 命中的是引入方自身的定义，提示用户注意。
    warnings.extend(crate::imports::lib_private_conflict_warnings(
        &chajian_text,
        dic_path,
    ));

    // 静态检查（warning）：未定义变量 / 未定义函数。
    // 这两类错误在运行期都是「静默原样输出」，拼写错误很难发现；这里提前暴露。
    // 逃生口：头部写 `//@关闭未定义检查` 整体关闭；库（pkg/）不检查变量（大量依赖宿主注入）。
    let loose = lines.iter().any(|l| {
        let t = l.trim();
        t == "//@关闭未定义检查" || t == "//@宽松检查"
    });
    if !loose {
        let var_scope = collect_var_scope(lines);
        // 未定义检查：库内大量依赖宿主注入，只对普通词库启用。
        if !is_library_path(dic_path) {
            check_undefined_vars(lines, &var_scope, dic_path, &mut warnings);
        }
        // 死代码：库文件只查普通词条（头部 / 模块初始化除外），变量来源无法静态枚举时跳过。
        if !var_scope.allow_unknown {
            check_unused_vars(lines, dic_path, &mut warnings);
        }
    }
    // 扩展函数由插件在运行期注入，名字不可静态枚举：出现扩展加载痕迹时跳过函数检查。
    let has_ext = lines.iter().any(|l| {
        let t = l.trim();
        t.starts_with("//@扩展") || t.contains("$加载扩展") || t.contains("$插件变量")
    });
    // `$引入 <库名>$`（纯库名，不带路径 / .n）：库的公开函数在运行期登记，编译期不可见。
    let has_lib_import = lines.iter().any(|l| {
        match crate::syntax::parse_import_line(l.trim()) {
            Some((_, target)) => {
                !target.contains(".n")
                    && !target.contains('/')
                    && !target.contains('\\')
                    && !target.starts_with('@')
            }
            None => false,
        }
    });
    if !loose && !has_ext && !has_lib_import {
        let known_funcs = collect_known_funcs(&chajian_text, lines);
        check_undefined_funcs(lines, &known_funcs, dic_path, &mut warnings);
    }
    if !loose {
        // 实参个数：只依赖本词库的函数声明，与外部注入无关，始终检查。
        check_too_many_args(lines, &collect_local_arity(lines), dic_path, &mut warnings);
        // 字符串化表达式的 `[0-9]` 陷阱：编译期提前暴露，运行期语义保持不变。
        check_regex_char_class(lines, dic_path, &mut warnings);
    }

    // 组装 Class
    let mut class: HashMap<String, Arc<DicClass>> = HashMap::new();
    for (name, cb) in class_text {
        let local_value = Val::arc();
        // 显式携带类名（供继承/私有判定用，避免靠 dic_funcs 的 Arc 同一性反查）。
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

    let has_classes = !class.is_empty();
    // `_继承_` 为引擎保留变量：与 `BuildValue::new` 一致，构建时登记静态槽。
    let _ = crate::value::intern("_继承_");
    BuildValue {
        dic: dic_text,
        dic_funcs: chajian_text,
        class,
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
        sandbox_funcs: HashSet::new(),
        sandbox_allow: HashSet::new(),
        indent_if,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        build_dic("测试.n", &src.lines().map(|s| s.to_string()).collect::<Vec<_>>()).warnings
    }

    fn has_code(warnings: &[BuildWarning], code: &str) -> bool {
        warnings.iter().any(|w| w.code == code)
    }

    /// 只报告从未声明 / 赋值的变量；参数、成员、系统变量不误报。
    #[test]
    fn undefined_var_warns_once_and_skips_known_names() {
        let src = r#"a:1

[函数]测试(甲,乙)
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

[函数]已知
好

[函数]入口
$已知$
$JSON解析 1$
$实例.方法 1$
$框$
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

    /// `$设置系统变量$` / 继承场景无法静态枚举变量来源：整体放行，避免误报。
    #[test]
    fn dynamic_variable_sources_disable_check() {
        let src = "$设置系统变量 业务状态 开启$\n\n[函数]入口\n%业务状态%\n";
        let w = build(src);
        assert!(!has_code(&w, crate::diagnostic::code::UNDEFINED_VAR));
    }

    /// 死代码：只赋不读的变量报一次 UNUSED_VAR；参数 / 传出变量 / 已引用变量不报。
    #[test]
    fn unused_var_warns_once_and_skips_params_outs() {
        let src = r#"已用:1

[函数]入口(甲)->出参
未用:2
出参:3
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

    /// 变量名以独立 token 出现在动态读取处（`$临时读 名$`）时，不报死代码。
    #[test]
    fn unused_var_skips_dynamic_name_mentions() {
        let src = "[函数]入口\n动态:1\n$临时读 动态$\n";
        let w = build(src);
        assert!(!has_code(&w, crate::diagnostic::code::UNUSED_VAR));
    }

    /// `$执行词库$` 会把调用方变量快照交给子词库：整体跳过死代码检查。
    #[test]
    fn exec_dic_disables_unused_check() {
        let src = "[函数]入口\n留着:1\n$执行词库 子.n$\n";
        let w = build(src);
        assert!(!has_code(&w, crate::diagnostic::code::UNUSED_VAR));
    }

    /// 库文件：头部 / `[内部]` 事件词条 / 模块初始化词条的赋值不判死（可能被同库其他文件引用），
    /// 普通词条照查。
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
            "死变量:3",
            "%参数1%",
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
}
