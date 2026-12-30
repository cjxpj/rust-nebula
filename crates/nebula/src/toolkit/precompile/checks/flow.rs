//! 预编译检测：flow 类规则。

use crate::runtime::core::model::{BuildWarning, EnumDecl};
use std::collections::HashMap;

use crate::lang::parser::shared::{for_each_code_line, text_box_open};
use super::syntax::anonymous_block_close;
/// 字面量范围循环的起点不小于终点时报 NEB0041：范围含起点、不含终点，
/// 起点等于终点也是空区间，循环体一次都不会执行。
pub(crate) fn check_reversed_literal_range(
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
        crate::lang::diagnostic::code::LOOP_RANGE_REVERSED,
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
pub(crate) fn check_range_missing_bound(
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
        crate::lang::diagnostic::code::LOOP_RANGE_MISSING_BOUND,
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
pub(crate) fn warn_zero_literal_count(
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
        crate::lang::diagnostic::code::LOOP_COUNT_ZERO,
        "warning",
        dic_path,
        line,
        column,
        "循环次数为 0，循环体不会执行；次数默认就是 0，请填写实际次数（无限循环请改用 条件循环:）",
    ));
}

/// 预扫描循环框开启行：`LOOP_OPEN` 必须携带 `=` 指定次数（变量=次数 / 变量=起始~终止）。
pub(crate) fn check_loop_count_required(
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
        let head = t.strip_prefix("let ").unwrap_or(t);
        if let Some(rest) = head.strip_prefix(crate::lang::syntax::LOOP_OPEN) {
            let rest = rest.strip_prefix("let ").unwrap_or(rest);
            let line = line_nums.get(i).copied().unwrap_or((i + 1) as i64);
            if !rest.contains('=') && rest.trim().parse::<i64>().is_err() {
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::LOOP_COUNT_REQUIRED,
                    "error",
                    dic_path,
                    line,
                    crate::lang::diagnostic::indent_column(&lines[i]),
                    "循环框缺少 `=`：必须写 `循环:i=次数`、`循环:整数次数`（如 `循环:10`）或 `循环:i=起始~终止`；永不自动退出的循环请改用 `条件循环:条件`",
                ));
            } else {
                let column = crate::lang::diagnostic::indent_column(&lines[i]);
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
pub(crate) fn warn_zero_start_range(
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
        crate::lang::diagnostic::code::LOOP_ZERO_START,
        "warning",
        dic_path,
        line,
        column,
        format!(
            "`循环:{var}=0~{end}` 的起点是 0：范围 `0~{end}` 与次数写法 `{end}` 等价（都从 0 跑 {end} 次），直接写 `循环:{var}={end}` 即可"
        ),
    ));
}

/// finally 的静态检查：必须紧跟 try；finally 内的跳出不会改变外层结果，给出警告。
pub(crate) fn check_finally_usage(
    lines: &[String],
    line_nums: &[i64],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut in_finally = false;
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    for (i, line) in lines.iter().enumerate() {
        if in_text_box.get(i).copied().unwrap_or(false) {
            continue;
        }
        let t = line.trim();
        let line_no = line_nums.get(i).copied().unwrap_or(0);
        if t == "finally:" {
            let prev = lines[..i]
                .iter()
                .rev()
                .map(|l| l.trim())
                .find(|l| !l.is_empty());
            if prev != Some(crate::lang::syntax::TRY_CLOSE) {
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::FINALLY_USAGE,
                    "warning",
                    dic_path,
                    line_no,
                    1,
                    "finally 必须紧跟在 `try` 块的 `结尾` 之后（缩进写法要求与 try 同缩进），否则不会与 try 配对",
                ));
            }
            in_finally = true;
            continue;
        }
        if t == crate::lang::syntax::FINALLY_CLOSE {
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
                crate::lang::diagnostic::code::FINALLY_USAGE,
                "warning",
                dic_path,
                line_no,
                1,
                format!("finally 中的 {k} 会覆盖原有结果；请把返回/终止放到 try 之后"),
            ));
        }
    }
}

