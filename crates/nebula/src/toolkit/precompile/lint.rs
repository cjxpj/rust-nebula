//! 词库静态检查（T3）：危险内置、SQL 拼接、凭据、递归与错误吞噬等。

use std::collections::HashSet;

/// 诊断级别。初始规则均为警告，CLI 的 --deny 可提升为错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

/// 一条 lint 规则的元数据。
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    pub code: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    pub severity: Severity,
}

/// 首批 T3 规则。编号稳定，新增规则只追加，不复用旧编号。
pub const RULES: &[Rule] = &[
    Rule {
        code: "T3-001",
        title: "危险进程或动态执行",
        help:
            "优先使用 $启动进程$（argv，不经 shell）；动态执行目标要做白名单，禁止拼接不可信输入。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-002",
        title: "SQL 中直接插值变量",
        help:
            "改用 $连接.查询$ / $连接.执行$ 的 ? 或 :name 参数绑定，不要把用户输入拼进 SQL 文本。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-003",
        title: "Cookie 安全属性被关闭",
        help: "保留默认的 HttpOnly 与 Secure；确有兼容需求时在行尾用 lint-disable-line 记录原因。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-004",
        title: "疑似硬编码凭据",
        help: "密钥、令牌与密码应来自 secret://file/... 或 $配置密钥$，不要写进词库。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-005",
        title: "递归缺少终止条件",
        help: "递归函数至少需要一个 如果/匹配/循环 分支或显式 返回/终止；否则会撞到调用层级上限。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-006",
        title: "错误被吞掉",
        help: "在 try 块内读取错误变量，或用 否则 分支处理；不要静默忽略失败。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-007",
        title: "模板原始输出",
        help:
            "{{raw ...}} 与 $原始$ 会绕过转义；确认数据可信，或在行尾记录 lint-disable-line 原因。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-008",
        title: "沙箱或安全开关被关闭",
        help: "不要关闭一键隔离或 CSRF；需要进程执行 / 高危能力时在执行器上显式开启并记录原因。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-009",
        title: "多余地丢弃无返回值的调用",
        help: "`写文件`、`创建文件夹` 等只产生副作用的内置函数成功时返回空；`_:` 前缀没有意义，直接写 `$函数 ...$` 即可。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-010",
        title: "单行 try 可改用 $!",
        help: "try 块只有一条函数调用时，可写 `变量:$!函数 参数$`；错误会写入 `%报错%`，不再写入 try 变量。`nebula fix` 会自动折叠块并把后续 `%变量…%` 引用改成 `%报错…%`，改写不安全时保持原样。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-011",
        title: "一次性任务可改用 _#:",
        help: "任务对象只执行一次且丢弃句柄时，用 `_#:语句` 或 `_#:[函数]` … `结尾` 更直接；任务体同样不打印结果。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-012",
        title: "同变量连续如果判断可改用匹配",
        help: "连续多个「如果:%变量%==值」块判断同一变量时，改用「匹配:%变量%」块：分支写「如果是:值」，末尾只写一个「结尾」。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-014",
        title: "@{} 块里把字段写成等号形式",
        help: "`@{}` 块只认 `键:值` / `键::值`；写成 `键=值` 不算字段，会被带变量名前缀原样输出。改为 `键:值`（按 JSON）或 `键::值`（文本）。`[JSON]` 正文是字段声明，另写 `键=类型:默认值` / `键:默认值`。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-015",
        title: "$...$ 实参含逗号或分号",
        help: "`$...$` 实参按空格切分，逗号与分号在插值前被切碎并静默失效。用多个实参、`$字符拼接$` 或数组变量替代。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-016",
        title: "文本框未闭合",
        help: "`\"\"\"` / `'''` 文本框跨到文件末尾仍未闭合：其间的 `如果尾` / `结尾` 会被吞进文本，块永不收尾且全部内容原样输出。补上独立的闭合定界符行。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-017",
        title: "少传实参（严格模式）",
        help: "函数调用的实参个数少于本文件声明的参数个数：缺失参数会被当空值且不报错。补齐实参，或把该参数写成带默认值的形式。跨库函数不猜。",
        severity: Severity::Warning,
    },
    Rule {
        code: "T3-018",
        title: "表达式里的未定义变量",
        help: "`[...]` 表达式引用了全篇未赋值、也未声明为函数参数的 `%变量%`：未定义变量会原样保留成字面量并被当成真值参与运算，可能让判断反向。先用 `变量:0` 兜底，或写 `%?变量%` 显式允许未定义。",
        severity: Severity::Warning,
    },
    Rule {
        code: crate::lang::diagnostic::code::BUILTIN_EXPERIMENTAL_CALL,
        title: "调用了实验性内置函数",
        help: "该内置函数标记为实验性，接口可能随时调整或移除且不升适配号；生产代码请改用稳定替代项。",
        severity: Severity::Warning,
    },
    Rule {
        code: crate::lang::diagnostic::code::BUILTIN_DEPRECATED_CALL,
        title: "调用了已废弃内置函数",
        help: "该内置函数已标记废弃，请按提示改用推荐替代项；废弃函数至少保留一个次版本。",
        severity: Severity::Warning,
    },
];

/// 查找规则元数据。
pub fn rule(code: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.code.eq_ignore_ascii_case(code))
}

/// 一条检查结果。行、列均从 1 开始，列按字符计。
#[derive(Clone, Debug)]
pub struct Finding {
    pub code: &'static str,
    pub severity: Severity,
    pub line: usize,
    pub column: usize,
    /// 发现覆盖的字符数；0 表示未知（编辑器按整行高亮）。
    pub length: usize,
    pub message: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Default)]
struct Suppress {
    all: bool,
    codes: HashSet<String>,
}

impl Suppress {
    fn merge(&mut self, other: &Suppress) {
        self.all |= other.all;
        self.codes.extend(other.codes.iter().cloned());
    }

    fn suppress(&mut self, all: bool, codes: &HashSet<String>) {
        self.all |= all;
        self.codes.extend(codes.iter().cloned());
    }

    fn is_suppressed(&self, code: &str) -> bool {
        self.all || self.codes.contains(code)
    }
}

