use super::*;

/// 「Nebula2」归一化：源码用 `如果尾` / `结束` 闭合块——先展开闭合行，再把缩进块改写为内部行内框标记。
/// 判断块只认 `如果尾`，其它块只认 `结束`。文件末尾仍开着的块按隐式收尾处理。
pub fn normalize_indent_if(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    if !has_block_syntax(lines) {
        return normalize_indent_if_core(lines, line_nums, fallback_line);
    }
    let (expanded, expand_issues) = expand_end_blocks(lines, line_nums);
    normalize_expanded_if(&expanded, line_nums, fallback_line, expand_issues)
}

/// 已展开过 `结束` 的源码归一化（调用方已自行调用 `expand_end_blocks`，避免重复展开）。
pub(crate) fn normalize_expanded_if(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    expand_issues: Vec<(i64, String)>,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    let (out, nums, core) = normalize_indent_if_core(lines, line_nums, fallback_line);
    let mut all: Vec<IndentIssue> = expand_issues
        .into_iter()
        .map(|(line, text)| IndentIssue { line, text })
        .collect();
    all.extend(core);
    (out, nums, all)
}

pub(super) fn normalize_indent_if_core(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut nums: Vec<i64> = Vec::with_capacity(lines.len());
    let mut issues: Vec<IndentIssue> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    // 旧版非缩进 `如果:` 块：记录（块头缩进, 行号），由 `如果尾` 显式闭合。
    let mut explicit: Vec<(usize, i64)> = Vec::new();
    // 旧版非缩进循环块：记录（块头缩进, 行号, 闭合行 `LOOP_CLOSE` / `EACH_CLOSE`）。
    let mut explicit_loops: Vec<(usize, i64, &'static str)> = Vec::new();
    let mut frames: Vec<(usize, &'static str)> = Vec::new();
    let mut levels: Vec<usize> = Vec::new();
    enum LeafMode {
        Text {
            delim: &'static str,
            dedent: bool,
            /// 去缩进模式先缓存原始正文行（含行号），闭合时按公共前缀统一处理。
            pending: Vec<(i64, String)>,
        },
        NewJson(i32),
        ValChain,
    }
    let mut leaf: Option<LeafMode> = None;
    let mut match_depth = 0usize;

    let line_no_at = |i: usize| -> i64 {
        line_nums
            .get(i)
            .copied()
            .filter(|n| *n > 0)
            .unwrap_or(fallback_line)
    };
    let last_line_no = || {
        line_nums
            .iter()
            .rev()
            .copied()
            .find(|n| *n > 0)
            .unwrap_or(fallback_line)
    };
    let mut issue = |line: i64, text: &str| {
        issues.push(IndentIssue {
            line,
            text: text.to_string(),
        });
    };

    for (i, raw) in lines.iter().enumerate() {
        let line_no = line_no_at(i);
        let t_raw = raw.trim();
        let py_block = python_block_header(t_raw).or_else(|| {
            let n = t_raw;
            indent_loop_header(n).is_some().then(|| n.to_string())
        });
        let t = py_block.as_deref().unwrap_or(t_raw);

        if let Some(mode) = &mut leaf {
            let closed = match mode {
                LeafMode::Text { delim, .. } => t == *delim,
                LeafMode::ValChain => t == "<<<",
                LeafMode::NewJson(depth) => {
                    if t.ends_with('{') || t.ends_with('[') {
                        *depth += 1;
                    }
                    if matches!(t, "}" | "]" | "}," | "],") {
                        *depth -= 1;
                    }
                    *depth <= 0 && (t == "}" || t == "]")
                }
            };
            match mode {
                LeafMode::Text {
                    dedent, pending, ..
                } if *dedent => {
                    if closed {
                        let prefix_len = text_block_dedent_len(pending, leading_ws(raw));
                        for (n, line) in std::mem::take(pending) {
                            out.push(dedent_text_line(&line, prefix_len));
                            nums.push(n);
                        }
                        out.push(t_raw.to_string());
                        nums.push(line_no);
                    } else {
                        pending.push((line_no, raw.clone()));
                    }
                }
                _ => {
                    out.push(t_raw.to_string());
                    nums.push(line_no);
                }
            }
            if closed {
                leaf = None;
            }
            continue;
        }
        if t.is_empty() {
            out.push(String::new());
            nums.push(line_no);
            continue;
        }

        let indent = indent_width(raw);
        let in_match = match_depth > 0
            || frames
                .iter()
                .any(|(d, closer)| *closer == MATCH_CLOSE && *d < indent);
        let is_endif = t == "如果尾";
        let is_finally = t == "finally:";
        let tx_head = is_tx_header(t);
        let tx_bad_rollback = tx_rollback_var(t).is_none()
            && (t == "回滚:" || (t.starts_with("回滚 ") && t.trim_end().ends_with(':')));
        let tx_branch = t == "提交:" || tx_rollback_var(t).is_some() || tx_bad_rollback;
        let py_if = python_if_header(t);
        let py_elif = python_elif_header(t);
        // 匹配体里的 `否则` 可能是匹配兜底分支，也可能是分支体内嵌套 `如果:` 的 else：
        // 同缩进已经有打开的 `如果:` 时归 if，否则才按匹配兜底处理。
        let open_if_here = stack.last().copied() == Some(indent);
        let py_else = if in_match && !open_if_here {
            None
        } else {
            python_else_header(t)
        };
        let is_branch = py_elif.is_some() || py_else.is_some();
        let is_if = py_if.is_some() || is_bare_if(t);
        let is_match = is_match_block_header(lines, i);
        let try_key = py_block.as_deref().and_then(indent_try_key);
        let loop_header = py_block.as_deref().and_then(indent_loop_header);
        let func_header = indent_func_header(t);
        let async_func = crate::lang::syntax::async_func_header(t);
        let discard_func = crate::lang::syntax::discard_async_func_header(t);

        if let Some(&cur) = levels.last() {
            if indent > cur {
                levels.push(indent);
            } else if indent < cur {
                while levels.last().is_some_and(|l| *l > indent) {
                    levels.pop();
                }
                if levels.last() != Some(&indent) {
                    levels.push(indent);
                }
            }
        } else if indent == 0 {
            levels.push(0);
        } else {
            levels.push(indent);
        }

        // 展开阶段已判定为同名赋值（`匹配:值`）：还原成普通赋值行。
        if let Some(rest) = t.strip_prefix(MATCH_ASSIGN_OPEN) {
            close_indent_frames(&mut out, &mut nums, line_no, &mut stack, &mut frames, indent);
            out.push(format!("匹配:{rest}"));
            nums.push(line_no);
            continue;
        }

        if t == LOOP_CLOSE || t == EACH_CLOSE {
            let closer: &'static str = if t == LOOP_CLOSE { LOOP_CLOSE } else { EACH_CLOSE };
            if let Some((depth, _, c)) = explicit_loops.last().copied() {
                if c == closer {
                    close_indent_frames(
                        &mut out,
                        &mut nums,
                        line_no,
                        &mut stack,
                        &mut frames,
                        depth,
                    );
                    explicit_loops.pop();
                    out.push(closer.to_string());
                    nums.push(line_no);
                    continue;
                }
            }
            if let Some(pos) = frames.iter().rposition(|(_, c)| *c == closer) {
                let depth = frames[pos].0;
                close_indent_frames(&mut out, &mut nums, line_no, &mut stack, &mut frames, depth);
                continue;
            }
            out.push(closer.to_string());
            nums.push(line_no);
            continue;
        }

        if is_finally {
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            if let Some((fd, closer)) = frames.last().copied() {
                if closer == TRY_CLOSE && fd == indent {
                    frames.pop();
                    out.push(TRY_CLOSE.to_string());
                    nums.push(line_no);
                }
            }
            out.push("finally:".to_string());
            nums.push(line_no);
            frames.push((indent, FINALLY_CLOSE));
            continue;
        }

        if tx_head {
            // 事务块正文：帧注册为 TX_CLOSE，供 提交:/回滚 兄弟块配对。
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            out.push(t.to_string());
            nums.push(line_no);
            frames.push((indent, TX_CLOSE));
            continue;
        }

        if tx_branch {
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            if let Some((fd, closer)) = frames.last().copied() {
                if closer == TX_CLOSE && fd == indent {
                    frames.pop();
                    out.push(TX_CLOSE.to_string());
                    nums.push(line_no);
                }
            }
            if t == "提交:" {
                out.push("提交:".to_string());
                nums.push(line_no);
                frames.push((indent, TX_COMMIT_CLOSE));
            } else {
                if tx_bad_rollback {
                    issue(
                        line_no,
                        "Nebula2：`回滚` 块缺少错误变量名（写成 `回滚 错误:`）",
                    );
                }
                let name = tx_rollback_var(t).unwrap_or("");
                out.push(format!("{TX_ROLLBACK_OPEN}{name}"));
                nums.push(line_no);
                frames.push((indent, TX_ROLLBACK_CLOSE));
            }
            continue;
        }

        if is_endif {
            if let Some((if_indent, _)) = explicit.last().copied() {
                // 非缩进块：先收掉块内同层 / 更深的块，再用 `如果尾` 闭合。
                close_indent_frames(
                    &mut out,
                    &mut nums,
                    line_no,
                    &mut stack,
                    &mut frames,
                    if_indent,
                );
                explicit.pop();
                out.push("如果尾".to_string());
            } else if let Some(&if_indent) = stack.last() {
                close_indent_frames(
                    &mut out,
                    &mut nums,
                    line_no,
                    &mut stack,
                    &mut frames,
                    if_indent + 1,
                );
                stack.pop();
                out.push("如果尾".to_string());
            } else {
                out.push(t.to_string());
            }
            nums.push(line_no);
            continue;
        }

        if is_branch {
            let explicit_if = explicit.last().copied().filter(|(d, _)| *d == indent);
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                if explicit_if.is_some() {
                    indent
                } else {
                    indent + 1
                },
            );
            if explicit_if.is_none() && stack.is_empty() {
                issue(line_no, "Nebula2：`否则如果:` / `否则` 没有匹配的 `如果:`");
            }
            out.push(match (&py_elif, py_else) {
                (Some(line), _) => line.clone(),
                (None, Some(line)) => line.to_string(),
                (None, None) => t.to_string(),
            });
            nums.push(line_no);
            continue;
        }

        close_indent_frames(
            &mut out,
            &mut nums,
            line_no,
            &mut stack,
            &mut frames,
            indent,
        );
        if is_match {
            out.push(format!("{MATCH_OPEN}{}", &t["匹配:".len()..]));
        } else if let Some(key) = &try_key {
            out.push(format!("{key}:{TRY_OPEN}"));
        } else if let Some((canonical, _)) = &loop_header {
            out.push(canonical.clone());
        } else if let Some(canonical) = &func_header {
            out.push(canonical.clone());
        } else if async_func.is_some() || discard_func.is_some() {
            // 保留 `异步=变量:[函数]` / `_#:[函数]` 原文，交给运行期按函数框任务处理。
            out.push(t.to_string());
        } else if tx_head {
            out.push(t.to_string());
        } else if let Some(line) = &py_if {
            out.push(line.clone());
        } else if let Some(line) = indent_async_assign(t) {
            out.push(line);
        } else {
            out.push(t.to_string());
        }
        nums.push(line_no);
        if is_match {
            frames.push((indent, MATCH_CLOSE));
        } else if try_key.is_some() {
            frames.push((indent, TRY_CLOSE));
        } else if let Some((_, closer)) = loop_header {
            if body_is_explicit(lines, i, indent) {
                // 旧版写法：正文不缩进，靠 `LOOP_CLOSE` / `EACH_CLOSE` 闭合。
                explicit_loops.push((indent, line_no, closer));
            } else {
                frames.push((indent, closer));
            }
        } else if func_header.is_some() || async_func.is_some() || discard_func.is_some() {
            frames.push((indent, FUNC_CLOSE));
        } else if tx_head {
            frames.push((indent, TX_CLOSE));
        } else if is_if {
            if body_is_explicit(lines, i, indent) {
                // 旧版写法：正文不缩进，靠 `如果尾` 闭合。
                explicit.push((indent, line_no));
            } else {
                stack.push(indent);
            }
        } else {
            // `匹配:` 已判定为普通赋值时不能再按匹配块开启处理。
            let open = if t.starts_with("匹配:") && !is_match {
                None
            } else {
                block_open(t)
            };
            if open == Some(BlockKind::Match) {
                match_depth += 1;
            }
            leaf = match open {
                Some(BlockKind::ValText) => Some(LeafMode::Text {
                    delim: "\"\"\"",
                    dedent: text_block_modifiers(t, "\"\"\"").is_some_and(|m| m.dedent),
                    pending: Vec::new(),
                }),
                Some(BlockKind::ValTextr) => Some(LeafMode::Text {
                    delim: "'''",
                    dedent: text_block_modifiers(t, "'''").is_some_and(|m| m.dedent),
                    pending: Vec::new(),
                }),
                Some(BlockKind::VarNewJson) => {
                    Some(LeafMode::NewJson(1))
                }
                Some(BlockKind::ValChain) => Some(LeafMode::ValChain),
                _ => None,
            };
        }
        if t == MATCH_CLOSE {
            match_depth = match_depth.saturating_sub(1);
        }
    }

    // 未闭合的去缩进文本块（后续会报错）：按已有正文行做一次收尾，避免丢内容。
    if let Some(LeafMode::Text {
        dedent: true,
        pending,
        ..
    }) = &mut leaf
    {
        if !pending.is_empty() {
            let prefix_len = text_block_dedent_len(pending, "");
            for (n, line) in std::mem::take(pending) {
                out.push(dedent_text_line(&line, prefix_len));
                nums.push(n);
            }
        }
    }

    let tail = last_line_no();
    close_indent_frames(&mut out, &mut nums, tail, &mut stack, &mut frames, 0);
    // 文件末尾仍开着的块按隐式收尾处理，不再补报「缺少闭合行」。
    (out, nums, issues)
}

/// 返回 start 起第一个非空行（不跳过注释）。
pub fn next_nonblank_line(lines: &[String], start: usize) -> Option<&str> {
    lines
        .iter()
        .skip(start)
        .map(|s| s.as_str())
        .find(|s| !s.trim().is_empty())
}

/// 判断 `如果:` / 循环框是否按旧版非缩进块处理：块头之后第一条非空行不再缩进时，用闭合行结束。
pub(super) fn body_is_explicit(lines: &[String], i: usize, indent: usize) -> bool {
    match next_nonblank_line(lines, i + 1) {
        Some(next) => indent_width(next) <= indent,
        None => true,
    }
}

/// 判断一行是否为头部内容：预编译指令（//@）、引入行、赋值行或整行调用。
pub fn is_head_line(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    if line.starts_with("//@") {
        return true;
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        return true;
    }
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let rest = line[idx + 1..].trim();
            if rest.starts_with("$引入 ") && rest.ends_with('$') {
                return true;
            }
        }
    }
    if is_call_line(line) {
        return true;
    }
    lex_assign(line).map(|a| !a.key.is_empty()).unwrap_or(false)
}