/// 匹配块静态检查：不可达分支（`NEB0040`）与枚举穷尽性（`NEB0081`），一次扫描。
///
/// 直接在**原始源码行**上按块栈判定，不依赖 `normalize_indent_if` 生成的内部行标记：
/// 块边界由 `结尾` / `如果尾` 与分支缩进共同确定。穷尽性只处理能静态确定枚举名的匹配块
/// （按赋值流追踪到的 `%X.变体%` 或变体名变量），任何一步不能确定就跳过，不做猜测。
pub(crate) fn check_match_blocks(
    lines: &[String],
    enums: &HashMap<String, EnumDecl>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let match_enums = enum_match_targets(lines, enums);

    struct MatchCtx {
        /// 能静态确定的枚举名（赋值流能追踪到 `%X.变体%` 或变体名变量）；未知时为 None。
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
        if !ctx.covered.iter().all(|name| decl.variant(name).is_some()) {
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
            crate::lang::diagnostic::code::ENUM_MATCH_INCOMPLETE,
            "warning",
            dic_path,
            ctx.line,
            1,
            format!(
                "枚举「{enum_name}」的匹配没有覆盖全部变体：缺少 {listed}；请补分支，或在末尾写 `否则` / `如果是:_` 兜底"
            ),
        ));
    };

    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    for (i, raw) in lines.iter().enumerate() {
        if in_text_box.get(i).copied().unwrap_or(false) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        let indent = crate::lang::diagnostic::indent_column(raw).saturating_sub(1) as usize;
        if t == "结尾" {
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
                let is_branch_head = t.starts_with(crate::lang::syntax::MATCH_CASE_HEAD) || t == "否则";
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
                        crate::lang::diagnostic::code::UNREACHABLE_PATTERN,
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
            let rest = t.trim_start_matches(crate::lang::syntax::MATCH_CASE_HEAD).trim();
            if rest.is_empty() {
                continue;
            }
            let (pat, guard) = crate::lang::pattern::split_guard(rest);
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
                        crate::lang::diagnostic::code::UNREACHABLE_PATTERN,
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
                        crate::lang::diagnostic::code::UNREACHABLE_PATTERN,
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
            if !crate::lang::syntax::is_match_block_header(lines, i) {
                continue;
            }
            let ctx = MatchCtx {
                enum_name: match_enums.get(&i).cloned(),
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
        if crate::lang::syntax::block_open(t).is_some() {
            stack.push(Frame::Other);
        }
    }
    // 文件末尾未闭合的匹配块（缺 `结尾` 不再报错）：仍然结算一次。
    while let Some(frame) = stack.pop() {
        if let Frame::Match(ctx) = frame {
            settle(ctx, warnings);
        }
    }
}

/// 从整段 `$枚举 枚举名 变体 ...$` 里取出枚举名；不是这个形态就返回 None。
pub(crate) fn enum_ctor_name(value: &str) -> Option<String> {
    let v = value.trim();
    let rest = v.strip_prefix('$')?.strip_suffix('$')?;
    let mut parts = rest.split_whitespace();
    if parts.next()? != "枚举" {
        return None;
    }
    parts.next().map(str::to_string)
}

/// 变量在赋值流里的静态归属。
#[derive(Clone, PartialEq, Eq)]
enum EnumFlowValue {
    /// 枚举实例映射（`$枚举 名 ...$` 或复制自其它枚举实例变量）。
    Instance(String),
    /// 变体名字符串（`%X.变体%` 或复制自其它变体名变量）。
    Variant(String),
}

type EnumFlow = HashMap<String, EnumFlowValue>;

#[derive(Clone, Copy)]
enum FlowFrameKind {
    /// 判断块：`如果:` / `否则如果:` / `否则` 共享一个 `如果尾`。
    If { has_else: bool },
    /// 匹配块：`如果是:` / `否则` 共享一个 `结尾`。
    Match,
    /// 循环 / try / 事务 / 函数框等：块体可能不执行，闭合时与进入前状态合并。
    Maybe,
}

/// 控制流块的一帧：保存进入前状态与已完成分支的合并结果。
struct FlowFrame {
    kind: FlowFrameKind,
    entry: EnumFlow,
    merged: Option<EnumFlow>,
}

impl FlowFrame {
    fn new(kind: FlowFrameKind, entry: EnumFlow) -> Self {
        Self {
            kind,
            entry,
            merged: None,
        }
    }
}

/// 两个分支状态汇合：只有两边都存在且类型一致的变量继续保留，其余视为未知。
fn join_enum_flow(a: &EnumFlow, b: &EnumFlow) -> EnumFlow {
    a.iter()
        .filter(|(k, v)| b.get(*k) == Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// `child` 是否是 `parent` 下的点路径成员。
fn is_subpath(parent: &str, child: &str) -> bool {
    child.len() > parent.len()
        && child.starts_with(parent)
        && child.as_bytes()[parent.len()] == b'.'
}

/// 写入或清除一个变量 / 点路径：同时清掉它的子路径与已失效的父路径缓存。
fn set_enum_flow(state: &mut EnumFlow, key: &str, val: Option<EnumFlowValue>) {
    state.retain(|k, _| k != key && !is_subpath(key, k) && !is_subpath(k, key));
    if let Some(v) = val {
        state.insert(key.to_string(), v);
    }
}

fn plain_flow_seg(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 把 `%...%` / `%@...%` 引用拆成点路径；不是单个纯引用时返回 None。
fn parse_ref_path(expr: &str) -> Option<Vec<String>> {
    let e = expr.trim();
    let e = e.strip_prefix("%@").or_else(|| e.strip_prefix('%'))?;
    let e = e.strip_suffix('%')?;
    parse_ref_segments(e)
}

fn parse_ref_segments(seg: &str) -> Option<Vec<String>> {
    let mut s = seg.trim();
    if s.is_empty() || s.contains('%') || s.chars().any(char::is_whitespace) {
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
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let parts: Vec<String> = s.split('.').map(str::to_string).collect();
    parts.iter().all(|p| plain_flow_seg(p)).then_some(parts)
}

/// 解析一个变量引用的静态归属：整值复制保留类型，`%X.变体%` 从枚举实例取变体名。
fn resolve_enum_value_ref(parts: &[String], state: &EnumFlow) -> Option<EnumFlowValue> {
    if let Some(v) = state.get(&parts.join(".")) {
        return Some(v.clone());
    }
    if parts.len() >= 2 && parts.last().map(String::as_str) == Some("变体") {
        let base = parts[..parts.len() - 1].join(".");
        if let Some(EnumFlowValue::Instance(name)) = state.get(&base) {
            return Some(EnumFlowValue::Variant(name.clone()));
        }
    }
    None
}

/// 赋值右值的静态归属：枚举构造、枚举实例复制或变体名读取，其余一律未知。
fn resolve_rhs_enum(
    value: &str,
    state: &EnumFlow,
    enums: &HashMap<String, EnumDecl>,
) -> Option<EnumFlowValue> {
    let v = value.trim();
    if let Some(name) = enum_ctor_name(v) {
        return enums
            .contains_key(&name)
            .then_some(EnumFlowValue::Instance(name));
    }
    let parts = parse_ref_path(v)?;
    resolve_enum_value_ref(&parts, state)
}

/// 匹配目标指向的枚举：`%X.变体%` 或已绑定到枚举变体名的变量 `%V%`。
fn resolve_match_enum(expr: &str, state: &EnumFlow) -> Option<String> {
    let parts = parse_ref_path(expr)?;
    match resolve_enum_value_ref(&parts, state)? {
        EnumFlowValue::Variant(name) => Some(name),
        // 直接匹配枚举实例映射不是按变体名分支，不参与穷尽性检查。
        EnumFlowValue::Instance(_) => None,
    }
}

/// `$JSON设置` / `$JSON设置文本` 会原地改写第一个变量参数，命中的变量类型作废。
fn invalidate_mutated_enum_vars(t: &str, state: &mut EnumFlow) {
    for fname in ["JSON设置文本", "JSON设置"] {
        let needle = format!("${fname}");
        let mut from = 0usize;
        while let Some(rel) = t[from..].find(&needle) {
            let pos = from + rel + needle.len();
            from = pos;
            let rest = &t[pos..];
            let boundary = rest.is_empty()
                || rest.starts_with('$')
                || rest.chars().next().is_some_and(char::is_whitespace);
            if !boundary {
                continue;
            }
            let Some(start) = rest.find('%') else { continue };
            let after = &rest[start + 1..];
            let Some(end) = after.find('%') else { continue };
            let Some(parts) = parse_ref_segments(&after[..end]) else { continue };
            let key = parts.join(".");
            set_enum_flow(state, &key, None);
        }
    }
}

/// 处理一行普通代码对变量 / 成员类型的影响。
fn apply_enum_flow_line(t: &str, state: &mut EnumFlow, enums: &HashMap<String, EnumDecl>) {
    invalidate_mutated_enum_vars(t, state);
    if let Some((base, path, value_at, str_)) = crate::lang::syntax::json_member_write_path(t) {
        if plain_flow_seg(base) && path.iter().all(|p| plain_flow_seg(p)) {
            let key = format!("{base}.{}", path.join("."));
            let kind = if str_ {
                None
            } else {
                resolve_rhs_enum(&t[value_at..], state, enums)
            };
            set_enum_flow(state, &key, kind);
        }
        return;
    }
    if let Some((base, path, _, _)) = crate::lang::syntax::json_member_append_path(t) {
        if plain_flow_seg(base) && path.iter().all(|p| plain_flow_seg(p)) {
            let key = format!("{base}.{}", path.join("."));
            set_enum_flow(state, &key, None);
        }
        return;
    }
    let Some(a) = crate::lang::syntax::lex_assign(t) else {
        return;
    };
    let raw_key = a.key.trim();
    if raw_key.is_empty() || raw_key.contains('%') {
        return;
    }
    let kind = if a.op == crate::lang::syntax::AssignOp::Value {
        resolve_rhs_enum(&a.value, state, enums)
    } else {
        None
    };
    for raw in raw_key.split(',') {
        let key = raw.trim().trim_start_matches('*');
        if !plain_flow_seg(key) {
            continue;
        }
        set_enum_flow(state, key, kind.clone());
    }
}

/// 把当前分支状态并入帧的合并结果。
fn finish_flow_branch(frame: &mut FlowFrame, state: &EnumFlow) {
    frame.merged = Some(match frame.merged.take() {
        Some(merged) => join_enum_flow(&merged, state),
        None => state.clone(),
    });
}

/// 收尾一个判断块：取所有分支的合并结果，没有 `否则` 时还要并入进入前状态。
fn finalize_if_frame(mut frame: FlowFrame, state: &mut EnumFlow) {
    finish_flow_branch(&mut frame, state);
    let FlowFrame { kind, entry, merged } = frame;
    let FlowFrameKind::If { has_else } = kind else {
        return;
    };
    let mut out = merged.unwrap_or_else(|| entry.clone());
    if !has_else {
        out = join_enum_flow(&entry, &out);
    }
    *state = out;
}

/// `如果尾` 闭合最近的判断块。
fn close_if_frame(frames: &mut Vec<FlowFrame>, state: &mut EnumFlow) {
    while let Some(frame) = frames.pop() {
        if matches!(frame.kind, FlowFrameKind::If { .. }) {
            finalize_if_frame(frame, state);
            return;
        }
    }
}

/// `结尾` 闭合最近的块。
fn close_flow_frame(frames: &mut Vec<FlowFrame>, state: &mut EnumFlow) {
    let Some(mut frame) = frames.pop() else {
        return;
    };
    match frame.kind {
        FlowFrameKind::If { .. } => finalize_if_frame(frame, state),
        FlowFrameKind::Match => {
            finish_flow_branch(&mut frame, state);
            let FlowFrame { entry, merged, .. } = frame;
            let branch = merged.unwrap_or_else(|| entry.clone());
            *state = join_enum_flow(&entry, &branch);
        }
        FlowFrameKind::Maybe => {
            let joined = join_enum_flow(&frame.entry, state);
            *state = joined;
        }
    }
}

/// 按词条内赋值流推断每个 `匹配:` 行匹配的枚举名，键为行下标（从 0 起）。
///
/// 能跟踪的来源：`$枚举 名 ...$` 构造、整值复制 `%实例%`、读取变体名 `%实例.变体%`，
/// 以及同形点路径写入 `对象.状态:$枚举 名 ...$`。变量被重新赋值、被成员写入或
/// `$JSON设置` 改写后类型作废；判断 / 匹配分支在闭合处按「两边一致才保留」合并，
/// 循环 / try 等块体可能不执行，闭合时与进入前状态合并。普通词条以 `[f]初始化`
/// 结束时确定的模块变量类型为初始状态，词条之间互不影响。任何一步不能确定就跳过。
fn enum_match_targets(
    lines: &[String],
    enums: &HashMap<String, EnumDecl>,
) -> HashMap<usize, String> {
    // 先跑一遍取 `[f]初始化` 结束时留下的模块变量，再据此分析其余词条。
    let (_, init_state) = scan_enum_flow(lines, enums, &EnumFlow::new());
    scan_enum_flow(lines, enums, &init_state).0
}

fn scan_enum_flow(
    lines: &[String],
    enums: &HashMap<String, EnumDecl>,
    seed: &EnumFlow,
) -> (HashMap<usize, String>, EnumFlow) {
    let mut targets = HashMap::new();
    let mut state: EnumFlow = seed.clone();
    let mut init_state: EnumFlow = seed.clone();
    let mut in_init = false;
    let mut frames: Vec<FlowFrame> = Vec::new();
    let mut structs: Vec<char> = Vec::new();

    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if t.is_empty() {
            return;
        }
        // 结构块（`@名{ … }` 等）正文是字面量，不改变外部变量类型。
        if let Some(&closer) = structs.last() {
            if t.len() == 1 && t.starts_with(closer) {
                structs.pop();
                return;
            }
            if let Some(k) = crate::lang::syntax::struct_block_open(t) {
                structs.push(k.closer());
            }
            return;
        }
        if let Some(k) = crate::lang::syntax::struct_block_open(t) {
            apply_enum_flow_line(t, &mut state, enums);
            structs.push(k.closer());
            return;
        }
        // 词条头重置作用域：`[f]初始化` 从空状态开始并记录结束时模块变量，
        // 其余词条以该模块状态为起点。
        if !raw.starts_with(char::is_whitespace) {
            if let Some(head) = crate::lang::syntax::parse_entry_head(t) {
                if in_init {
                    init_state = state.clone();
                }
                in_init = crate::lang::syntax::entry_names(&head).contains(&"初始化");
                state = if in_init {
                    EnumFlow::new()
                } else {
                    seed.clone()
                };
                frames.clear();
                return;
            }
        }
        if let Some(n) = crate::lang::syntax::close_repeat(t, "如果尾") {
            for _ in 0..n {
                close_if_frame(&mut frames, &mut state);
            }
            return;
        }
        if let Some(n) = crate::lang::syntax::close_repeat(t, "结尾") {
            for _ in 0..n {
                close_flow_frame(&mut frames, &mut state);
            }
            return;
        }
        if t == "如果:" || crate::lang::syntax::python_if_header(t).is_some() {
            frames.push(FlowFrame::new(
                FlowFrameKind::If { has_else: false },
                state.clone(),
            ));
            return;
        }
        if crate::lang::syntax::python_elif_header(t).is_some() {
            if let Some(frame) = frames.last_mut() {
                if matches!(frame.kind, FlowFrameKind::If { .. }) {
                    finish_flow_branch(frame, &state);
                    state = frame.entry.clone();
                }
            }
            return;
        }
        if t == "否则" {
            if let Some(frame) = frames.last_mut() {
                match frame.kind {
                    FlowFrameKind::If { .. } => {
                        finish_flow_branch(frame, &state);
                        state = frame.entry.clone();
                        if let FlowFrameKind::If { has_else } = &mut frame.kind {
                            *has_else = true;
                        }
                    }
                    FlowFrameKind::Match => {
                        finish_flow_branch(frame, &state);
                        state = frame.entry.clone();
                    }
                    FlowFrameKind::Maybe => {}
                }
            }
            return;
        }
        if t.starts_with(crate::lang::syntax::MATCH_CASE_HEAD) {
            if let Some(frame) = frames.last_mut() {
                if matches!(frame.kind, FlowFrameKind::Match) {
                    finish_flow_branch(frame, &state);
                    state = frame.entry.clone();
                }
            }
            return;
        }
        if t.starts_with("匹配:") {
            if crate::lang::syntax::is_match_block_header(lines, idx) {
                if let Some(name) = resolve_match_enum(t.trim_start_matches("匹配:"), &state) {
                    targets.insert(idx, name);
                }
                frames.push(FlowFrame::new(FlowFrameKind::Match, state.clone()));
            } else {
                apply_enum_flow_line(t, &mut state, enums);
            }
            return;
        }
        if let Some(kind) = crate::lang::syntax::block_open(t) {
            apply_enum_flow_line(t, &mut state, enums);
            if !matches!(
                kind,
                crate::lang::syntax::BlockKind::ValText | crate::lang::syntax::BlockKind::ValTextr
            ) {
                frames.push(FlowFrame::new(FlowFrameKind::Maybe, state.clone()));
            }
            return;
        }
        apply_enum_flow_line(t, &mut state, enums);
    });
    if in_init {
        init_state = state;
    }
    (targets, init_state)
}

/// 函数正文尾部（含后面只剩 `如果尾` / `结尾` 闭合行的分支）是 `返回` / `return` 时告警。
///
/// 函数走到正文末尾本来就会结束，并把累积的输出作为返回值带出：
/// 末尾不带值的 `返回` 不改变结果；带值的 `返回 值` 也可以直接写成 `值` 输出行。
/// 循环 / 事务 / 函数框内的 `返回` 以及后面还有语句的返回会改变控制流，不报。
/// 块展开生成的 `返回 %_对象N%`（来自 `返回 @{ … }` 的闭合行）不是用户写的收尾返回，也要跳过。
pub(crate) fn check_tail_return(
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
    // 跳过末尾连续闭合行（`如果尾` / `结尾` 及折叠写法），找到函数主干最后一条语句。
    let mut end = code_lines.len();
    while end > 0 {
        let t = texts[code_lines[end - 1]].trim();
        if crate::lang::syntax::close_repeat(t, "如果尾").is_some()
            || crate::lang::syntax::close_repeat(t, "结尾").is_some()
        {
            end -= 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return;
    }
    let i = code_lines[end - 1];
    let tail = texts[i].trim();
    let ret_val = if matches!(tail, "返回" | "return") {
        None
    } else if let Some(v) = tail
        .strip_prefix("返回 ")
        .or_else(|| tail.strip_prefix("return "))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(v)
    } else {
        return;
    };
    // 回放块状态：只有处于判断 / 匹配 / try 分支内且后面没有别的语句时，
    // 删掉 / 改写这条 `返回` 才与自然走到函数结尾等价；循环、事务等里的返回不能动。
    let mut tracker = crate::lang::syntax::BlockTracker::new();
    for (j, raw) in texts.iter().enumerate().take(i) {
        if raw.trim().is_empty() {
            continue;
        }
        tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(texts, j + 1));
    }
    if !tracker.tail_return_safe() {
        return;
    }
    let line = line_nums
        .get(i)
        .copied()
        .filter(|n| *n > 0)
        .unwrap_or(fallback_line);
    let message = if let Some(v) = ret_val {
        // 展开阶段会把 `返回 @{ … }` 的闭合行改写成 `返回 %_对象N%`（数组 / 结构体同理），
        // 那不是用户手写的收尾返回，跳过以免误报。
        let generated = v
            .strip_prefix('%')
            .and_then(|s| s.strip_suffix('%'))
            .is_some_and(|inner| {
                inner.split('.').any(|seg| {
                    seg.strip_prefix('_').is_some_and(|rest| {
                        rest.starts_with("对象")
                            || rest.starts_with("结构")
                            || rest.starts_with("数组")
                    })
                })
            });
        // `返回 @名{}` 没有等价的裸输出写法，跳过这种特例。
        let not_output = v.starts_with('@') && (v.contains('{') || v.contains('%'));
        if generated || not_output {
            return;
        }
        format!(
            "函数「{trigger}」正文结尾的 `{tail}` 不必写返回：函数走到正文末尾时输出会自动作为返回值带出；直接写 `{v}` 作为输出行即可"
        )
    } else if code_lines.len() == 1 {
        // 正文只有这一条裸 `返回` 时，函数本身就是无用的空函数：删这一行只是把它变成
        // 真正的空函数（NEB0088），所以提示应指向「删函数 / 写注释」，而不是「删这一行」。
        format!(
            "函数「{trigger}」正文只有一条不带值的 `返回`：等价于空函数，删掉这一行也还是空函数；不需要这个函数就删除整个函数，或写一行注释占位，需要返回值就直接把值写成输出行"
        )
    } else {
        format!(
            "函数「{trigger}」正文结尾多余的 `返回`：上方的输出在走到正文末尾时就会自动作为返回值带出，末尾这条不带值的 `返回` 不会改变结果；请删除，需要返回值就直接把值写成输出行"
        )
    };
    warnings.push(BuildWarning::new(
        crate::lang::diagnostic::code::TAIL_RETURN,
        "warning",
        dic_path,
        line,
        crate::lang::diagnostic::indent_column(&texts[i]),
        message,
    ));
}

/// 词条 / 文件末尾多余的 `如果尾` / `结尾`：后面只剩空行 / 注释或直接到文件末尾时，
/// 空行（后接下一个词条头）与文件末尾都会隐式收尾尚未闭合的块，删掉闭合行结果一致。
/// 闭合行后还有本词条正文语句时不报。
pub(crate) fn check_tail_block_close(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut is_code = vec![false; lines.len()];
    for_each_code_line(lines, |idx, raw| {
        if !raw.trim().is_empty() {
            is_code[idx] = true;
        }
    });
    for (i, raw) in lines.iter().enumerate() {
        if !is_code[i] {
            continue;
        }
        let t = raw.trim();
        let kind = if crate::lang::syntax::close_repeat(t, "如果尾").is_some() {
            "如果尾"
        } else if crate::lang::syntax::close_repeat(t, "结尾").is_some() {
            "结尾"
        } else {
            continue;
        };
        let mut saw_blank = false;
        let mut next_is_entry = false;
        let mut next_is_code = false;
        for (k, later) in lines.iter().enumerate().skip(i + 1) {
            let lt = later.trim();
            if !is_code[k] {
                if lt.is_empty() {
                    saw_blank = true;
                }
                continue;
            }
            if crate::lang::syntax::close_repeat(lt, "如果尾").is_some()
                || crate::lang::syntax::close_repeat(lt, "结尾").is_some()
            {
                continue;
            }
            next_is_code = true;
            next_is_entry = saw_blank && crate::lang::syntax::is_any_entry_head_line(lt);
            break;
        }
        if next_is_code && !next_is_entry {
            continue;
        }
        let message = if next_is_code {
            format!(
                "词条末尾多余的 `{t}`：遇到空行时未闭合的块会自动收尾，末尾的 `{kind}` 可以省略；删除本行后块体会延伸到空行，结果一致"
            )
        } else {
            format!(
                "文件末尾多余的 `{t}`：文件末尾仍开着的块会自动收尾，末尾的 `{kind}` 可以省略；删除本行后块体会一直延伸到文件末尾，结果一致"
            )
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::TAIL_BLOCK_CLOSE,
            "warning",
            dic_path,
            (i + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            message,
        ));
    }
}

/// 外层判断体只套一条嵌套判断（NEB0110）：
///
/// ```text
/// 如果:%群%==
///     如果:%友%==
///         返回
///     如果尾
/// 如果尾
/// ```
///
/// 外层块体只有这条嵌套判断、两层都没有 `否则` / `否则如果` 时，两层等价于
/// `如果:%群%==&&%友%==`，少一层缩进和一条 `如果尾`。
/// 条件里含 `|` / 方括号 / 括号 / 三目 / `$调用$` 时不报：合并会改变优先级、
/// 方括号求值路径，或让原本不执行的条件被提前求值。
pub(crate) fn check_nested_if_merge(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    // (原行下标, 缩进列, 去空白后的文本)：注释与文本框正文不参与结构判断。
    let mut code: Vec<(usize, i64, String)> = Vec::new();
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        if !t.is_empty() {
            code.push((idx, crate::lang::diagnostic::indent_column(raw), t.to_string()));
        }
    });
    let mut i = 0usize;
    while i + 2 < code.len() {
        let (idx, indent, outer_text) = &code[i];
        let Some((head, outer)) = if_block_head(outer_text) else {
            i += 1;
            continue;
        };
        let (_, inner_indent, inner_text) = &code[i + 1];
        let Some((_, inner)) = if_block_head(inner_text) else {
            i += 1;
            continue;
        };
        if *inner_indent <= *indent || !mergeable_cond(outer) || !mergeable_cond(inner) {
            i += 1;
            continue;
        }
        // 找内层判断的匹配 `如果尾`，同时看内层同一缩进有没有 `否则` 分支。
        let mut depth = 1usize;
        let mut has_else = false;
        let mut close = None;
        let mut j = i + 2;
        while j < code.len() {
            let (_, ind, t) = &code[j];
            let is_else = *ind == *inner_indent
                && (t.starts_with("否则如果:")
                    || t.starts_with("elif:")
                    || t.as_str() == "否则"
                    || t.as_str() == "else");
            has_else |= is_else;
            if if_block_head(t).is_some() {
                depth += 1;
            } else if t.as_str() == "如果尾" {
                depth -= 1;
                if depth == 0 {
                    close = Some(j);
                    break;
                }
            }
            j += 1;
        }
        let Some(close) = close else {
            i += 1;
            continue;
        };
        // 外层块体只能有这一条嵌套判断：内层 `如果尾` 后必须紧跟同缩进的外层 `如果尾`。
        let outer_closed = code
            .get(close + 1)
            .is_some_and(|(_, ind, t)| *ind == *indent && t.as_str() == "如果尾");
        if has_else || !outer_closed {
            i += 1;
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::NESTED_IF_MERGE,
            "warning",
            dic_path,
            (*idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[*idx]),
            format!(
                "`{head}{outer}` 的块体只有一条 `{head}{inner}`：两层判断可合并成 `{head}{outer}&&{inner}`，\
                 少一层缩进和一个 `如果尾`"
            ),
        ));
        i += 1;
    }
}