pub(super) struct Line<'a> {
    pub(super) no: usize,
    pub(super) raw: &'a str,
    pub(super) code: &'a str,
    pub(super) comment: Option<&'a str>,
    indent: usize,
}

/// 对一段词库文本执行全部规则。web 仅为将来网页模板专用规则保留。
pub fn lint_text(text: &str, _web: bool) -> Vec<Finding> {
    let lines = prepare(text);
    let suppressions = build_suppressions(&lines);
    let mut out = Vec::new();

    for line in &lines {
        if line.code.trim().is_empty() {
            continue;
        }
        check_line(line, &mut out);
    }
    check_recursion(&lines, &mut out);
    check_swallowed_errors(&lines, &mut out);
    check_single_call_try(&lines, &mut out);
    check_one_shot_task(&lines, &mut out);
    check_repeated_if(&lines, &mut out);
    check_result_rules(&lines, &mut out);

    out.retain(|f| {
        suppressions
            .get(f.line.saturating_sub(1))
            .map(|s| !s.is_suppressed(f.code))
            .unwrap_or(true)
    });
    out.sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    out
}

/// 严格模式检查（`--strict` / AI 工具用）。实现见 `lint/strict.rs`。
mod strict;
pub use strict::lint_text_strict;

pub(super) fn prepare(text: &str) -> Vec<Line<'_>> {
    let mask = crate::lang::parser::shared::text_box_body_mask(text.lines());
    text.lines()
        .enumerate()
        .map(|(i, raw)| {
            if mask.get(i).copied().unwrap_or(false) {
                return Line {
                    no: i + 1,
                    raw,
                    code: "",
                    comment: None,
                    indent: indent_width(raw),
                };
            }
            let (code, comment) = split_comment(raw);
            Line {
                no: i + 1,
                raw,
                code,
                comment,
                indent: indent_width(raw),
            }
        })
        .collect()
}

/// 分离行尾注释；跳过双引号字符串与 $...$ 内置调用里的 //。
pub(crate) fn split_comment(line: &str) -> (&str, Option<&str>) {
    let mut in_dollar = false;
    let mut in_quote = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' if !in_dollar => in_quote = !in_quote,
            '$' if !in_quote => in_dollar = !in_dollar,
            '/' if !in_dollar
                && !in_quote
                && line[i..].starts_with("//")
                && line[..i]
                    .chars()
                    .next_back()
                    .map(char::is_whitespace)
                    .unwrap_or(true) =>
            {
                return (&line[..i], Some(&line[i + 2..]));
            }
            _ => {}
        }
    }
    (line, None)
}

pub(crate) fn indent_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

fn build_suppressions(lines: &[Line<'_>]) -> Vec<Suppress> {
    let mut state = Suppress::default();
    let mut carry = Suppress::default();
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let mut current = state.clone();
        current.merge(&carry);
        carry = Suppress::default();
        if let Some(comment) = line.comment {
            apply_directive(comment, &mut current, &mut carry, &mut state);
        }
        out.push(current);
    }
    out
}

fn apply_directive(
    comment: &str,
    current: &mut Suppress,
    carry: &mut Suppress,
    state: &mut Suppress,
) {
    let text = comment.trim();
    if let Some(rest) = directive_rest(text, "lint-disable-next-line") {
        let (all, codes) = parse_codes(rest);
        carry.suppress(all, &codes);
    } else if let Some(rest) = directive_rest(text, "lint-disable-line") {
        let (all, codes) = parse_codes(rest);
        current.suppress(all, &codes);
    } else if let Some(rest) = directive_rest(text, "lint-disable") {
        let (all, codes) = parse_codes(rest);
        state.suppress(all, &codes);
    } else if let Some(rest) = directive_rest(text, "lint-enable") {
        let (all, codes) = parse_codes(rest);
        if all {
            state.all = false;
            state.codes.clear();
        } else {
            for code in codes {
                state.codes.remove(&code);
            }
        }
    }
}

fn directive_rest<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(name)?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn parse_codes(rest: &str) -> (bool, HashSet<String>) {
    let token = rest.split_whitespace().next().unwrap_or("");
    if token.is_empty() || token.eq_ignore_ascii_case("all") {
        return (true, HashSet::new());
    }
    let mut codes = HashSet::new();
    for part in token.split(',') {
        let code = part.trim().to_ascii_uppercase();
        if code.starts_with("T3-") || code.starts_with("NEB") {
            codes.insert(code);
        } else {
            // 不是规则编号时把整段当作原因，禁用该行全部规则。
            return (true, HashSet::new());
        }
    }
    (false, codes)
}

/// 解析顶层函数词条头：返回 `(主名, 返回类型文本)`；非函数词条返回 None。
fn parse_result_func_header(trimmed: &str) -> Option<(String, Option<String>)> {
    let rest = trimmed.strip_prefix('[')?;
    let (cat, after) = rest.split_once(']')?;
    let is_fn = matches!(cat, "函数" | "公开函数" | "G" | "g") || cat.starts_with("函数:");
    if !is_fn {
        return None;
    }
    let body = after.trim_start();
    let name_end = body
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(body.len());
    let primary = body[..name_end]
        .split('|')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let tail = &body[name_end..];
    let ret = tail.split_once("=>").map(|(_, r)| r.trim().to_string());
    Some((primary, ret))
}

/// 返回类型文本是否为 `结果` / `结果<T>`。
fn is_result_return(ret: &str) -> bool {
    let r = ret.trim();
    for prefix in ["结果", "Result", "result"] {
        if let Some(rest) = r.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.is_empty() || rest.starts_with('<') {
                return true;
            }
        }
    }
    false
}