/// 判断一行是否为「创建对象赋值」：`:new $类 参数$`，或右值是调用 `创建*` 的赋值。
///
/// 这类赋值把新对象存进变量，之后缩进书写使用该对象的调用（格式化按对象层次缩进）。
pub fn is_object_create_assign(line: &str) -> bool {
    let Some(a) = lex_assign(line.trim()) else {
        return false;
    };
    if a.key.is_empty() || a.key.contains(',') {
        return false;
    }
    match a.op {
        AssignOp::New => true,
        AssignOp::Value => {
            let v = a.value.trim();
            let Some(call) = v.strip_prefix('$').and_then(|s| s.strip_suffix('$')) else {
                return false;
            };
            let target = call.split_whitespace().next().unwrap_or("");
            let name = target.rsplit('.').next().unwrap_or(target);
            name.starts_with("创建")
        }
        _ => false,
    }
}

/// 判断「全文无空行」的文件是否应按头部初始化脚本解析。
pub fn first_head_like_line(lines: &[String]) -> bool {
    for raw in lines {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("/*")
            || (line.starts_with("//") && !line.starts_with("//@"))
        {
            continue;
        }
        if is_head_line(line) {
            return true;
        }
        return block_open(line).is_some();
    }
    false
}

/// 返回第一个不在未闭合块内的空行下标。
pub fn first_blank_outside_block(lines: &[String]) -> Option<usize> {
    let mut tracker = BlockTracker::new();
    let mut in_block_comment = false;
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if in_block_comment {
            if line.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if line.starts_with("/*") {
            if !line.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        if line.starts_with("//") {
            continue;
        }
        if line.is_empty() {
            // 结尾空行不算头部 / 词条分隔符。
            if next_code_line(lines, i + 1).is_none() {
                continue;
            }
            if !tracker.is_open_at_blank(next_code_line(lines, i + 1)) {
                return Some(i);
            }
            continue;
        }
        tracker.feed_with_next(raw, next_nonblank_line(lines, i + 1));
    }
    None
}
