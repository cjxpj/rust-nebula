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

struct Line<'a> {
    no: usize,
    raw: &'a str,
    code: &'a str,
    comment: Option<&'a str>,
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

    out.retain(|f| {
        suppressions
            .get(f.line.saturating_sub(1))
            .map(|s| !s.is_suppressed(f.code))
            .unwrap_or(true)
    });
    out.sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    out
}

fn prepare(text: &str) -> Vec<Line<'_>> {
    text.lines()
        .enumerate()
        .map(|(i, raw)| {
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
fn split_comment(line: &str) -> (&str, Option<&str>) {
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

fn indent_width(line: &str) -> usize {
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
        if code.starts_with("T3-") {
            codes.insert(code);
        } else {
            // 不是规则编号时把整段当作原因，禁用该行全部规则。
            return (true, HashSet::new());
        }
    }
    (false, codes)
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
    let body =
        code[pos + "$设置cookie".len()..].trim_start_matches(|c: char| c == ' ' || c == '\t');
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
    for prefix in ["var ", "let ", "const "] {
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
        || v == "空"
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
    // 一键隔离既可能是 `$执行器.设置一键隔离 false$`，也可能是兼容名 `设置沙箱`。
    let hatch = [
        "$设置一键隔离",
        ".设置一键隔离",
        "$设置路径沙箱",
        ".设置路径沙箱",
        "$设置沙箱",
        ".设置沙箱",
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
        // 结束 之后常见「先搭结果对象、再判断错误」的写法：向后略过几行继续找错误变量，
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
        let raw = lines[j].raw.trim();
        if raw.is_empty() {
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
    let t = t
        .strip_prefix("let ")
        .or_else(|| t.strip_prefix("var "))
        .unwrap_or(t);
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

fn try_var(code: &str) -> Option<&str> {
    let t = code.trim();
    let rest = t.strip_prefix("try=")?;
    let var = rest.trim_end_matches(':').trim();
    if var.is_empty() || var.contains(char::is_whitespace) {
        None
    } else {
        Some(var)
    }
}

fn add(out: &mut Vec<Finding>, line: &Line<'_>, code: &'static str, offset: usize, message: &str) {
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
    fn recursion_without_control_is_flagged() {
        let text = "[函数]f\n    $f$\n";
        assert!(codes(text).contains(&"T3-005"));
        let guarded = "如果:%n% > 0\n    [函数]f\n        如果:%n% > 0\n            $f$\n        结束\n结束\n";
        assert!(!codes(guarded).contains(&"T3-005"));
    }

    #[test]
    fn swallowed_try_is_flagged() {
        let text = "[f]main\n    try=错:\n        $执行 %a%$\n        $执行 %b%$\n    结束\n";
        assert!(codes(text).contains(&"T3-006"));
        let handled =
            "[f]main\n    try=错:\n        $执行 %a%$\n        $执行 %b%$\n    结束\n    如果:%错%!=\n        a:%错.信息%\n    结束\n";
        assert!(!codes(handled).contains(&"T3-006"));
    }

    /// 单行函数调用的 try 是「尽力而为」写法，不再提示吞错。
    #[test]
    fn single_call_try_is_not_flagged() {
        let text = "[f]main\n    try=错:\n        $关闭连接$\n    结束\n";
        assert!(!codes(text).contains(&"T3-006"));
    }

    #[test]
    fn suppression_line_and_next_line_work() {
        let text = "$创建Shell终端 x$ // lint-disable-line T3-001 测试\n// lint-disable-next-line T3-002 测试\nSQL:select * from t where id = %id%\n";
        assert!(codes(text).is_empty());
    }

    #[test]
    fn http_delete_is_not_sql() {
        let text = "忽:$!自己.请求 DELETE /v2/groups/%群%/messages/%消% %空%$\n";
        assert!(!codes(text).contains(&"T3-002"));
    }

    #[test]
    fn try_error_checked_after_block_is_not_swallowed() {
        let text =
            "[f]main\n    try=错:\n        $下载文件 %a% %b%\n    结束\n    如果:%错%==\n        a:1\n    结束\n";
        assert!(!codes(text).contains(&"T3-006"));
    }

    /// `结束` 后先搭结果对象、再判断错误变量，也是已处理；不要误报吞错。
    #[test]
    fn try_error_checked_after_setup_lines_is_not_swallowed() {
        let text = "[f]main\n    try=错:\n        $启动进程 %a% %b%\n    结束\n    果:@{\n        command:%a%\n    }\n    如果:%错%!=\n        果.status:error\n    否则\n        果.status:ok\n    如果尾\n";
        assert!(!codes(text).contains(&"T3-006"));
    }

    #[test]
    fn url_comment_is_not_treated_as_comment() {
        let text = "$创建访问 http://127.0.0.1/private$\n";
        assert!(!codes(text).contains(&"T3-001"));
        assert!(!codes(text).contains(&"T3-002"));
    }
}