/// 提取整行单次调用的函数名：`$函数 参数$` → `函数`。
fn single_call_name(rest: &str) -> Option<String> {
    let trimmed = rest.trim();
    if trimmed.len() < 3 || !trimmed.starts_with('$') || !trimmed.ends_with('$') {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    if inner.contains('$') {
        return None;
    }
    let first = inner.split_whitespace().next().unwrap_or("");
    let name = first.trim_start_matches(['!', '?']);
    if name.is_empty() || name.contains('$') {
        return None;
    }
    Some(name.to_string())
}

/// must-handle 检查：丢弃返回 `结果` 的函数结果、`$?函数$` 出现在非结果函数或顶层词条。
fn check_result_rules(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    let mut result_fns: HashSet<String> = HashSet::new();
    for line in lines {
        if line.indent != 0 {
            continue;
        }
        if let Some((name, ret)) = parse_result_func_header(line.code.trim()) {
            if let Some(ret) = ret.as_deref() {
                if is_result_return(ret) && !name.is_empty() {
                    result_fns.insert(name);
                }
            }
        }
    }
    let mut current_fn: Option<(String, Option<String>)> = None;
    let mut box_depth = 0usize;
    for line in lines {
        let trimmed = line.code.trim();
        if trimmed.is_empty() {
            continue;
        }
        if line.indent == 0 && trimmed.starts_with('[') {
            match parse_result_func_header(trimmed) {
                Some((name, ret)) => current_fn = Some((name, ret)),
                None => current_fn = None,
            }
        }
        if trimmed.ends_with(":[函数]") || trimmed.ends_with("=[函数]") {
            box_depth += 1;
        }
        if let Some(rest) = trimmed
            .strip_prefix("_:")
            .or_else(|| trimmed.strip_prefix("_="))
        {
            if let Some(name) = single_call_name(rest) {
                if result_fns.contains(&name) {
                    add(
                        out,
                        line,
                        crate::lang::diagnostic::code::RESULT_DISCARDED,
                        0,
                        &format!(
                            "函数「{name}」返回 结果，这里丢弃了结果值；请检查 %结果.成功% / %结果.错误%，或用 `$?{name}$` 传播失败。"
                        ),
                    );
                }
            }
        }
        if trimmed.contains("$?") {
            let allowed = if box_depth > 0 {
                true
            } else {
                match &current_fn {
                    None => false,
                    Some((_, ret)) => match ret.as_deref() {
                        None => true,
                        Some(r) => is_result_return(r),
                    },
                }
            };
            if !allowed {
                let pos = trimmed.find("$?").unwrap_or(0);
                let message = match &current_fn {
                    None => "`$?函数$` 出现在顶层词条：只能写在返回 结果 / 结果<T>（或未标注）的函数、方法、函数框内。".to_string(),
                    Some((name, Some(ret))) => format!(
                        "函数「{name}」声明返回「{ret}」，不能用 `$?函数$` 返回失败结果；改为返回 结果 或使用 try / $!函数$。"
                    ),
                    Some(_) => "`$?函数$` 位置无效。".to_string(),
                };
                add(
                    out,
                    line,
                    crate::lang::diagnostic::code::QUESTION_OUTSIDE_RESULT_FN,
                    pos,
                    &message,
                );
            }
        }
        if trimmed == "结尾" && box_depth > 0 {
            box_depth -= 1;
        }
    }
}

fn check_line(line: &Line<'_>, out: &mut Vec<Finding>) {
    let code = line.code;
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return;
    }

    check_process(trimmed, line, out);
    check_sql(trimmed, line, out);
    check_cookie(trimmed, line, out);
    check_secret(trimmed, line, out);
    check_raw(trimmed, line, out);
    check_escape_hatch(trimmed, line, out);
    check_void_discard(trimmed, line, out);
    check_builtin_stability(trimmed, line, out);
}

/// 调用 Experimental / Deprecated 内置函数时给出稳定性警告。
fn check_builtin_stability(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    let mut seen = HashSet::new();
    let mut base = 0usize;
    while let Some(rel) = code[base..].find('$') {
        let open = base + rel;
        base = open + 1;
        let after = &code[open + 1..];
        // `$!函数$` 是捕获调用，函数名从 `!` 之后开始。
        let name_start = if after.starts_with('!') { 1 } else { 0 };
        let name: String = after[name_start..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        let Some(meta) = crate::builtins::find_meta(&name) else {
            continue;
        };
        match &meta.stability {
            crate::builtins::Stability::Experimental => add(
                out,
                line,
                crate::lang::diagnostic::code::BUILTIN_EXPERIMENTAL_CALL,
                open,
                &format!("「{name}」是实验性内置函数，接口可能随时调整或移除。"),
            ),
            crate::builtins::Stability::Deprecated { since, replacement } => {
                let message = match replacement {
                    Some(replacement) => format!(
                        "「{name}」已废弃（自 {since}），请改用「{replacement}」。"
                    ),
                    None => format!("「{name}」已废弃（自 {since}）。"),
                };
                add(
                    out,
                    line,
                    crate::lang::diagnostic::code::BUILTIN_DEPRECATED_CALL,
                    open,
                    &message,
                );
            }
            _ => {}
        }
    }
}

/// `_:$写文件 ...$`：函数成功时没有返回值，`_:` 只是把空串再丢掉一次。
fn check_void_discard(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    let Some(rest) = code.strip_prefix("_:$") else {
        return;
    };
    // 只处理整行就是一次调用的情况（`_:$函数 ...$`）；链式 >>> 或行尾拼接不在此列。
    if code.len() <= 4 || !code.ends_with('$') || code[3..code.len() - 1].contains(">>>") {
        return;
    }
    let name: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '$')
        .collect();
    if name.is_empty() || !crate::builtins::is_void(&name) {
        return;
    }
    add(
        out,
        line,
        "T3-009",
        0,
        &format!("「{name}」成功时没有返回值，`_:` 多余；直接写 `${name} ...$`。"),
    );
}

