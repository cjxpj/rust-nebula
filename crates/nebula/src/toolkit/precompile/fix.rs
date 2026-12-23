//! 预编译警告的确定性文本修正。
//!
//! 只处理能确定等价关系的写法：诊断文案里已经给出「A 可直接写 B」的单行警告，
//! 以及 lint 规则 `T3-010`（只有一条函数调用的 try 块可折叠成 `$!`）。
//! 其余情况一律不动。

use std::collections::HashSet;

use crate::runtime::core::model::BuildWarning;

/// 一条可自动套用的修正。
///
/// 单行修正：把 `line`（1 起算）这一行里的 `old` 换成 `new`。
/// T3-010 块修正只用于报告：`old` 是块头，`new` 是折叠后的语句，实际改写由块逻辑完成。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub code: String,
    pub line: i64,
    pub old: String,
    pub new: String,
}

/// 从一条警告提取可自动套用的修正；语义不确定时返回 None。
pub fn suggestion(w: &BuildWarning) -> Option<Fix> {
    use crate::lang::diagnostic::code;
    let (old, new) = match w.code.as_str() {
        code::CALC_SHORTCUT | code::JSON_MEMBER_SHORTCUT | code::LOOP_ZERO_START
        | code::REDUNDANT_TRUE_COMPARE | code::NEGATED_TRUE_COMPARE => {
            pair_after(&w.text, "直接写 ")?
        }
        code::COND_BRACKET_GROUP => pair_after(&w.text, "，与 ")?,
        code::BARE_BRACKET_ASSIGN => {
            // 「这两行都能删」要同时动循环上界，不能只替换这一行。
            if w.text.contains("这两行都能删") {
                return None;
            }
            pair_after(&w.text, "去掉方括号写 ")?
        }
        code::TRIGGER_ANCHOR => quoted_pair_after(&w.text, '「', '」', "去掉后写 ")?,
        _ => return None,
    };
    if old.is_empty() || new.is_empty() || old == new || new.contains('…') {
        return None;
    }
    Some(Fix {
        code: w.code.clone(),
        line: w.line,
        old,
        new,
    })
}

/// 诊断文案里的「`旧` … 标记 `新`」：取第一对反引号作旧写法，标记后的第一对作新写法。
fn pair_after(message: &str, marker: &str) -> Option<(String, String)> {
    let old = message.split('`').nth(1)?.trim().to_string();
    let at = message.find(marker)?;
    let new = message[at + marker.len()..]
        .split('`')
        .nth(1)?
        .trim()
        .to_string();
    Some((old, new))
}

/// 触发词一类把旧写法放在「」里的诊断：`「旧」 … 标记 `新``。
fn quoted_pair_after(
    message: &str,
    open: char,
    close: char,
    marker: &str,
) -> Option<(String, String)> {
    let start = message.find(open)? + open.len_utf8();
    let end = message[start..].find(close)? + start;
    let old = message[start..end].trim().to_string();
    let at = message.find(marker)?;
    let new = message[at + marker.len()..]
        .split('`')
        .nth(1)?
        .trim()
        .to_string();
    Some((old, new))
}

/// 收集一个词库里所有可自动套用的修正；只认本文件的警告。
pub fn fixes(path: &str, text: &str) -> Result<Vec<Fix>, String> {
    let warnings = crate::runtime::dict::runner::check_dic(path, text).map_err(|e| e.to_string())?;
    let mut fixes: Vec<Fix> = warnings
        .iter()
        .filter(|w| w.file.is_empty() || w.file == path)
        .filter_map(suggestion)
        .collect();
    fixes.sort_by_key(|f| f.line);
    Ok(fixes)
}

/// lint 规则 T3-010 的整块修正：`try=X:` 只有一条函数调用时折叠成 `$!`。
///
/// 不是单行替换，单独用 [`collect_try_blocks`] / [`apply_blocks`] 处理。
struct BlockFix {
    /// 块头 `try=X:` 的行号（1 起算）。
    line: i64,
    /// 收尾 `结束` 的行号（1 起算）。
    end_line: i64,
    /// 块头原文（去首尾空白），套用时用来确认行号没有错位。
    header: String,
    /// 折叠后的新行（已带缩进）。
    replacement: Vec<String>,
    /// try 变量名。
    var: String,
    /// 后续改名范围的结束位置（0 起算、不含）。
    rename_end: usize,
    /// 报告给 CLI / 调用方的摘要。
    summary: Fix,
}

