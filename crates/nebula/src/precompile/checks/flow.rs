//! 预编译检测：flow 类规则。

use crate::model::{BuildWarning, EnumDecl};
use std::collections::HashMap;

use crate::parser::shared::{for_each_code_line, text_box_open};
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
        crate::diagnostic::code::LOOP_COUNT_ZERO,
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

/// finally 的静态检查：必须紧跟 try；finally 内的跳出不会改变外层结果，给出警告。
pub(crate) fn check_finally_usage(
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

/// 匹配块静态检查：不可达分支（`NEB0040`）与枚举穷尽性（`NEB0081`），一次扫描。
///
/// 直接在**原始源码行**上按块栈判定，不依赖 `normalize_indent_if` 生成的内部行标记：
/// 块边界由 `结束` / `如果尾` 与分支缩进共同确定。穷尽性只处理能静态确定枚举名的匹配块
/// （`%X.变体%` 且 `X` 唯一来自 `$枚举 名 ...$`），任何一步不能确定就跳过，不做猜测。
pub(crate) fn check_match_blocks(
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
                let is_branch_head = t.starts_with(crate::syntax::MATCH_CASE_HEAD) || t == "否则";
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
            let rest = t.trim_start_matches(crate::syntax::MATCH_CASE_HEAD).trim();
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
pub(crate) fn enum_vars(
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
pub(crate) fn enum_ctor_name(value: &str) -> Option<String> {
    let v = value.trim();
    let rest = v.strip_prefix('$')?.strip_suffix('$')?;
    let mut parts = rest.split_whitespace();
    if parts.next()? != "枚举" {
        return None;
    }
    parts.next().map(str::to_string)
}

/// 匹配对象 `%X.变体%` → 变量名 `X`；其它形态返回 None。
pub(crate) fn match_target_enum(expr: &str, var_enum: &HashMap<String, String>) -> Option<String> {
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

/// 函数正文最后一条有效语句是 `返回` / `return` 时告警。
///
/// 函数走到正文末尾本来就会结束，并把累积的输出作为返回值带出：
/// 末尾不带值的 `返回` 不改变结果；带值的 `返回 值` 也可以直接写成 `值` 输出行。
/// 块内（判断 / 循环 / try 等）的 `返回` 是提前退出，删掉会改变控制流，不能报。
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
    let Some(&i) = code_lines.last() else {
        return;
    };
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
        crate::diagnostic::code::TAIL_RETURN,
        "warning",
        dic_path,
        line,
        crate::diagnostic::indent_column(&texts[i]),
        message,
    ));
}

/// 文件末尾连续的 `如果尾` / `结束` 是多余收尾：文件末尾仍开着的块按隐式收尾处理，
/// 删掉末尾这些闭合行，块体会一直延伸到文件末尾，运行结果一致。
/// 只检查文件末尾的连续闭合行；函数 / 词条之间仍必须闭合，否则后续词条会被并进块里（NEB0089）。
pub(crate) fn check_tail_block_close(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, raw| {
        if !raw.trim().is_empty() {
            code.push(idx);
        }
    });
    for &i in code.iter().rev() {
        let t = lines[i].trim();
        let kind = if crate::syntax::close_repeat(t, "如果尾").is_some() {
            "如果尾"
        } else if crate::syntax::close_repeat(t, "结束").is_some() {
            "结束"
        } else {
            break;
        };
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::TAIL_BLOCK_CLOSE,
            "warning",
            dic_path,
            (i + 1) as i64,
            crate::diagnostic::indent_column(&lines[i]),
            format!(
                "文件末尾多余的 `{t}`：文件末尾仍开着的块会自动收尾，末尾的 `{kind}` 可以省略；删除本行后块体会一直延伸到文件末尾，结果一致"
            ),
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
            code.push((idx, crate::diagnostic::indent_column(raw), t.to_string()));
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
            crate::diagnostic::code::NESTED_IF_MERGE,
            "warning",
            dic_path,
            (*idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[*idx]),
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
    !cond.is_empty() && !cond.contains(['|', '[', ']', '(', ')', '?', '$'])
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

/// 裸输出行紧跟无值 `返回`：`$函数$` / `@结构体名 参数...` + `返回` 可合并成 `返回 <输出>`。
///
/// 输出行先输出、`返回` 再把「上方输出」当返回值带出；`返回 <输出>` 走 HaltOut，
/// 直接把输出拼进已有输出并返回，两步合一，不依赖「输出即返回值」这条隐式规则。
/// 函数正文末尾那条 `返回` 归 NEB0090（建议整行删掉），不重复报。
/// 同一块里上方已经有别的裸输出行时，`返回` 本来就在带出上方输出，合并最后一行省不掉这条隐式规则，不报。
pub(crate) fn check_output_before_return(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::types::Type)>>,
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
        if !crate::syntax::is_call_line(out) && !super::syntax::struct_ref_with_args(out, structs) {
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
            if !raw.starts_with([' ', '\t']) && crate::syntax::parse_entry_head(t).is_some() {
                break;
            }
            if crate::syntax::is_call_line(t) || super::syntax::struct_ref_with_args(t, structs) {
                has_prev_output = true;
                break;
            }
        }
        if has_prev_output {
            continue;
        }
        // 函数正文末尾那条无值 `返回`：NEB0090 已经建议整行删掉，两处提示会打架。
        let mut tracker = crate::syntax::BlockTracker::new();
        for (j, raw) in lines.iter().enumerate().take(ret_idx) {
            if raw.trim().is_empty() {
                continue;
            }
            tracker.feed_with_next(raw, crate::syntax::next_nonblank_line(lines, j + 1));
        }
        let last_in_entry = match code.get(pos + 2) {
            None => true,
            Some(&n) => {
                !lines[n].starts_with([' ', '\t'])
                    && crate::syntax::parse_entry_head(lines[n].trim()).is_some()
            }
        };
        if !tracker.is_open() && last_in_entry {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::diagnostic::code::OUTPUT_BEFORE_RETURN,
            "warning",
            dic_path,
            (ret_idx + 1) as i64,
            crate::diagnostic::indent_column(&lines[ret_idx]),
            format!(
                "裸输出 `{out}` 后紧跟无值 `{ret}`：输出行可直接写成 `{ret} {out}` 并删掉原来的 `{ret}`，两步合一，也不依赖「输出即返回值」这条隐式规则"
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    use crate::model::BuildWarning;

    /// 以固定测试词库名构建并返回预编译警告。
    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        crate::parser::build_dic(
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