fn check_process(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    for (needle, message) in [
        (
            "$创建Shell终端",
            "使用 shell 字符串启动终端；不可信输入可能导致命令注入，优先用 $启动进程$。",
        ),
        (
            "$创建终端",
            "直接启动终端；确认命令与参数来自可信来源，优先用 $启动进程$ 的 argv 形式。",
        ),
        (
            "$执行PHP网页词库",
            "执行 PHP 网页词库依赖外部运行时；确认文件来自可信来源。",
        ),
        (
            "$执行PHP网页词库文件",
            "执行 PHP 网页词库文件依赖外部运行时；确认文件来自可信来源。",
        ),
    ] {
        if let Some(pos) = code.find(needle) {
            add(out, line, "T3-001", pos, message);
        }
    }
    for needle in ["$执行词库函数", "$执行器.执行"] {
        if let Some(pos) = code.find(needle) {
            let tail = &code[pos + needle.len()..];
            if has_percent(tail) {
                add(
                    out,
                    line,
                    "T3-001",
                    pos,
                    "动态执行的目标来自变量；对路径与函数名做白名单校验。",
                );
            }
        }
    }
}

fn check_sql(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    let lower = code.to_ascii_lowercase();
    for keyword in ["select", "insert", "update", "delete"] {
        let Some(pos) = find_word(&lower, keyword) else {
            continue;
        };
        let after = &lower[pos + keyword.len()..];
        let tail_shape = match keyword {
            "select" => find_word(after, "from").is_some(),
            "insert" => find_word(after, "into").is_some(),
            "update" => find_word(after, "set").is_some(),
            "delete" => find_word(after, "from").is_some(),
            _ => false,
        };
        if !tail_shape {
            continue;
        }
        let tail = &code[pos..];
        let Some(rel) = tail.find('%') else {
            continue;
        };
        if !tail[rel + 1..].contains('%') {
            continue;
        }
        add(
            out,
            line,
            "T3-002",
            pos + rel,
            "SQL 中直接插值变量；请改用 ? 或 :name 参数绑定，避免 SQL 注入。",
        );
        return;
    }
}

fn check_cookie(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    let Some(pos) = code.find("$设置cookie") else {
        return;
    };
    let body = code[pos + "$设置cookie".len()..].trim_start_matches([' ', '\t']);
    let args: Vec<&str> = body.trim_end_matches('$').split_whitespace().collect();
    let mut bad = Vec::new();
    // 参数：名称 值 [有效期] [路径] [HttpOnly] [SameSite] [Secure]
    if args.len() > 4 && is_off(args[4]) {
        bad.push("HttpOnly");
    }
    if args.len() > 6 && is_off(args[6]) {
        bad.push("Secure");
    }
    if !bad.is_empty() {
        add(
            out,
            line,
            "T3-003",
            pos,
            &format!(
                "显式关闭 Cookie 的 {}；脚本或明文连接可能读取会话。",
                bad.join(" / ")
            ),
        );
    }
}

fn check_secret(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    let mut text = code.trim_start();
    for prefix in ["let ", "const "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim_start();
        }
    }
    let Some((key, rest)) = split_assignment(text) else {
        return;
    };
    if !is_sensitive_key(key) {
        return;
    }
    // `键::值` 是原样文本赋值，去掉第二个冒号后再看值本身。
    let value = rest.trim_start();
    let value = value.strip_prefix(':').unwrap_or(value).trim_start();
    if value.is_empty() || is_safe_value(value) {
        return;
    }
    // JSON 结构体字段的类型声明（`键=文本:` / `键=文本:?`）只有类型、没有字面量值。
    if value.ends_with(':') || value.ends_with(":?") {
        return;
    }
    let sep = text.len() - rest.len();
    let leading = rest.len() - value.len();
    add(
        out,
        line,
        "T3-004",
        sep + leading,
        "疑似把密码、令牌或密钥硬编码在词库里；改用 secret://file/... 或配置读取。",
    );
}

fn split_assignment(text: &str) -> Option<(&str, &str)> {
    let colon = text.find(':');
    let equal = text.find('=');
    let idx = match (colon, equal) {
        (Some(c), Some(e)) => c.min(e),
        (Some(c), None) => c,
        (None, Some(e)) => e,
        (None, None) => return None,
    };
    let key = text[..idx].trim();
    let rest = &text[idx + 1..];
    if key.is_empty() || key.starts_with('$') || key.starts_with('[') {
        return None;
    }
    Some((key, rest))
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key
        .trim()
        .trim_matches('"')
        .to_ascii_lowercase()
        .replace('-', "_");
    let last = normalized.rsplit('.').next().unwrap_or(&normalized);
    matches!(
        last,
        "password"
            | "passwd"
            | "pwd"
            | "token"
            | "secret"
            | "api_key"
            | "apikey"
            | "access_key"
            | "secret_key"
            | "private_key"
            | "密码"
            | "口令"
            | "令牌"
            | "密钥"
            | "私钥"
    ) || last.ends_with("_password")
        || last.ends_with("_token")
        || last.ends_with("_secret")
        || last.ends_with("_api_key")
        || last.ends_with("_private_key")
}

fn is_safe_value(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty()
        || v == "?"
        || v == "=?"
        || v == "null"
        || v == "***"
        || v == "\"\""
        || v == "''"
        || v.starts_with('%')
        || v.starts_with('$')
        || v.starts_with('[')
        || v.starts_with('{')
        || v.starts_with("secret://")
        || v.starts_with("{{")
    {
        return true;
    }
    let unquoted = v.trim_matches(|c| c == '"' || c == '\'');
    if unquoted != v
        && (unquoted.starts_with('%')
            || unquoted.starts_with('$')
            || unquoted.starts_with('[')
            || unquoted.starts_with('{')
            || unquoted.starts_with("secret://")
            || unquoted.starts_with("env:")
            || unquoted.starts_with("{{"))
    {
        return true;
    }
    v.len() >= 3 && v.chars().all(|c| c == '*' || c == '.')
}

fn check_raw(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    if let Some(pos) = code.find("{{raw") {
        add(
            out,
            line,
            "T3-007",
            pos,
            "模板使用 raw 原始输出，会绕过上下文转义；确认数据可信。",
        );
    } else if let Some(pos) = code.find("{{ raw") {
        add(
            out,
            line,
            "T3-007",
            pos,
            "模板使用 raw 原始输出，会绕过上下文转义；确认数据可信。",
        );
    } else if let Some(pos) = code.find("$原始$") {
        add(
            out,
            line,
            "T3-007",
            pos,
            "使用 $原始$ 跳过转义；确认输出内容可信。",
        );
    }
}