/// 收集可折叠的单调用 try 块。
///
/// 只认 lint 实际报出的 `T3-010`（尊重 `lint-disable`），并额外确认：块体只有一条语句、
/// 恰好一次 `$…$` 调用、变量在本词条内没有别的读写、折叠后的 `%报错%` 不会覆盖已有错误、
/// 后面没有 `finally:`。任何一项不确定就不改。
fn collect_try_blocks(text: &str) -> Vec<BlockFix> {
    let flagged: HashSet<usize> = crate::toolkit::precompile::lint::lint_text(text, false)
        .into_iter()
        .filter(|f| f.code == "T3-010")
        .map(|f| f.line)
        .collect();
    if flagged.is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<BlockFix> = Vec::new();
    let mut used_scope: Vec<(usize, usize)> = Vec::new();
    for i in 0..lines.len() {
        if !flagged.contains(&(i + 1)) {
            continue;
        }
        let Some(var) = crate::toolkit::precompile::lint::try_var(lines[i].trim_end_matches('\r')) else {
            continue;
        };
        let var = var.to_string();
        if !is_ident(&var) {
            continue;
        }
        let base = crate::toolkit::precompile::lint::indent_width(lines[i]);
        let Some(close) = try_block_close(&lines, i, base) else {
            continue;
        };
        if next_non_empty_starts_with(&lines, close + 1, "finally:") {
            continue;
        }
        let (scope_start, scope_end) = entry_scope(&lines, i);
        // 同一词条只折叠一处：折叠后共用 `%报错%`，两处会互相覆盖。
        if used_scope
            .iter()
            .any(|&(s, e)| s == scope_start && e == scope_end)
        {
            continue;
        }
        // 块后还有 `%报错%` 的读写：折叠后的写入会覆盖它，或让改名后的读取看到别的值。
        // 块前的引用不受影响（已在本块之前消费完）。
        if (close + 1..scope_end)
            .any(|k| lines[k].contains("%报错") || assigns_var(lines[k], "报错"))
        {
            continue;
        }
        // 块前读过这个变量：改名会把旧值也当成错误（循环里还会读到上一轮的值）。
        if lines[scope_start..i]
            .iter()
            .any(|l| has_var_read(l, &var))
        {
            continue;
        }
        // 改名范围到下一次给同名变量赋值之前：之后的读取属于新值，不能改。
        // 赋值出现在更深的缩进（条件分支）时无法确定后续读取归属，直接放弃。
        let mut rename_end = scope_end;
        for k in close + 1..scope_end {
            if !assigns_var(lines[k], &var) {
                continue;
            }
            rename_end = if crate::toolkit::precompile::lint::indent_width(lines[k]) > base {
                0
            } else {
                k
            };
            break;
        }
        if rename_end == 0 {
            continue;
        }
        // 块体：允许空行与纯注释，只允许一条代码语句。
        let mut stmt = None;
        let mut comments: Vec<usize> = Vec::new();
        let mut multi = false;
        for k in i + 1..close {
            let raw = lines[k];
            if raw.trim().is_empty() {
                continue;
            }
            let (code, _) = crate::toolkit::precompile::lint::split_comment(raw);
            if code.trim().is_empty() {
                comments.push(k);
                continue;
            }
            if stmt.is_some() {
                multi = true;
                break;
            }
            stmt = Some(k);
        }
        if multi {
            continue;
        }
        let Some(stmt) = stmt else {
            continue;
        };
        let raw = lines[stmt];
        let code = crate::toolkit::precompile::lint::split_comment(raw).0;
        if !crate::toolkit::precompile::lint::is_single_call_statement(code)
            || code.matches('$').count() != 2
            || assigns_var(code, &var)
            || has_var_read(code, &var)
            || code.contains("%报错")
            || assigns_var(code, "报错")
        {
            continue;
        }
        let Some(body) = insert_bang(raw.trim_start()) else {
            continue;
        };
        let indent: String = lines[i]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let statement = body.trim_end_matches('\r').trim().to_string();
        let mut replacement: Vec<String> = Vec::new();
        for &k in &comments {
            replacement.push(format!("{indent}{}", lines[k].trim_start()));
        }
        replacement.push(format!("{indent}{body}"));
        used_scope.push((scope_start, scope_end));
        out.push(BlockFix {
            line: (i + 1) as i64,
            end_line: (close + 1) as i64,
            header: lines[i].trim().to_string(),
            replacement,
            var,
            rename_end,
            summary: Fix {
                code: "T3-010".to_string(),
                line: (i + 1) as i64,
                old: lines[i].trim().to_string(),
                new: statement,
            },
        });
    }
    out.sort_by_key(|b| b.line);
    out
}

