//! 预编译警告的确定性文本修正。
//!
//! 只处理诊断文案里已经给出等价写法的警告（「A 可直接写 B」这类），
//! 把单行里的旧写法替换成新写法；不能确定等价关系的一律不动。

use crate::model::BuildWarning;

/// 一条可自动套用的修正：只改 `line`（1 起算）这一行里的 `old` → `new`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub code: String,
    pub line: i64,
    pub old: String,
    pub new: String,
}

/// 从一条警告提取可自动套用的修正；语义不确定时返回 None。
pub fn suggestion(w: &BuildWarning) -> Option<Fix> {
    use crate::diagnostic::code;
    let (old, new) = match w.code.as_str() {
        code::CALC_SHORTCUT | code::JSON_MEMBER_SHORTCUT | code::LOOP_ZERO_START
        | code::REDUNDANT_TRUE_COMPARE => pair_after(&w.text, "直接写 ")?,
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
    let warnings = crate::runner::check_dic(path, text).map_err(|e| e.to_string())?;
    let mut fixes: Vec<Fix> = warnings
        .iter()
        .filter(|w| w.file.is_empty() || w.file == path)
        .filter_map(suggestion)
        .collect();
    fixes.sort_by_key(|f| f.line);
    Ok(fixes)
}

/// 反复收集并套用修正，直到没有新的可修正项。
///
/// 同一行可能先命中「去掉条件方括号」（NEB0099），改完才暴露 `==true`（NEB0098）；
/// 单次收集只能看到前者，所以按轮重新编译，最多 8 轮防止异常循环。
pub fn fix_text(path: &str, text: &str) -> Result<(String, Vec<Fix>), String> {
    let mut current = text.to_string();
    let mut applied = Vec::new();
    for _ in 0..8 {
        let fixes = fixes(path, &current)?;
        if fixes.is_empty() {
            break;
        }
        let (next, done) = apply(&current, &fixes);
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
            crate::diagnostic::code::JSON_MEMBER_SHORTCUT,
            "`体:$JSON设置值 %体% cmd \"发送\"$` 的键是固定名，可直接写 `体.cmd::发送`",
        );
        let fix = suggestion(&w).expect("应可修正");
        assert_eq!(fix.old, "体:$JSON设置值 %体% cmd \"发送\"$");
        assert_eq!(fix.new, "体.cmd::发送");
        let (text, applied) = apply("\n    体:$JSON设置值 %体% cmd \"发送\"$\r\n", &[fix]);
        assert_eq!(applied.len(), 1);
        assert_eq!(text, "\n    体.cmd::发送\r\n");
    }

    #[test]
    fn extracts_loop_zero_and_true_compare() {
        let zero = warn(
            crate::diagnostic::code::LOOP_ZERO_START,
            "`循环:i=0~3` 的起点是 0：范围 `0~3` 与次数写法 `3` 等价（都从 0 跑 3 次），直接写 `循环:i=3` 即可",
        );
        assert_eq!(suggestion(&zero).unwrap().new, "循环:i=3");
        let cmp = warn(
            crate::diagnostic::code::REDUNDANT_TRUE_COMPARE,
            "`如果:$检查$==true` 的 `==true` 是多余的：`$函数$` 的结果本来就是 `true` / `false`，直接写 `如果:$检查$` 即可，两条路径结果一致",
        );
        assert_eq!(suggestion(&cmp).unwrap().new, "如果:$检查$");
    }

    #[test]
    fn extracts_condition_bracket() {
        let w = warn(
            crate::diagnostic::code::COND_BRACKET_GROUP,
            "`如果:[%a%==1]` 的方括号不参与逻辑分组：整对 `[]` 会被先剥掉再按普通条件求值，与 `如果:%a%==1` 完全等价；直接去掉方括号即可",
        );
        let fix = suggestion(&w).unwrap();
        assert_eq!(fix.old, "如果:[%a%==1]");
        assert_eq!(fix.new, "如果:%a%==1");
    }

    #[test]
    fn extracts_trigger_anchor() {
        let w = warn(
            crate::diagnostic::code::TRIGGER_ANCHOR,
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
            crate::diagnostic::code::BARE_BRACKET_ASSIGN,
            "`上:[%数%]` 的方括号里只有一个变量引用，不是算术表达式：`%上%` 在本词条里只当循环上界用：直接写 `循环:i=%上%`，这两行都能删",
        );
        assert!(suggestion(&w).is_none());
    }
}