fn check_escape_hatch(code: &str, line: &Line<'_>, out: &mut Vec<Finding>) {
    // 一键隔离既可能是 `$执行器.设置一键隔离 false$`，也可能是路径沙箱开关。
    let hatch = [
        "$设置一键隔离",
        ".设置一键隔离",
        "$设置路径沙箱",
        ".设置路径沙箱",
    ]
    .iter()
    .filter_map(|needle| code.find(needle))
    .min();
    if let Some(pos) = hatch {
        let tail = &code[pos..];
        if tail.split_whitespace().any(is_off) {
            add(
                out,
                line,
                "T3-008",
                pos,
                "尝试关闭执行器一键隔离；沙箱只应在受信词库里按需开启。",
            );
        }
    }
}

fn check_recursion(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    let mut i = 0;
    while i < lines.len() {
        let Some(name) = function_name(lines[i].code) else {
            i += 1;
            continue;
        };
        let end = block_end(lines, i);
        let body = &lines[i + 1..end];
        if !body.is_empty()
            && contains_call(body, name)
            && !body.iter().any(|l| has_control(l.code))
        {
            add(
                out,
                &lines[i],
                "T3-005",
                0,
                &format!(
                    "函数 {} 直接调用自身，但函数体内没有条件、循环或显式返回；可能无限递归。",
                    name
                ),
            );
        }
        i = end.max(i + 1);
    }
}

fn check_swallowed_errors(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    for (i, line) in lines.iter().enumerate() {
        let Some(var) = try_var(line.code) else {
            continue;
        };
        let end = block_end(lines, i);
        if end <= i + 1 {
            add(
                out,
                line,
                "T3-006",
                0,
                "try 块为空，错误被静默忽略；至少记录或返回错误。",
            );
            continue;
        }
        let body = &lines[i + 1..end];
        // 单行函数调用的 try 视为「尽力而为」：调用失败就跳过，属于有意忽略，不再提示。
        let calls: Vec<&Line<'_>> = body
            .iter()
            .filter(|l| !l.code.trim().is_empty())
            .collect();
        if calls.len() == 1 && calls[0].code.trim_start().starts_with('$') {
            continue;
        }
        let needle = format!("%{}", var);
        let used = body.iter().any(|l| l.code.contains(&needle));
        // 结尾 之后常见「先搭结果对象、再判断错误」的写法：向后略过几行继续找错误变量，
        // 遇到空行（词条 / 块边界）即停止，避免把远处的无关引用当成已处理。
        let handled_after = lines
            .iter()
            .skip(end)
            .take(12)
            .take_while(|l| !l.code.trim().is_empty())
            .any(|l| l.code.contains(&needle) || l.code.trim_start().starts_with("否则"));
        if !used && !handled_after {
            add(
                out,
                line,
                "T3-006",
                0,
                "try 块没有读取错误变量，也没有 否则 分支；错误会被吞掉。",
            );
        }
    }
}

/// try 块只有一条函数调用语句：可改成 `$!` 形式，少一层块。
fn check_single_call_try(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    for (i, line) in lines.iter().enumerate() {
        let Some(var) = try_var(line.code) else {
            continue;
        };
        let end = block_end(lines, i);
        let body: Vec<&Line<'_>> = lines[i + 1..end]
            .iter()
            .filter(|l| !l.code.trim().is_empty())
            .collect();
        if body.len() != 1 || !is_single_call_statement(body[0].code) {
            continue;
        }
        add(
            out,
            line,
            "T3-010",
            0,
            &format!(
                "try 块只有一条函数调用，可写成 `$!函数 参数$`；错误会写入 `%报错%`，不再写入 `%{}%`。",
                var
            ),
        );
    }
}

/// 一行是否能直接加 `!` 变成捕获调用：跳过控制块头、已经带 `$!` 的写法和不含调用的语句。
pub(crate) fn is_single_call_statement(code: &str) -> bool {
    let t = code.trim();
    if t.is_empty() || t.contains("$!") {
        return false;
    }
    for head in [
        "如果:",
        "否则如果:",
        "否则",
        "如果尾",
        "循环:",
        "遍历:",
        "条件循环:",
        "匹配:",
        "try=",
        "返回",
        "跳出",
        "中断",
        "#:",
        "_#:",
    ] {
        if t.starts_with(head) {
            return false;
        }
    }
    t.matches('$').count() >= 2
}

/// `异步=名:[函数]` / `异步=名:语句` 后紧跟 `_:$名.执行$`，且全程没有等待 / 取消 / 查状态：
/// 任务对象只用于一次性后台执行，可直接换成 `_#:` 写法。
fn check_one_shot_task(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    for (i, line) in lines.iter().enumerate() {
        let Some((name, is_block)) = async_task_header(line.code) else {
            continue;
        };
        let exec_at = if is_block {
            let end = block_end(lines, i);
            (end + 1..lines.len()).find(|&j| !lines[j].code.trim().is_empty())
        } else {
            (i + 1..lines.len()).find(|&j| !lines[j].code.trim().is_empty())
        };
        let Some(exec_at) = exec_at else {
            continue;
        };
        if lines[exec_at].code.trim() != format!("_:${name}.执行$") {
            continue;
        }
        if task_object_used(lines, &name) {
            continue;
        }
        let message = if is_block {
            format!("任务对象 `{name}` 只执行一次且丢弃句柄，可改用 `_#:[函数]` … `结尾`。")
        } else {
            format!("任务对象 `{name}` 只执行一次且丢弃句柄，可改用 `_#:语句`。")
        };
        add(out, line, "T3-011", 0, &message);
    }
}

/// 解析 `异步=名:体`；返回（任务名, 是否 `[函数]` 块头）。
fn async_task_header(code: &str) -> Option<(String, bool)> {
    let rest = code.trim().strip_prefix("异步=")?;
    let (name, body) = rest.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    Some((name.to_string(), body.starts_with("[函数]")))
}

