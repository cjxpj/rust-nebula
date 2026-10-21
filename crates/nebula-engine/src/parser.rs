//! 词库源码（`.n`）解析：把源码行编译为 `BuildValue`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::imports::ImportStack;
use crate::model::{BuildDic, BuildValue, BuildWarning, DicClass, MIDDLEWARE_TRIGGER};
use crate::util::val_text_test;
use crate::value::Val;

fn trim_left_ws(line: &str) -> String {
    line.trim_start_matches([' ', '\t']).to_string()
}

use crate::syntax::is_entry_definition_line;
/// 头部判定 / 触发词前缀 / 引入行解析统一由 [`crate::syntax`] 提供（文法唯一实现）。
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

/// Nebula2归一化，并把缩进诊断并入编译告警。
fn normalize_indent_body(
    text: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) -> (Vec<String>, Vec<i64>) {
    let (out, nums, issues) = crate::syntax::normalize_indent_if(text, line_nums, fallback_line);
    for it in issues {
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::INDENT_IF_INDENT,
            "error",
            dic_path,
            it.line,
            1,
            it.text,
        ));
    }
    (out, nums)
}

/// 编译词库源码为 `BuildValue`。
pub fn build_dic(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut warnings: Vec<BuildWarning> = Vec::new();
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
                    "词条定义位于文件头部（第一个块外空行之前），会被并入 中间件 而不注册为独立词条；如需注册为词条，请在文件开头留一个空行",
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
                    // 「私有全局函数」= `[函数]X`（无类名）且非生命周期钩子。
                    // 带类名的 `[函数:类]` 由类的私有语义负责，不在此列。
                    private: build_category == "函数"
                        && class_n.is_empty()
                        && dic_trigger != crate::model::INIT_TRIGGER
                        && dic_trigger != crate::model::MIDDLEWARE_TRIGGER,
                    auto_import: false,
                    indent_if,
                    compiled: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
                    compiled_lines: Arc::new(std::sync::Mutex::new(
                        crate::model::CompiledBody::None,
                    )),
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

    // 头部中间件
    if !runheadtext.is_empty() {
        let has_middleware = chajian_text
            .get("函数")
            .map(|v| v.iter().any(|f| f.trigger == MIDDLEWARE_TRIGGER))
            .unwrap_or(false);
        if has_middleware {
            warnings.push(BuildWarning::new(
                crate::diagnostic::code::HEADER_MIDDLEWARE_OVERRIDDEN,
                "warning",
                dic_path,
                runhead_line_nums.first().copied().unwrap_or(0),
                1,
                "头部中间件 与 [f]中间件 二选一：已定义 [f]中间件，头部中间件被覆盖忽略",
            ));
        } else {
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
                trigger: MIDDLEWARE_TRIGGER.to_string(),
                text,
                line_nums,
                param_rule: String::new(),
                desc: String::new(),
                trigger_line: 0,
                owner: None,
                private: false,
                auto_import: false,
                indent_if,
                compiled: Arc::new(std::sync::Mutex::new(crate::model::CompiledBody::None)),
                compiled_lines: Arc::new(std::sync::Mutex::new(
                    crate::model::CompiledBody::None,
                )),
            });
            chajian_text
                .entry("函数".to_string())
                .or_default()
                .push(head);
        }
    }

    // 自动引入库（引擎 / 插件内嵌自带库，如 `assets/lib/*.n`）：函数 / 类并入本词库，任何词库可直接调用。
    // 在最后并入 → 词库自身定义与显式 `$引入` 的同名函数优先（函数查找取首个命中）。
    for lib in crate::imports::auto_import_values() {
        for (category, funcs) in lib.dic_funcs.iter() {
            let list = chajian_text.entry(category.clone()).or_default();
            for f in funcs {
                // 库的生命周期词条（`初始化` / `中间件` / 库初始化）不并入，避免替别的词库跑初始化。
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

    BuildValue {
        dic: dic_text,
        dic_funcs: chajian_text,
        class,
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