/// 套用 T3-010 块修正：替换 `try=` … `结束`，并在词条范围内把后续读取改名成 `%报错…%`。
fn apply_blocks(text: &str, blocks: &[BlockFix]) -> (String, Vec<Fix>) {
    let src: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(src.len());
    let mut applied = Vec::new();
    let mut k = 0usize;
    let mut bi = 0usize;
    while k < src.len() {
        if bi < blocks.len() && blocks[bi].line as usize - 1 == k {
            let b = &blocks[bi];
            if src[k].trim() == b.header {
                out.extend(b.replacement.iter().cloned());
                let mut t = b.end_line as usize;
                while t < b.rename_end.min(src.len()) {
                    out.push(rename_line(src[t], &b.var));
                    t += 1;
                }
                k = t;
                applied.push(b.summary.clone());
                bi += 1;
                continue;
            }
            bi += 1;
            continue;
        }
        out.push(src[k].to_string());
        k += 1;
    }
    (out.join("\n"), applied)
}

/// 变量名只允许字母 / 数字 / 下划线（中文按字母处理）；带点或空格的写法不自动改写。
fn is_ident(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// try 块的收尾：同缩进的第一条非空行，必须正好是 `结束`。
fn try_block_close(lines: &[&str], start: usize, base: usize) -> Option<usize> {
    for (k, raw) in lines.iter().enumerate().skip(start + 1) {
        if raw.trim().is_empty() {
            continue;
        }
        let indent = crate::toolkit::precompile::lint::indent_width(raw);
        if indent < base {
            return None;
        }
        if indent == base {
            return (raw.trim() == "结束").then_some(k);
        }
    }
    None
}

/// 从 `from` 起第一条非空行是否以 `prefix` 开头。
fn next_non_empty_starts_with(lines: &[&str], from: usize, prefix: &str) -> bool {
    for raw in &lines[from.min(lines.len())..] {
        let t = raw.trim();
        if !t.is_empty() {
            return t.starts_with(prefix);
        }
    }
    false
}

/// 词条范围：向上 / 向下找缩进 0 的 `[类别]名称` 词条头；找不到时用整个文件。
fn entry_scope(lines: &[&str], at: usize) -> (usize, usize) {
    let is_head = |k: usize| {
        let t = lines[k].trim();
        !t.is_empty()
            && crate::toolkit::precompile::lint::indent_width(lines[k]) == 0
            && crate::lang::syntax::is_any_entry_head_line(t)
    };
    let start = (0..at).rev().find(|&k| is_head(k)).unwrap_or(0);
    let end = (at + 1..lines.len()).find(|&k| is_head(k)).unwrap_or(lines.len());
    (start, end)
}

/// `%名%` / `%名.键%` / `%名[下标]%` 形式的引用次数。
fn var_ref_count(text: &str, var: &str) -> usize {
    let needle = format!("%{var}");
    let mut count = 0;
    let mut rest = text;
    while let Some(pos) = rest.find(&needle) {
        let after = rest[pos + needle.len()..].chars().next();
        if matches!(after, Some('%') | Some('.') | Some('[')) {
            count += 1;
        }
        rest = &rest[pos + needle.len()..];
    }
    count
}

/// 是否读取了变量（`%名%` 系列写法）。
fn has_var_read(text: &str, var: &str) -> bool {
    var_ref_count(text, var) > 0
}

/// 这一行是否给变量赋值（`X:` / `X+:` / `X.键:` / `X=` / `let X:` / `try=X:` / `遍历:X,…`）。
fn assigns_var(raw: &str, var: &str) -> bool {
    let (code, _) = crate::toolkit::precompile::lint::split_comment(raw);
    let t = code.trim_start();
    let t = t
        .strip_prefix("let ")
        .or_else(|| t.strip_prefix("var "))
        .or_else(|| t.strip_prefix("try="))
        .unwrap_or(t);
    let prefixed = |p: &str| t.starts_with(&format!("{var}{p}"));
    prefixed(":")
        || prefixed("+:")
        || prefixed("=")
        || prefixed(".")
        || prefixed("[")
        || t.starts_with(&format!("遍历:{var},"))
}

/// 在语句第一个 `$` 后插入 `!`，变成 `$!` 捕获调用。
fn insert_bang(body: &str) -> Option<String> {
    let pos = body.find('$')?;
    let mut out = String::with_capacity(body.len() + 1);
    out.push_str(&body[..=pos]);
    out.push('!');
    out.push_str(&body[pos + 1..]);
    Some(out)
}

/// 改一行的变量引用；行尾注释保持原样。
fn rename_line(raw: &str, var: &str) -> String {
    let (code, _) = crate::toolkit::precompile::lint::split_comment(raw);
    let code_len = code.len();
    let renamed = rename_var(&raw[..code_len], var);
    format!("{renamed}{}", &raw[code_len..])
}

/// 把 `%旧…%` 引用改名为 `%报错…%`（只改 `%` / `.` / `[` 收尾的完整引用）。
fn rename_var(text: &str, var: &str) -> String {
    let needle = format!("%{var}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(&needle) {
        let after = rest[pos + needle.len()..].chars().next();
        out.push_str(&rest[..pos]);
        if matches!(after, Some('%') | Some('.') | Some('[')) {
            out.push_str("%报错");
        } else {
            out.push_str(&needle);
        }
        rest = &rest[pos + needle.len()..];
    }
    out.push_str(rest);
    out
}

/// 反复收集并套用修正，直到没有新的可修正项。
///
/// 同一行可能先命中「去掉条件方括号」（NEB0099），改完才暴露 `==true`（NEB0098）；
/// 单次收集只能看到前者，所以按轮重新编译。单行警告处理完后，再折叠 lint 规则
/// `T3-010` 的单调用 try 块；最多 16 轮防止异常循环。
pub fn fix_text(path: &str, text: &str) -> Result<(String, Vec<Fix>), String> {
    let mut current = text.to_string();
    let mut applied = Vec::new();
    for _ in 0..16 {
        let fixes = fixes(path, &current)?;
        if !fixes.is_empty() {
            let (next, done) = apply(&current, &fixes);
            if done.is_empty() {
                break;
            }
            current = next;
            applied.extend(done);
            continue;
        }
        let blocks = collect_try_blocks(&current);
        if blocks.is_empty() {
            break;
        }
        let (next, done) = apply_blocks(&current, &blocks);
        if done.is_empty() {
            break;
        }
        current = next;
        applied.extend(done);
    }
    Ok((current, applied))
}

/// 对源码套用修正；返回修正后的文本与实际生效的修正。
pub fn apply(text: &str, fixes: &[Fix]) -> (String, Vec<Fix>) {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut applied = Vec::new();
    for fix in fixes {
        if fix.line < 1 {
            continue;
        }
        let Some(line) = lines.get_mut(fix.line as usize - 1) else {
            continue;
        };
        if let Some(replaced) = replace_once(line, &fix.old, &fix.new) {
            *line = replaced;
            applied.push(fix.clone());
        }
    }
    (lines.join("\n"), applied)
}

/// 单行替换：整行命中时保留缩进与行尾 `\r`，否则替换第一处。
fn replace_once(line: &str, old: &str, new: &str) -> Option<String> {
    let cr = if line.ends_with('\r') { "\r" } else { "" };
    let body = line.strip_suffix('\r').unwrap_or(line);
    let indent_len = body.len() - body.trim_start_matches([' ', '\t']).len();
    let (indent, trimmed) = body.split_at(indent_len);
    if trimmed == old {
        return Some(format!("{indent}{new}{cr}"));
    }
    let at = line.find(old)?;
    Some(format!("{}{}{}", &line[..at], new, &line[at + old.len()..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warn(code: &str, text: &str) -> BuildWarning {
        BuildWarning::new(code, "warning", "a.n", 2, 1, text)
    }

    #[test]
    fn extracts_json_shortcut_and_keeps_indent() {
        let w = warn(
            crate::lang::diagnostic::code::JSON_MEMBER_SHORTCUT,
            "`体:$JSON设置文本 %体% cmd \"发送\"$` 的键是固定名，可直接写 `体.cmd::发送`",
        );
        let fix = suggestion(&w).expect("应可修正");
        assert_eq!(fix.old, "体:$JSON设置文本 %体% cmd \"发送\"$");
        assert_eq!(fix.new, "体.cmd::发送");
        let (text, applied) = apply("\n    体:$JSON设置文本 %体% cmd \"发送\"$\r\n", &[fix]);
        assert_eq!(applied.len(), 1);
        assert_eq!(text, "\n    体.cmd::发送\r\n");
    }

    #[test]
    fn extracts_loop_zero_and_true_compare() {
        let zero = warn(
            crate::lang::diagnostic::code::LOOP_ZERO_START,
            "`循环:i=0~3` 的起点是 0：范围 `0~3` 与次数写法 `3` 等价（都从 0 跑 3 次），直接写 `循环:i=3` 即可",
        );
        assert_eq!(suggestion(&zero).unwrap().new, "循环:i=3");
        let cmp = warn(
            crate::lang::diagnostic::code::REDUNDANT_TRUE_COMPARE,
            "`如果:$检查$==true` 的 `==true` 是多余的：`$函数$` 的结果本来就是 `true` / `false`，直接写 `如果:$检查$` 即可，两条路径结果一致",
        );
        assert_eq!(suggestion(&cmp).unwrap().new, "如果:$检查$");
    }

    #[test]
    fn extracts_negated_true_compare() {
        let w = warn(
            crate::lang::diagnostic::code::NEGATED_TRUE_COMPARE,
            "`如果:$检查$!=true` 可以写成 `如果:!$检查$`：`$函数$` 的结果本来就是 `true` / `false`，`!=true` 与单目 `!` 等价，直接写 `如果:!$检查$` 即可，两条路径结果一致",
        );
        let fix = suggestion(&w).expect("应可修正");
        assert_eq!(fix.old, "如果:$检查$!=true");
        assert_eq!(fix.new, "如果:!$检查$");
    }

    #[test]
    fn extracts_condition_bracket() {
        let w = warn(
            crate::lang::diagnostic::code::COND_BRACKET_GROUP,
            "`如果:[%a%==1]` 的方括号不参与逻辑分组：整对 `[]` 会被先剥掉再按普通条件求值，与 `如果:%a%==1` 完全等价；直接去掉方括号即可",
        );
        let fix = suggestion(&w).unwrap();
        assert_eq!(fix.old, "如果:[%a%==1]");
        assert_eq!(fix.new, "如果:%a%==1");
    }

    #[test]
    fn extracts_trigger_anchor() {
        let w = warn(
            crate::lang::diagnostic::code::TRIGGER_ANCHOR,
            "触发词「^开猜$」手写锚点：匹配以整条消息为准（正则分支由引擎包成 `^…$`，纯文本触发词直接全等比较），锚点是多余的，去掉后写 `开猜` 命中范围一致",
        );
        let fix = suggestion(&w).unwrap();
        assert_eq!(fix.old, "^开猜$");
        assert_eq!(fix.new, "开猜");
    }

    #[test]
    fn applies_cascading_fixes_in_one_pass() {
        let src = "\n[f]m\n如果:[$检查$==true]\n结束\n";
        let (fixed, applied) = fix_text("a.n", src).unwrap();
        assert_eq!(fixed, "\n[f]m\n如果:$检查$\n结束\n");
        assert_eq!(applied.len(), 2, "应先去掉方括号，再去掉 ==true");
    }

    #[test]
    fn skips_multi_line_fix() {
        let w = warn(
            crate::lang::diagnostic::code::BARE_BRACKET_ASSIGN,
            "`上:[%数%]` 的方括号里只有一个变量引用，不是算术表达式：`%上%` 在本词条里只当循环上界用：直接写 `循环:i=%上%`，这两行都能删",
        );
        assert!(suggestion(&w).is_none());
    }

    /// T3-010：单调用 try 块折叠成 `$!`，后续 `%错…%` 同步改名成 `%报错…%`。
    #[test]
    fn folds_single_call_try_and_renames_error_var() {
        let src = "\n[函数]甲\n果:\ntry=错:\n    果:$计算 1 + 1$\n结束\n如果:%错%!=\n    息:%错.信息%\n如果尾\n%果%\n";
        let (fixed, applied) = fix_text("a.n", src).unwrap();
        assert_eq!(
            fixed,
            "\n[函数]甲\n果:\n果:$!计算 1 + 1$\n如果:%报错%!=\n    息:%报错.信息%\n如果尾\n%果%\n"
        );
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].code, "T3-010");
        assert_eq!(applied[0].line, 4);
        assert_eq!(applied[0].old, "try=错:");
        assert_eq!(applied[0].new, "果:$!计算 1 + 1$");
    }

    /// 不同词条的 try 块可以一起折叠（`%报错%` 是调用帧局部的）。
    #[test]
    fn folds_try_in_each_entry() {
        let src = "\n[函数]甲\ntry=错:\n    $计算 1 + 1$\n结束\n如果:%错%!=\n    %错%\n如果尾\n\n[函数]乙\ntry=错:\n    $计算 2 + 2$\n结束\n如果:%错%!=\n    %错%\n如果尾\n";
        let (fixed, applied) = fix_text("a.n", src).unwrap();
        assert_eq!(applied.len(), 2, "{fixed}");
        assert!(!fixed.contains("try="), "{fixed}");
        assert_eq!(fixed.matches("%报错%").count(), 4, "{fixed}");
    }

    /// 同一词条里前一个 `%报错%` 已经在块前消费完时，后面的 try 块也能继续折叠。
    #[test]
    fn folds_later_try_after_error_consumed() {
        let src = "\n[函数]甲\ntry=错:\n    $计算 1 + 1$\n结束\n如果:%错%!=\n    %错%\n如果尾\ntry=错2:\n    $计算 2 + 2$\n结束\n如果:%错2%!=\n    %错2%\n如果尾\n";
        let (fixed, applied) = fix_text("a.n", src).unwrap();
        assert_eq!(applied.len(), 2, "{fixed}");
        assert!(!fixed.contains("try="), "{fixed}");
    }

    /// 同一词条里两个 try 复用同名错误变量：各自折叠，按赋值边界分别改名。
    #[test]
    fn folds_repeated_try_var_in_one_entry() {
        let src = "\n[函数]甲\ntry=错:\n    $计算 1 + 1$\n结束\n如果:%错%!=\n    %错%\n如果尾\ntry=错:\n    $计算 2 + 2$\n结束\n如果:%错%!=\n    %错%\n如果尾\n";
        let (fixed, applied) = fix_text("a.n", src).unwrap();
        assert_eq!(applied.len(), 2, "{fixed}");
        assert!(!fixed.contains("try="), "{fixed}");
        assert_eq!(fixed.matches("%报错%").count(), 4, "{fixed}");
    }

    /// 块里的注释保留在原位置；带 `finally:`、或条件分支里重新赋值时保持原样。
    #[test]
    fn keeps_comments_and_skips_unsafe_try_folds() {
        let commented = "\n[函数]甲\ntry=错:\n    // 调一下\n    $计算 1 + 1$\n结束\n";
        let (fixed, applied) = fix_text("a.n", commented).unwrap();
        assert_eq!(applied.len(), 1, "{fixed}");
        assert_eq!(fixed, "\n[函数]甲\n// 调一下\n$!计算 1 + 1$\n");

        let finally_src = "\n[函数]甲\ntry=错:\n    $计算 1 + 1$\n结束\nfinally:\n    $计算 0$\n结束\n";
        let (fixed, applied) = fix_text("a.n", finally_src).unwrap();
        assert!(applied.is_empty(), "{fixed}");

        let conditional = "\n[函数]甲\ntry=错:\n    $计算 1 + 1$\n结束\n如果:1\n    错:别的\n如果尾\n如果:%错%!=\n    %错%\n如果尾\n";
        let (fixed, applied) = fix_text("a.n", conditional).unwrap();
        assert!(applied.is_empty(), "{fixed}");
    }
}