/// 任务对象是否被等待 / 取消 / 查状态 / 传给别处；有则不建议改成丢弃写法。
fn task_object_used(lines: &[Line<'_>], name: &str) -> bool {
    let member = format!("${name}.");
    let var = format!("%{name}%");
    lines.iter().any(|l| {
        let code = l.code;
        (code.contains(&member)
            && (code.contains(".等待") || code.contains(".取消") || code.contains(".状态")))
            || code.contains(&var)
    })
}

/// 同一变量连续用多个独立的 `如果:%变量%==值` 块做分派：可合并成一个 `匹配` 块。
fn check_repeated_if(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    let mut reported = HashSet::new();
    let mut i = 0;
    while i < lines.len() {
        if reported.contains(&i) {
            i += 1;
            continue;
        }
        let Some((var, members)) = if_chain_members(lines, i) else {
            i += 1;
            continue;
        };
        // 分支体改写同一变量时，各分支会按新值继续判断；合并成一个 `匹配` 不等价。
        if members.len() >= 2 && !members.iter().any(|&m| if_body_writes(lines, m, var)) {
            for &member in &members {
                reported.insert(member);
            }
            add(
                out,
                &lines[members[0]],
                "T3-012",
                0,
                &format!(
                    "连续 {} 个「如果:%{}%==…」块判断同一变量，改用「匹配:%{}%」+「如果是:值」。",
                    members.len(),
                    var,
                    var
                ),
            );
        }
        i += 1;
    }
}

/// 从 `start` 起收集被 `如果尾` 隔开、同一缩进下判断同一变量的连续如果块行号。
fn if_chain_members<'a>(lines: &[Line<'a>], start: usize) -> Option<(&'a str, Vec<usize>)> {
    let var = if_dispatch_var(&lines[start])?;
    let indent = lines[start].indent;
    let mut members = vec![start];
    let mut current = start;
    loop {
        let end = block_end(lines, current);
        let mut k = end;
        while k < lines.len() && lines[k].code.trim().is_empty() {
            k += 1;
        }
        if k >= lines.len()
            || lines[k].indent != indent
            || !lines[k].code.trim().starts_with("如果尾")
        {
            break;
        }
        let mut next = k + 1;
        while next < lines.len() && lines[next].code.trim().is_empty() {
            next += 1;
        }
        if next >= lines.len() {
            break;
        }
        match if_dispatch_var(&lines[next]) {
            Some(next_var) if next_var == var && lines[next].indent == indent => {
                members.push(next);
                current = next;
            }
            _ => break,
        }
    }
    Some((var, members))
}

/// 解析 `如果:%变量%==值` 这类单变量等值判断；混合条件或比较运算不在此列。
fn if_dispatch_var<'a>(line: &Line<'a>) -> Option<&'a str> {
    let cond = line.code.trim_start().strip_prefix("如果:")?.trim();
    // `&&` / `||` / `且` / `或` 混进条件时，改写成匹配分支并不等价。
    if cond.contains('&') || cond.contains('|') || cond.contains("且") || cond.contains("或") {
        return None;
    }
    let rest = cond.strip_prefix('%')?;
    let end = rest.find('%')?;
    let var = &rest[..end];
    if var.is_empty() || var.contains('%') {
        return None;
    }
    let value = rest[end + 1..].trim_start().strip_prefix("==")?.trim_start();
    // 右侧是变量引用时无法直接写成匹配分支（`%名%` 在模式里是绑定），不提示。
    if value.is_empty() || value.starts_with('%') {
        return None;
    }
    Some(var)
}

/// 如果块体是否改写匹配变量（赋值 / 复合赋值 / 字段写入 / JSON 改写）。
fn if_body_writes(lines: &[Line<'_>], header: usize, var: &str) -> bool {
    let end = block_end(lines, header);
    lines[header + 1..end].iter().any(|line| {
        let t = line.code.trim();
        let Some(rest) = t.strip_prefix(var) else {
            return false;
        };
        rest.starts_with(':')
            || rest.starts_with('.')
            || [ "+:", "-:", "*:", "/:", "%:" ]
                .iter()
                .any(|op| rest.starts_with(op))
            || t.starts_with(&format!("$JSON设置 %{var}%"))
            || t.starts_with(&format!("$JSON设置文本 %{var}%"))
            || t.starts_with(&format!("$JSON追加 %{var}%"))
    })
}

fn function_name(code: &str) -> Option<&str> {
    let t = code.trim_start();
    let rest = t
        .strip_prefix("[函数]")
        .or_else(|| t.strip_prefix("[公开函数]"))?;
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| c == '(' || c == '-' || c == '[' || c.is_whitespace())
        .unwrap_or(rest.len());
    let name = rest[..end].trim();
    if name.is_empty() || name == "初始化" {
        None
    } else {
        Some(name)
    }
}