/// 判断块头：`如果:条件` / `if:条件` → (块头原文, 去空白条件)。
pub(crate) fn if_block_head(t: &str) -> Option<(&'static str, &str)> {
    if let Some(rest) = t.strip_prefix("如果:") {
        return Some(("如果:", rest.trim()));
    }
    t.strip_prefix("if:").map(|rest| ("if:", rest.trim()))
}

/// 两个判断条件能否直接用 `&&` 合并：含 `||` / 按位符 / 方括号 / 括号 / 三目 / `$调用$` 时
/// 优先级、求值路径或求值时机可能改变，保持原写法。
pub(crate) fn mergeable_cond(cond: &str) -> bool {
    // `;` 是初始化分隔符：初始化语句不能直接拼进 `&&` 条件。
    !cond.is_empty() && !cond.contains(['|', '[', ']', '(', ')', '?', '$', ';'])
}

/// 匿名结构块紧跟无值 `返回`：`@{ … }` + `返回` 可以合并成 `返回 @{ … }`。
///
/// 匿名块闭合处的展开是 `%临时%`（输出实例），随后那条 `返回` 再把「上方输出」当返回值带出；
/// 写成 `返回 @{ … }` 时闭合处展开成 `返回 %临时%`，块直接把实例作为返回值，不经过输出缓冲。
/// 两条路径的调用结果一致（`params_and_lint` 里比对输出）。
///
/// 函数正文末尾那条 `返回` 归 NEB0090 管（它的建议是整行删掉），这里不重复报；
/// 带变量名的块（`出:@{ … }`）闭合时不输出实例，两种写法不等价，也不报。
pub(crate) fn check_block_before_return(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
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
            .find(|&n| crate::lang::syntax::parse_entry_head(lines[n].trim()).is_some())
            .unwrap_or(lines.len());
        if !code[cpos + 2..].iter().any(|&n| n < entry_end) {
            continue;
        }
        let head = lines[idx].trim();
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::STRUCT_BLOCK_BEFORE_RETURN,
            "warning",
            dic_path,
            (ret + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[ret]),
            format!(
                "匿名结构块 `{head}` 后紧跟无值 `{t}`：块在 `}}` 处先输出实例、`{t}` 再把输出当返回值带出；\
                 直接写 `{t} {head}` 把实例当返回值返回，两步合一，也不依赖「输出即返回值」这条隐式规则"
            ),
        ));
    }
}