fn block_end(lines: &[Line<'_>], start: usize) -> usize {
    let base = lines[start].indent;
    let mut j = start + 1;
    while j < lines.len() {
        let t = lines[j].code.trim();
        if t.is_empty() {
            j += 1;
            continue;
        }
        if lines[j].indent <= base {
            break;
        }
        j += 1;
    }
    j
}

fn has_control(code: &str) -> bool {
    let t = code.trim_start();
    // 循环作用域声明前缀不影响流程控制判断。
    let t = t.strip_prefix("let ").unwrap_or(t);
    [
        "如果",
        "否则",
        "匹配",
        "循环",
        "遍历",
        "条件循环",
        "返回",
        "try",
        "finally",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

fn contains_call(body: &[Line<'_>], name: &str) -> bool {
    let needle = format!("${}", name);
    body.iter().any(|l| {
        let mut from = 0;
        while let Some(rel) = l.code[from..].find(&needle) {
            let pos = from + rel + needle.len();
            let next = l.code[pos..].chars().next();
            if next
                .map(|c| c == '$' || c.is_whitespace() || c == ':' || c == '/' || c == '(')
                .unwrap_or(true)
            {
                return true;
            }
            from = from + rel + 1;
        }
        false
    })
}

pub(crate) fn try_var(code: &str) -> Option<&str> {
    let t = code.trim();
    let rest = t.strip_prefix("try=")?;
    let var = rest.trim_end_matches(':').trim();
    if var.is_empty() || var.contains(char::is_whitespace) {
        None
    } else {
        Some(var)
    }
}

pub(super) fn add(out: &mut Vec<Finding>, line: &Line<'_>, code: &'static str, offset: usize, message: &str) {
    // offset 来自字节扫描，可能落在多字节字符中间；回退到最近的字符边界。
    let mut end = offset.min(line.code.len());
    while end > 0 && !line.code.is_char_boundary(end) {
        end -= 1;
    }
    let column = line.code[..end].chars().count() + 1;
    out.push(Finding {
        code,
        severity: rule(code).map(|r| r.severity).unwrap_or(Severity::Warning),
        line: line.no,
        column,
        length: 0,
        message: message.to_string(),
        snippet: snippet(line.raw),
    });
}

fn snippet(line: &str) -> String {
    let t = line.trim();
    if t.chars().count() > 160 {
        let mut s: String = t.chars().take(157).collect();
        s.push_str("...");
        s
    } else {
        t.to_string()
    }
}

fn has_percent(text: &str) -> bool {
    let mut seen = false;
    for ch in text.chars() {
        if ch == '%' {
            if seen {
                return true;
            }
            seen = true;
        }
    }
    false
}

fn is_off(token: &str) -> bool {
    matches!(
        token
            .trim_matches(|c: char| c == '$' || c == '"' || c == '\'')
            .to_ascii_lowercase()
            .as_str(),
        "false" | "0" | "off" | "no" | "否" | "关闭"
    )
}

fn find_word(hay: &str, needle: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = hay[from..].find(needle) {
        let pos = from + rel;
        let before = hay[..pos].chars().next_back();
        let after = hay[pos + needle.len()..].chars().next();
        let left_ok = before
            .map(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(true);
        let right_ok = after
            .map(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(true);
        if left_ok && right_ok {
            return Some(pos);
        }
        from = pos + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(text: &str) -> Vec<&'static str> {
        lint_text(text, false).into_iter().map(|f| f.code).collect()
    }

    #[test]
    fn detects_process_sql_secret_and_raw() {
        let text = "$创建Shell终端 rm -rf /tmp/x$\nSQL:select * from t where id = %id%\n密码: hunter2\n{{raw .正文}}\n";
        let found = codes(text);
        assert!(found.contains(&"T3-001"));
        assert!(found.contains(&"T3-002"));
        assert!(found.contains(&"T3-004"));
        assert!(found.contains(&"T3-007"));
    }

    #[test]
    fn cookie_defaults_are_clean_but_explicit_off_is_not() {
        assert!(!codes("$设置cookie 会话 abc$").contains(&"T3-003"));
        assert!(codes("$设置cookie 会话 abc 0 / false Lax auto$").contains(&"T3-003"));
    }

    #[test]
    fn dynamic_secrets_are_not_flagged() {
        let text = "密码:%来自配置%\ntoken:secret://file/token.txt\napi_key:$配置密钥 cfg.yaml api_key$\n密码:\"%来自配置%\"\n";
        assert!(!codes(text).contains(&"T3-004"));
    }

    #[test]
    fn raw_text_dynamic_secrets_are_not_flagged() {
        let text = "体.token::%值%\n体.secret::%密%\n";
        assert!(!codes(text).contains(&"T3-004"));
    }

    #[test]
    fn struct_field_type_declarations_are_not_secrets() {
        let text = "[公开JSON]信封体\n令牌=文本:\n密钥=文本:?\nsecret=文本:\n";
        assert!(!codes(text).contains(&"T3-004"));
    }

    #[test]
    fn recursion_without_control_is_flagged() {
        let text = "[函数]f\n    $f$\n";
        assert!(codes(text).contains(&"T3-005"));
        let guarded = "如果:%n% > 0\n    [函数]f\n        如果:%n% > 0\n            $f$\n        结尾\n结尾\n";
        assert!(!codes(guarded).contains(&"T3-005"));
    }

    #[test]
    fn swallowed_try_is_flagged() {
        let text = "[f]main\n    try=错:\n        $执行 %a%$\n        $执行 %b%$\n    结尾\n";
        assert!(codes(text).contains(&"T3-006"));
        let handled =
            "[f]main\n    try=错:\n        $执行 %a%$\n        $执行 %b%$\n    结尾\n    如果:%错%!=\n        a:%错.信息%\n    结尾\n";
        assert!(!codes(handled).contains(&"T3-006"));
    }

    /// 单行函数调用的 try 是「尽力而为」写法，不再提示吞错。
    #[test]
    fn single_call_try_is_not_flagged() {
        let text = "[f]main\n    try=错:\n        $关闭连接$\n    结尾\n";
        assert!(!codes(text).contains(&"T3-006"));
    }

    #[test]
    fn suppression_line_and_next_line_work() {
        let text = "$创建Shell终端 x$ // lint-disable-line T3-001 测试\n// lint-disable-next-line T3-002 测试\nSQL:select * from t where id = %id%\n";
        assert!(codes(text).is_empty());
    }

    #[test]
    fn redundant_discard_of_void_builtin_is_flagged() {
        crate::init();
        assert!(codes("_:$写文件 a.txt 数据$\n").contains(&"T3-009"));
        assert!(codes("_:$创建文件夹 private/x$\n").contains(&"T3-009"));
        // 有返回值 / 未知函数不提示。
        assert!(!codes("_:$读文件 a.txt$\n").contains(&"T3-009"));
        assert!(!codes("_:$t.执行$\n").contains(&"T3-009"));
    }

    #[test]
    fn single_call_try_suggests_bang_call() {
        assert!(codes("try=错:\n    $计算 1 + 1$\n结尾\n").contains(&"T3-010"));
        assert!(codes("try=错列:\n    列:$JSON解析 %索% libs$\n结尾\n").contains(&"T3-010"));
        // 多条语句、非调用语句、已经是 $! 都不提示。
        assert!(!codes("try=错:\n    a:1\n    b:2\n结尾\n").contains(&"T3-010"));
        assert!(!codes("try=错:\n    a:1\n结尾\n").contains(&"T3-010"));
        assert!(!codes("try=错:\n    列:$!JSON解析 %索% libs$\n结尾\n").contains(&"T3-010"));
    }

    #[test]
    fn one_shot_task_suggests_discard_async() {
        assert!(codes("异步=t:$计算 1 + 1$\n_:$t.执行$\n").contains(&"T3-011"));
        assert!(codes("异步=包:[函数]\n    果:$计算 1 + 1$\n结尾\n_:$包.执行$\n").contains(&"T3-011"));
        // 有等待 / 取消 / 查状态时不提示。
        assert!(!codes("异步=t:$计算 1 + 1$\n_:$t.执行$\n$t.等待 1000$\n").contains(&"T3-011"));
        // 执行前还有其它语句：不是紧邻的一次性写法。
        assert!(!codes("异步=t:$计算 1 + 1$\n尾:1\n_:$t.执行$\n").contains(&"T3-011"));
    }

    #[test]
    fn repeated_same_var_if_suggests_match() {
        let text = "如果:%名%==甲\n    果:1\n如果尾\n如果:%名%==乙\n    果:2\n如果尾\n如果:%名%==丙\n    果:3\n如果尾\n";
        assert!(codes(text).contains(&"T3-012"));
        // 两个分支也是「多个」，一并提示。
        assert!(codes("如果:%名%==甲\n    果:1\n如果尾\n如果:%名%==乙\n    果:2\n如果尾\n")
            .contains(&"T3-012"));
        // 不同变量、比较运算、中间夹其它语句、单个判断块都不提示。
        assert!(!codes("如果:%甲%==1\n    果:1\n如果尾\n如果:%乙%==1\n    果:2\n如果尾\n")
            .contains(&"T3-012"));
        assert!(!codes("如果:%甲%>1\n    果:1\n如果尾\n如果:%甲%<9\n    果:2\n如果尾\n")
            .contains(&"T3-012"));
        assert!(!codes("如果:%甲%==1\n    果:1\n如果尾\n尾:1\n如果:%甲%==2\n    果:2\n如果尾\n")
            .contains(&"T3-012"));
        assert!(!codes("如果:%甲%==1\n    果:1\n否则如果:%甲%==2\n    果:2\n如果尾\n")
            .contains(&"T3-012"));
        // 分支体改写同一变量（后续分支按新值判断）时不能合并成匹配。
        assert!(!codes("如果:%对%==center\n    对:中\n如果尾\n如果:%对%==中\n    x:1\n如果尾\n")
            .contains(&"T3-012"));
        // 右侧是变量引用时无法写成匹配分支（`%名%` 是绑定），不提示。
        assert!(!codes("如果:%甲%==%乙%\n    x:1\n如果尾\n如果:%甲%==%丙%\n    x:2\n如果尾\n")
            .contains(&"T3-012"));
    }

    #[test]
    fn http_delete_is_not_sql() {
        let text = "忽:$!对象.请求 DELETE /v2/groups/%群%/messages/%消% %空%$\n";
        assert!(!codes(text).contains(&"T3-002"));
    }

    #[test]
    fn try_error_checked_after_block_is_not_swallowed() {
        let text =
            "[f]main\n    try=错:\n        $下载文件 %a% %b%\n    结尾\n    如果:%错%==\n        a:1\n    结尾\n";
        assert!(!codes(text).contains(&"T3-006"));
    }

    /// `结尾` 后先搭结果对象、再判断错误变量，也是已处理；不要误报吞错。
    #[test]
    fn try_error_checked_after_setup_lines_is_not_swallowed() {
        let text = "[f]main\n    try=错:\n        $启动进程 %a% %b%\n    结尾\n    果:@{\n        command:%a%\n    }\n    如果:%错%!=\n        果.status:error\n    否则\n        果.status:ok\n    如果尾\n";
        assert!(!codes(text).contains(&"T3-006"));
    }

    #[test]
    fn url_comment_is_not_treated_as_comment() {
        let text = "$创建访问 http://127.0.0.1/private$\n";
        assert!(!codes(text).contains(&"T3-001"));
        assert!(!codes(text).contains(&"T3-002"));
    }

    /// `'''` / `"""` 文本框正文不是代码，不触发 lint 规则。
    #[test]
    fn text_box_content_is_not_linted() {
        let body = "密码: hunter2\nSQL:select * from t where id = %id%\n$创建Shell终端 rm -rf /$\n{{raw .正文}}\n_.$写文件 a.txt 数据$\n";
        for delim in ["'''", "\"\"\""] {
            let text = format!("变量:{delim}\n{body}{delim}\n");
            let found = codes(&text);
            assert!(found.is_empty(), "{delim}: {:?}", found);
        }
    }

    /// 调用 Experimental / Deprecated 内置函数时给出对应诊断码。
    #[test]
    fn experimental_and_deprecated_builtins_are_flagged() {
        let mk = |_d: &mut crate::runtime::core::inputs::DicInputs| {
            Ok(crate::runtime::core::value::Value::Str(String::new()))
        };
        crate::builtins::with_scope(
            crate::builtins::Scope::new(crate::builtins::BuiltinCategory::Core),
            || {
                crate::builtins::register("__测试_实验内置", 0, false, mk);
                crate::builtins::register("__测试_废弃内置", 0, false, mk);
            },
        );
        crate::builtins::reg_experimental("__测试_实验内置");
        crate::builtins::reg_deprecated("__测试_废弃内置", "0.1", Some("__测试_实验内置"));
        let found = lint_text(
            "[f]main\n$__测试_实验内置$\n$__测试_废弃内置 1$\n",
            false,
        );
        assert!(found.iter().any(|f| {
            f.code == crate::lang::diagnostic::code::BUILTIN_EXPERIMENTAL_CALL
        }));
        let deprecated = found
            .iter()
            .find(|f| f.code == crate::lang::diagnostic::code::BUILTIN_DEPRECATED_CALL)
            .expect("应提示已废弃");
        assert!(deprecated.message.contains("__测试_实验内置"), "{}", deprecated.message);
        crate::builtins::unregister("__测试_实验内置");
        crate::builtins::unregister("__测试_废弃内置");
    }
}