/// 裸输出行紧跟无值 `返回`：`$函数$` / `@结构体名 参数...` + `返回` 可合并成 `返回 <输出>`。
///
/// 输出行先输出、`返回` 再把「上方输出」当返回值带出；`返回 <输出>` 走 HaltOut，
/// 直接把输出拼进已有输出并返回，两步合一，不依赖「输出即返回值」这条隐式规则。
/// 函数正文末尾那条 `返回` 归 NEB0090（建议整行删掉），不重复报。
/// 同一块里上方已经有别的裸输出行时，`返回` 本来就在带出上方输出，合并最后一行省不掉这条隐式规则，不报。
pub(crate) fn check_output_before_return(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::lang::types::Type)>>,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, raw| {
        if !raw.trim().is_empty() {
            code.push(idx);
        }
    });
    if code.len() < 2 {
        return;
    }
    for (pos, &idx) in code.iter().enumerate() {
        let Some(&ret_idx) = code.get(pos + 1) else {
            break;
        };
        let out = lines[idx].trim();
        if !crate::lang::syntax::is_call_line(out) && !super::syntax::struct_ref_with_args(out, structs) {
            continue;
        }
        let ret = lines[ret_idx].trim();
        if ret != "返回" && ret != "return" {
            continue;
        }
        // 同一词条上方已有别的裸输出行：`返回` 本来就在把上方输出一起带出，只合并最后一行
        // 并不能去掉「输出即返回值」这条隐式规则，不提示。
        let mut has_prev_output = false;
        for &prev in code[..pos].iter().rev() {
            let raw = &lines[prev];
            let t = raw.trim();
            if !raw.starts_with([' ', '\t']) && crate::lang::syntax::parse_entry_head(t).is_some() {
                break;
            }
            if crate::lang::syntax::is_call_line(t) || super::syntax::struct_ref_with_args(t, structs) {
                has_prev_output = true;
                break;
            }
        }
        if has_prev_output {
            continue;
        }
        // 函数正文末尾那条无值 `返回`：NEB0090 已经建议整行删掉，两处提示会打架。
        let mut tracker = crate::lang::syntax::BlockTracker::new();
        for (j, raw) in lines.iter().enumerate().take(ret_idx) {
            if raw.trim().is_empty() {
                continue;
            }
            tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(lines, j + 1));
        }
        let last_in_entry = match code.get(pos + 2) {
            None => true,
            Some(&n) => {
                !lines[n].starts_with([' ', '\t'])
                    && crate::lang::syntax::parse_entry_head(lines[n].trim()).is_some()
            }
        };
        if !tracker.is_open() && last_in_entry {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::OUTPUT_BEFORE_RETURN,
            "warning",
            dic_path,
            (ret_idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[ret_idx]),
            format!(
                "裸输出 `{out}` 后紧跟无值 `{ret}`：输出行可直接写成 `{ret} {out}` 并删掉原来的 `{ret}`，两步合一，也不依赖「输出即返回值」这条隐式规则"
            ),
        ));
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

    /// finally 必须紧跟 try；正常配对不报，孤立 finally 给出 NEB0038。
    #[test]
    fn finally_must_follow_try() {
        let ok = "[f]main\ntry=错:\n    正文\n结尾\nfinally:\n    清理\n结尾\n";
        assert!(!has_code(
            &build(ok),
            crate::lang::diagnostic::code::FINALLY_USAGE
        ));
        let bad = "[f]main\nfinally:\n    清理\n结尾\n";
        assert!(has_code(
            &build(bad),
            crate::lang::diagnostic::code::FINALLY_USAGE
        ));
    }

    ///文本框正文中的 `finally:` 等块关键字不参与流程检查。
    #[test]
    fn text_box_content_is_not_flow_checked() {
        for delim in ["'''", "\"\"\""] {
            let src = format!("[f]main\na:{delim}\nfinally:\n返回\n{delim}\n%a%\n");
            let w = build(&src);
            assert!(
                !has_code(&w, crate::lang::diagnostic::code::FINALLY_USAGE),
                "{delim}: {:?}",
                w
            );
        }
    }

    /// finally 内的返回不会改变外层结果，静态检查应提示。
    #[test]
    fn jump_in_finally_warns() {
        let src = "[f]main\ntry=错:\n    正文\n结尾\nfinally:\n    返回\n结尾\n";
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::FINALLY_USAGE)
            .collect();
        assert_eq!(hits.len(), 1, "{:?}", hits);
        assert!(hits[0].text.contains("返回"), "{}", hits[0].text);
    }
}
