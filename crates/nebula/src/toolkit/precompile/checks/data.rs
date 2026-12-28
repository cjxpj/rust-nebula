//! 预编译检测：data 类规则。

use crate::runtime::core::model::BuildWarning;
use std::collections::{HashMap, HashSet};

use crate::lang::parser::shared::{
    code_lines, collect_lib_ref_names, collect_public_json_names, collect_ref_names,
    for_each_code_line, struct_refs, text_box_open,
};
use super::syntax::{
    bracket_close, is_plain_struct_ref, is_plain_var_ref, key_used_before, key_used_in,
    leading_width, loop_bound_with, struct_block_close, var_ref,
};
use super::vars::{
    entry_bounds, is_block_key, is_global_var, line_writes_var, module_scope_keys, var_base_name,
    var_refs,
};
/// 报错：$...$ 函数段未闭合（缺少结尾 $）。
/// `$引入` 只在头部（第一个块外空行之前）做编译期合并；掉到正文顶层的 `$引入` 会被静默忽略，
/// 既不引入任何内容、也不报错。删某个引入时留下的空行会把整个头部截断，后续 `$引入` 全部掉到
/// 正文里失效——这种失效极难自查，直接给一条警告。函数 / 词条正文里的 `$引入` 属于运行期引入，
/// 由执行器按目标加载库，不在此列。
pub(crate) fn check_import_outside_header(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let Some(boundary) = crate::lang::syntax::first_blank_outside_block(lines) else {
        return;
    };
    let mut in_comment = false;
    let mut text_delim: Option<String> = None;
    let mut in_entry = false;
    let mut tracker = crate::lang::syntax::BlockTracker::new();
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
        if t.is_empty() {
            if !tracker.is_open_at_blank(crate::lang::syntax::next_code_line(lines, i + 1)) {
                in_entry = false;
            }
            continue;
        }
        if !in_entry && crate::lang::syntax::is_any_entry_head_line(raw) {
            in_entry = true;
            continue;
        }
        if in_entry {
            tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(lines, i + 1));
            if crate::lang::syntax::parse_import_line(t).is_some() {
                continue;
            }
        }
        if crate::lang::syntax::parse_import_line(t).is_none() {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::IMPORT_OUTSIDE_HEADER,
            "warning",
            dic_path,
            (i + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            "`$引入` 只在文件头部（第一个块外空行之前）生效；这一行不会引入任何内容，也不会报错",
        ));
    }
}

/// `@名称` 运行期按变量查，查不到就在右值位置按空对象起步、其他位置原样输出成文本，都不报错。
/// 库内完全找不到这个名字时告警。
/// 库根解析不出来（词库不在 `<程序目录>/pkg` 下）时直接跳过：这种场景下无法区分
/// 「真的漏了」和「声明在别的库/别的文件」，报了也是误报。
pub(crate) fn check_unknown_struct_ref(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let code = code_lines(lines);
    let mut refs: Vec<(usize, String)> = Vec::new();
    // `[JSON]` / `[公开JSON]` 词条里的 `键=@名` 是字段类型声明（与 `键=?` 同族），
    // 不产生值，不该当成引用去查库。
    let mut in_json = false;
    for (i, t) in &code {
        if t.starts_with('[') {
            let (category, _, _, _) = crate::lang::syntax::parse_trigger_prefix(t);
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
    let Some(root) = crate::runtime::dict::imports::lib_root_of(dic_path) else {
        return;
    };
    let mut known = std::collections::HashSet::new();
    collect_ref_names(&code, &mut known);
    let dir = crate::runtime::dict::imports::import_target_abs(&root);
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
    collect_public_json_names(&crate::base::paths::pkg_root(), &mut known, 0);
    unknown.retain(|(_, name)| !known.contains(name));
    for (i, name) in unknown {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::UNKNOWN_STRUCT_REF,
            "warning",
            dic_path,
            (i + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[i]),
            format!(
                "`@{name}` 在本库找不到：`[JSON]{name}` 可能拼错，或它所在的库漏了 `$引入`；运行期按空对象起步（作右值）或原样输出成文本"
            ),
        ));
    }
}

/// 预扫描文本框块：内容本身是合法 JSON 对象/数组时给出告警，建议改用原样 JSON 框 （变量:{ / 变量:[ … } / ]）。仅针对赋值形式（带变量名）：无变量名的输出框 换成原样 JSON 框后不再输出，语义不同，不提示。
pub(crate) fn warn_text_box_json(
    lines: &[String],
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
                            crate::lang::diagnostic::code::TEXTBOX_JSON,
                            "warning",
                            dic_path,
                            (start + 1) as i64,
                            crate::lang::diagnostic::indent_column(&lines[start]),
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

/// NEB0093：`变量:$JSON设置 %变量% 键 值$` 的键是固定名时，可直接写 `变量.键:值`。
///
/// 键来自 `%变量%` 的动态写法不提示（改写后键名会被当成字面量）。
pub(crate) fn check_json_member_shortcut(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            return;
        };
        if a.op != crate::lang::syntax::AssignOp::Value {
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
            crate::lang::diagnostic::code::JSON_MEMBER_SHORTCUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!("`{t}` 的键是固定名，可直接写 `{target}`"),
        ));
    });
}

/// JSON 键 / 变量名：字母、数字、下划线组成。
pub(crate) fn plain_json_key(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 拆 `$JSON存在 %对象% 键$`：只认顶层字面键（不含 `.`、不是纯数字），对象实参必须是 `%变量%`。
fn json_exists_plain_call(value: &str) -> Option<(String, String)> {
    let inner = value.strip_prefix('$')?.strip_suffix('$')?;
    let parts: Vec<&str> = inner.split_whitespace().collect();
    if parts.len() != 3 || parts[0] != "JSON存在" {
        return None;
    }
    if !is_plain_var_ref(parts[1]) {
        return None;
    }
    let key = parts[2];
    if !plain_json_key(key) || key.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((parts[1].to_string(), key.to_string()))
}

/// 条件里 `$JSON存在 %对象% 键$`（可带 `!` 前缀与 `==true` / `==false` / `!=true` / `!=false`）→（是否取反, 对象, 键）。
fn json_exists_in_cond(cond: &str) -> Option<(bool, String, String)> {
    let mut s = cond.trim();
    let mut neg = false;
    if let Some(rest) = s.strip_prefix('!') {
        neg = true;
        s = rest.trim_start();
    }
    for (suffix, flip) in [
        ("==true", false),
        ("!=false", false),
        ("==false", true),
        ("!=true", true),
    ] {
        if let Some(base) = s.strip_suffix(suffix) {
            if let Some((obj, key)) = json_exists_plain_call(base.trim_end()) {
                return Some((neg ^ flip, obj, key));
            }
        }
    }
    let (obj, key) = json_exists_plain_call(s)?;
    Some((neg, obj, key))
}

/// 下一行判断是不是只读取结果变量（`如果:%变量%`、`%变量%==true` 等）→ 是否取反。
fn var_truth_cond(cond: &str, name: &str) -> Option<bool> {
    let mut s = cond.trim();
    let mut neg = false;
    if let Some(rest) = s.strip_prefix('!') {
        neg = true;
        s = rest.trim_start();
    }
    let bare = format!("%{name}%");
    if s == bare {
        return Some(neg);
    }
    for (suffix, flip) in [
        ("==true", false),
        ("!=false", false),
        ("==false", true),
        ("!=true", true),
    ] {
        if let Some(base) = s.strip_suffix(suffix) {
            if base.trim_end() == bare {
                return Some(neg ^ flip);
            }
        }
    }
    None
}

/// NEB0126：条件里 `$JSON存在 %对象% 键$` 判断顶层键存在性时，可直接写 `键 in %对象%`。
///
/// 只认字面单层键（不含 `.`、不是纯数字）：`$JSON存在` 会把键按 `.` 拆成路径，路径判断仍保留原写法。
/// 另外识别「赋值 + 下一行判断」的中间变量写法（`有:$JSON存在 %对象% 键$` + `如果:%有%==true`），
/// 变量在本词条前面写过 / 读过、判断之后还会被读取、或声明在模块作用域时不提示，避免改动复用逻辑。
pub(crate) fn check_json_exists_in(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    const HEADS: [&str; 3] = ["否则如果:", "条件循环:", "如果:"];
    for_each_code_line(lines, |idx, raw| {
        let t = raw.trim();
        let Some((head, cond)) = HEADS
            .iter()
            .find_map(|h| t.strip_prefix(h).map(|rest| (*h, rest)))
        else {
            return;
        };
        let Some((neg, obj, key)) = json_exists_in_cond(cond) else {
            return;
        };
        let cond_text = if neg {
            format!("!({key} in {obj})")
        } else {
            format!("{key} in {obj}")
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::JSON_EXISTS_IN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            format!(
                "`$JSON存在 {obj} {key}$` 判断顶层键存在性，可直接写 `{head}{cond_text}`：单层键在条件里用 `in` 更直接；`$JSON存在` 会把键按 `.` 拆成路径"
            ),
        ));
    });
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 2 {
        return;
    }
    let code_set: HashSet<usize> = code.iter().copied().collect();
    let module_keys = module_scope_keys(lines);
    for pos in 0..code.len() {
        let idx = code[pos];
        let t = lines[idx].trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || a.ty.is_some() || a.lib_scope {
            continue;
        }
        let key = a.key.trim();
        if !plain_read_target(key) || module_keys.contains(key) {
            continue;
        }
        let Some((obj, jkey)) = json_exists_plain_call(a.value.trim()) else {
            continue;
        };
        let Some(&cond_idx) = code.get(pos + 1) else {
            continue;
        };
        if crate::toolkit::precompile::lint::indent_width(&lines[cond_idx])
            != crate::toolkit::precompile::lint::indent_width(&lines[idx])
        {
            continue;
        }
        let t2 = lines[cond_idx].trim();
        let Some((head, cond)) = ["否则如果:", "如果:"].iter().find_map(|h| {
            t2.strip_prefix(h).map(|rest| (*h, rest))
        }) else {
            continue;
        };
        let Some(neg) = var_truth_cond(cond, key) else {
            continue;
        };
        let (start, end) = entry_bounds(lines, idx);
        if lines[start..idx]
            .iter()
            .any(|raw| line_writes_var(raw.trim(), key))
            || key_used_before(lines, start, idx, key)
            || key_used_in(lines, &code_set, cond_idx + 1, end, key)
        {
            continue;
        }
        let cond_text = if neg {
            format!("!({jkey} in {obj})")
        } else {
            format!("{jkey} in {obj}")
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::JSON_EXISTS_IN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{t}` 与下一行 `{head}{}` 可合并为 `{head}{cond_text}`：顶层键存在性直接在条件里用 `in` 判断，省掉中间变量；`$JSON存在` 会把键按 `.` 拆成路径",
                cond.trim()
            ),
        ));
    }
}

/// NEB0103：`变量:$JSON解析 %源% 键…$`（每层一个参数）的结果只读取一次时，读取处可直接写 `%源.键%`。
///
/// 结果被读取多次、结果变量还有复合赋值 / 字段写入、源变量之后被重新赋值时都不提示：
/// 这几种写法下内联会改变取值时机或次数。相邻多行解析同一个源变量时视为一组解构，
/// 整组都不提示（这种写法是成批取字段，逐行内联反而难读）。
pub(crate) fn check_json_read_shortcut(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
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
            && crate::lang::syntax::parse_entry_head(lines[idx].trim()).is_some()
        {
            entry_start = idx;
        }
        let t = lines[idx].trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value {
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
        if crate::lang::syntax::next_code_line(lines, idx + 1).is_some_and(|l| l.trim() == output_like) {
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
            crate::lang::diagnostic::code::JSON_READ_SHORTCUT,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{key}` 只读取一次，可删掉这行赋值，把读取处的 `%{key}%` 改成 `%{base}.{path}%`"
            ),
        ));
    }
}

/// 一行是否是 `变量:$JSON解析 %源% 键…$`：返回源变量名。
pub(crate) fn json_parse_line_source(line: &str) -> Option<String> {
    let a = crate::lang::syntax::lex_assign(line.trim())?;
    if a.op != crate::lang::syntax::AssignOp::Value {
        return None;
    }
    json_parse_fixed_key(a.value.trim()).map(|(base, _)| base)
}

/// 相邻多行解析同一个源变量时整组跳过：成批取字段不逐行内联。
pub(crate) fn json_parse_groups(code: &[usize], lines: &[String]) -> HashSet<usize> {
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
pub(crate) fn json_parse_fixed_key(v: &str) -> Option<(String, String)> {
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

/// 可内联的结果变量名：普通可写变量，排除块头 / 全局变量 / 路径与解构写法。
pub(crate) fn plain_read_target(key: &str) -> bool {
    !key.is_empty()
        && !key.contains('%')
        && !key.contains(',')
        && !key.contains('.')
        && !key.starts_with('*')
        && key != "_"
        && key != "忽"
        && !key.chars().all(|c| c.is_ascii_digit())
        && !(is_global_var(key) && !key.starts_with('_') && !key.ends_with('_'))
        && !is_block_key(key)
}

/// `from` 之后结果变量唯一一次读取所在的行；以下情况返回 None：
/// 读取不止一次、读取前结果变量已被重新赋值、读取前源变量被改写、
/// 出现复合赋值或字段写入（需要结果变量本身继续存在）。
pub(crate) fn json_read_once_line(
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
        if crate::lang::syntax::json_member_write_path(t).is_some_and(|(b, ..)| b == key || b == base) {
            // 结果变量的字段写入需要它本身继续存在；源变量的字段写入会改变内联取值。
            return None;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        let k = a.key.trim();
        if k == key {
            match a.op {
                // 读取前的整体重新赋值：唯一那次读取拿到的已是新值。
                crate::lang::syntax::AssignOp::Value
                | crate::lang::syntax::AssignOp::RawText
                | crate::lang::syntax::AssignOp::New => {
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

/// 结构块闭合后紧跟同一变量的字段写入：`变量:@{ … }` 紧接 `变量.键:值` / `变量.键::值`。
///
/// 块内直接子行在展开期会被改写成 `路径.键:值`（见 syntax.rs 里 `frames.last()` 那条分支），
/// 与块外那行逐字等价，所以两处写法能合并：块内省掉重复的变量名，也少一次 JSON 读写。
/// 只认「块后紧跟」这个顺序——写在块**前**不等价，块的 `变量:{}` 会把之前那份对象整个覆盖。
pub(crate) fn check_member_after_struct_block(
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
        if is_global_var(target) {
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
            let Some((base, path, _, _)) = crate::lang::syntax::json_member_write_path(t) else {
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
            crate::lang::diagnostic::code::MEMBER_AFTER_STRUCT_BLOCK,
            "warning",
            dic_path,
            (first + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[first]),
            text,
        ));
    }
}

/// 单行结构体复制声明：`let 名:@结构` / `名:@结构`，返回（变量名, 结构体名）。
///
/// 空实例 `名:@结构{}` / `名:@结构{ }` 与裸复制等价（花括号里没有字段），一并识别。
pub(crate) fn struct_copy_decl(t: &str) -> Option<(String, String)> {
    let a = crate::lang::syntax::lex_assign(t)?;
    if a.op != crate::lang::syntax::AssignOp::Value {
        return None;
    }
    let mut value = a.value.trim();
    if let Some(head) = value.strip_suffix('}') {
        if let Some(head) = head.trim_end().strip_suffix('{') {
            value = head.trim_end();
        }
    }
    if !is_plain_struct_ref(value) {
        return None;
    }
    let key = a.key.trim();
    if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((key.to_string(), value[1..].trim().to_string()))
}

/// 带参单行结构体实例声明：`名:@结构 参数...`，返回（变量名, 结构体名, `@结构 参数...` 原文）。
fn struct_args_decl(t: &str) -> Option<(String, String, String)> {
    let a = crate::lang::syntax::lex_assign(t)?;
    if a.op != crate::lang::syntax::AssignOp::Value {
        return None;
    }
    let value = a.value.trim();
    let rest = value.strip_prefix('@')?;
    if rest.contains(['{', '}']) {
        return None;
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next()?.trim();
    let args = parts.next()?.trim();
    if name.is_empty()
        || args.is_empty()
        || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    let key = a.key.trim();
    if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((key.to_string(), name.to_string(), value.to_string()))
}

/// 结构体复制后逐字段赋值、最后整体追加进数组：`let 项:@名`（或空实例 `let 项:@名{}`）+ `项.键:值`… + `列+:%项%`。
///
/// 三段等价于追加对象块 `列+:@名{ … }`：块内直接子行就是 `键:值` / `键::值`，
/// 闭合处把复制好的实例整体追加进数组，省掉中间变量与逐次 JSON 读写。
/// 带参数的 `库:@结构名 参数...` 紧跟 `果+:%库%` 也属于同类冗余，可直接写 `果+:@结构名 参数...`。
pub(crate) fn check_struct_copy_append(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::lang::types::Type)>>,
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
            && crate::lang::syntax::parse_entry_head(lines[idx].trim()).is_some()
        {
            entry_start = idx;
        }
        let t = lines[idx].trim();
        // 带参单行结构体实例后紧跟整体追加：直接改写为 `目标+:@结构名 参数...`。
        if let Some((var, name, value)) = struct_args_decl(t) {
            if is_global_var(&var) || is_block_key(&var) || !structs.contains_key(&name) {
                continue;
            }
            let indent = crate::toolkit::precompile::lint::indent_width(&lines[idx]);
            let Some(&append_idx) = code.get(pos + 1) else {
                continue;
            };
            let Some(a) = crate::lang::syntax::lex_assign(lines[append_idx].trim()) else {
                continue;
            };
            if a.op != crate::lang::syntax::AssignOp::Inc
                || a.key.trim().is_empty()
                || a.key.trim() == var.as_str()
                || a.value.trim() != format!("%{var}%")
                || crate::toolkit::precompile::lint::indent_width(&lines[append_idx]) != indent
            {
                continue;
            }
            let entry_stop = next_entry_line(lines, append_idx + 1);
            if key_used_before(lines, entry_start, idx, &var)
                || key_used_in(lines, &code_set, append_idx + 1, entry_stop, &var)
            {
                continue;
            }
            let target = a.key.trim();
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::STRUCT_COPY_APPEND_BLOCK,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::indent_column(&lines[idx]),
                format!("`{t}` 仅用于 `{target}+:%{var}%` 追加：可直接写 `{target}+:{value}`，省掉中间变量"),
            ));
            continue;
        }
        let Some((var, name)) = struct_copy_decl(t) else {
            continue;
        };
        if is_global_var(&var) || is_block_key(&var) || !structs.contains_key(&name) {
            continue;
        }
        let indent = crate::toolkit::precompile::lint::indent_width(&lines[idx]);
        // 紧随其后的同缩进字段写入：换变量 / 换缩进（可能在分支里）就停。
        let mut fields: Vec<String> = Vec::new();
        let mut next_pos = pos + 1;
        while let Some(&next) = code.get(next_pos) {
            if crate::toolkit::precompile::lint::indent_width(&lines[next]) != indent {
                break;
            }
            let t = lines[next].trim();
            let Some((base, path, value_at, _)) = crate::lang::syntax::json_member_write_path(t) else {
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
        let Some(a) = crate::lang::syntax::lex_assign(lines[append_idx].trim()) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Inc
            || a.key.trim().is_empty()
            || a.key.trim() == var.as_str()
            || a.value.trim() != format!("%{var}%")
            || crate::toolkit::precompile::lint::indent_width(&lines[append_idx]) != indent
        {
            continue;
        }
        // 追加之后是否还会读这个变量：只看本词条，同名变量在别的词条里互不相干。
        let entry_stop = next_entry_line(lines, append_idx + 1);
        if key_used_before(lines, entry_start, idx, &var)
            || key_used_in(lines, &code_set, append_idx + 1, entry_stop, &var)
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
            crate::lang::diagnostic::code::STRUCT_COPY_APPEND_BLOCK,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            text,
        ));
    }
}

/// 单行内联 JSON 值赋值后紧跟 `目标+:%变量%` 整体追加（NEB0119）：
///
/// ```text
/// 项:{"id":"%编号%","title":"%标题%"}
/// 列+:%项%
/// ```
///
/// 等价于直接把 JSON 值写进追加：`列+:{"id":"%编号%","title":"%标题%"}`，省掉中间变量。
/// 变量在本词条里前面已读过 / 追加后还读、两行缩进不同（追加可能在分支里）、
/// 右值含 `$` 调用或 `@` 结构体 / 值链 / 文本框时不提示。
pub(crate) fn check_redundant_append_assign(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 2 {
        return;
    }
    let code_set: HashSet<usize> = code.iter().copied().collect();
    let module_keys = super::vars::module_scope_keys(lines);
    let mut entry_start = 0usize;
    for (pos, &idx) in code.iter().enumerate() {
        if !lines[idx].starts_with([' ', '\t'])
            && crate::lang::syntax::parse_entry_head(lines[idx].trim()).is_some()
        {
            entry_start = idx;
        }
        let t = lines[idx].trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || a.ty.is_some() || a.lib_scope {
            continue;
        }
        let key = a.key.trim();
        if !plain_read_target(key) || module_keys.contains(key) {
            continue;
        }
        let value = a.value.trim();
        if !is_inline_json_value(value) {
            continue;
        }
        let Some(&append_idx) = code.get(pos + 1) else {
            continue;
        };
        let indent = crate::toolkit::precompile::lint::indent_width(&lines[idx]);
        if crate::toolkit::precompile::lint::indent_width(&lines[append_idx]) != indent {
            continue;
        }
        let Some(target) = append_of(lines[append_idx].trim(), key) else {
            continue;
        };
        let entry_stop = next_entry_line(lines, append_idx + 1);
        if key_used_before(lines, entry_start, idx, key)
            || key_used_in(lines, &code_set, append_idx + 1, entry_stop, key)
        {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::REDUNDANT_APPEND_ASSIGN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{key}` 只用于下一行 `{target}+:%{key}%` 追加：可直接写 `{target}+:{value}`，省掉中间变量"
            ),
        ));
    }
}

/// 单行内联 JSON 值：`{…}` 或 `[…]`，不含 `$` 调用 / 值链 / 结构体引用。
fn is_inline_json_value(v: &str) -> bool {
    if v.len() <= 2 || v.contains('$') || v.contains(">>>") {
        return false;
    }
    (v.starts_with('{') && v.ends_with('}')) || (v.starts_with('[') && v.ends_with(']'))
}

/// 同一对象建好后连续写字段：`变量:@名` / `变量:@名{}` 复制出实例后紧接 `变量.键:值` / `变量.键::值`，
/// 以及 `类名.成员:%变量%` 之后对成员的 `$JSON设置[$] %类名.成员% 键 值$`——
/// 这些字段都能并进建对象的结构块，省掉逐次 JSON 读写。
///
/// 只认同缩进、紧邻的连续写入；字段值里读到变量本身（块内还没有这个变量）时不提示。
/// 空实例 `变量:@名{}` 与裸复制 `变量:@名` 后只写一处字段也算（块内那行直接顶掉原两行）。
pub(crate) fn check_struct_block_field_merge(
    lines: &[String],
    dic_path: &str,
    structs: &HashMap<String, Vec<(String, crate::lang::types::Type)>>,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.len() < 3 {
        return;
    }
    for (pos, &idx) in code.iter().enumerate() {
        let t = lines[idx].trim();
        let Some((var, name)) = struct_copy_decl(t) else {
            continue;
        };
        // 显式声明前缀（`let` / `const`）的结构块头不被语法识别，改写成块会非法。
        if ["let ", "const "]
            .iter()
            .any(|kw| t.starts_with(kw))
        {
            continue;
        }
        if is_global_var(&var) || is_block_key(&var) {
            continue;
        }
        let indent = crate::toolkit::precompile::lint::indent_width(&lines[idx]);
        let mut next = pos + 1;
        let mut first = None;
        let mut direct = 0usize;
        let mut fields: Vec<String> = Vec::new();
        let mut reads_self = false;
        while let Some(&n) = code.get(next) {
            if crate::toolkit::precompile::lint::indent_width(&lines[n]) != indent {
                break;
            }
            let line = lines[n].trim();
            let Some((base, path, value_at, _)) = crate::lang::syntax::json_member_write_path(line) else {
                break;
            };
            if base != var.as_str() {
                break;
            }
            reads_self |= reads_var(&line[value_at..], &var);
            first.get_or_insert(n);
            fields.push(path.join("."));
            direct += 1;
            next += 1;
        }
        // 写完整体追加 `列+:%变量%`：结构体已声明时归 NEB0109，不重复提示；
        // 结构体只在运行期存在（跨库引入没解析到）时 NEB0109 不报，这里按追加块写法补一条。
        let mut append: Option<String> = None;
        if let Some(&n) = code.get(next) {
            if crate::toolkit::precompile::lint::indent_width(&lines[n]) == indent {
                if let Some(target) = append_of(lines[n].trim(), &var) {
                    if structs.contains_key(&name) {
                        continue;
                    }
                    append = Some(target);
                    next += 1;
                }
            }
        }
        // 桥接：`类名.成员:%变量%` 之后写成员字段，落在同一个对象上，一样能并进块里。
        let mut member: Option<(String, String)> = None;
        if append.is_none() {
            if let Some(&n) = code.get(next) {
                if crate::toolkit::precompile::lint::indent_width(&lines[n]) == indent {
                    if let Some(m) = member_alias(lines[n].trim(), &var) {
                        member = Some(m);
                        next += 1;
                    }
                }
            }
        }
        let mut aliased = 0usize;
        if let Some((base, m)) = member.as_ref() {
            while let Some(&n) = code.get(next) {
                if crate::toolkit::precompile::lint::indent_width(&lines[n]) != indent {
                    break;
                }
                let Some((key, value)) = member_json_write(lines[n].trim(), base, m) else {
                    break;
                };
                reads_self |= reads_var(&value, &var);
                first.get_or_insert(n);
                fields.push(key);
                aliased += 1;
                next += 1;
            }
        }
        // 字段值里读到对象本身时块内还没有它，改写会改语义。
        let Some(first) = first else { continue };
        if reads_self {
            continue;
        }
        // 单行空实例 `变量:@名{}` 与裸复制 `变量:@名` 只写一处字段也值得提示：
        // 块内那行 `键:值` 直接顶掉原两行，少一次 JSON 读写。
        let empty_instance = append.is_none() && member.is_none() && t.ends_with('}');
        let block = format!("{var}:@{name}{{ … }}");
        let member_text = member.as_ref().map(|(b, m)| format!("{b}.{m}"));
        let text = match (append.as_deref(), member_text.as_deref()) {
            (Some(target), _) => format!(
                "`{var}` 复制后写了 {} 个字段（`{}`），再 `{target}+:%{var}%` 追加：可直接写追加对象块 `{target}+:@{name}{{ … }}`（块内直接写 `键:值` / `键::值`、省略变量名），少一次 JSON 读写",
                fields.len(),
                fields.join("` / `")
            ),
            (None, Some(m)) if direct > 0 => format!(
                "`{var}` 建好（第 {} 行）后写了 {direct} 个字段，`{m}:%{var}%` 之后又写了 {aliased} 个：把字段都并进建对象的块里 `{block}`（块内直接写 `键:值` / `键::值`、省略变量名），少一次 JSON 读写",
                idx + 1
            ),
            (None, Some(m)) => format!(
                "`{var}` 建好（第 {} 行）后先赋给 `{m}`、又写了 {aliased} 个字段：把这些字段并进建对象的块里 `{block}`（块内直接写 `键:值` / `键::值`、省略变量名），`{m}:%{var}%` 只留一次赋值",
                idx + 1
            ),
            (None, None) if fields.len() == 1 => {
                let write = lines[first].trim();
                let inner = write.split_once('.').map_or(write, |(_, rest)| rest.trim());
                let lead = if empty_instance {
                    format!("`{var}` 用空实例 `@{name}{{}}` 建好后只写了一个字段（`{}`）", fields[0])
                } else {
                    format!("`{var}` 复制 `@{name}` 后只写了一个字段（`{}`）", fields[0])
                };
                format!(
                    "{lead}：直接写进结构块 `{block}`（块内写 `{inner}`、省略变量名），少一次 JSON 读写"
                )
            }
            (None, None) => format!(
                "`{var}` 建好后连续写了 {} 个字段（`{}`）：可以一次写进结构块 `{block}`，块内直接写 `键:值` / `键::值`（省略变量名），少一次 JSON 读写",
                fields.len(),
                fields.join("` / `")
            ),
        };
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::STRUCT_BLOCK_FIELD_MERGE,
            "warning",
            dic_path,
            (first + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[first]),
            text,
        ));
    }
}

/// 从 `from` 起下一个顶层词条头所在行；到文件末尾都没有时返回行数。
fn next_entry_line(lines: &[String], from: usize) -> usize {
    (from..lines.len())
        .find(|&i| {
            !lines[i].starts_with([' ', '\t'])
                && crate::lang::syntax::parse_entry_head(lines[i].trim()).is_some()
        })
        .unwrap_or(lines.len())
}

/// 整体追加 `列+:%变量%`：返回追加目标（列）。
fn append_of(t: &str, var: &str) -> Option<String> {
    let a = crate::lang::syntax::lex_assign(t)?;
    if a.op != crate::lang::syntax::AssignOp::Inc || a.value.trim() != format!("%{var}%") {
        return None;
    }
    let key = a.key.trim();
    if key.is_empty() || key == var {
        return None;
    }
    Some(key.to_string())
}

/// `类名.成员:%变量%`（类内把对象交给自己的成员）：返回（类名, 成员名）。
fn member_alias(t: &str, var: &str) -> Option<(String, String)> {
    let (lhs, rhs) = t.split_once(':')?;
    if rhs.trim() != format!("%{var}%") {
        return None;
    }
    let (base, member) = lhs.trim().split_once('.')?;
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    (plain(base) && plain(member)).then(|| (base.to_string(), member.to_string()))
}

/// 成员对象上的固定键写入：`类名.成员:$JSON设置[$] %类名.成员% 键 值$`，返回（键, 值原文）。
fn member_json_write(t: &str, base: &str, member: &str) -> Option<(String, String)> {
    let (lhs, rest) = t.split_once(':')?;
    let lhs = lhs.trim();
    if lhs != format!("{base}.{member}") {
        return None;
    }
    let call = rest.trim().strip_prefix('$')?.strip_suffix('$')?;
    let (fname, args) = match call.split_once(char::is_whitespace) {
        Some((fname, args)) => (fname.trim(), args),
        None => return None,
    };
    if !matches!(fname, "JSON设置" | "JSON设置文本") {
        return None;
    }
    let args: Vec<&str> = args.split_whitespace().collect();
    if args.len() != 3 || args[0].trim() != format!("%{base}.{member}%") {
        return None;
    }
    let key = args[1].trim().trim_matches('"');
    if !plain_json_key(key) {
        return None;
    }
    Some((key.to_string(), args[2].trim().to_string()))
}

/// 文本里是否读到该变量本身（含 `%变量.字段%`）。
fn reads_var(text: &str, var: &str) -> bool {
    var_refs(text)
        .iter()
        .any(|(_, seg)| var_base_name(seg) == Some(var))
}

/// 结构块头里的变量名（`变量:@名{` / `变量:@{`）；匿名块与内联 JSON 块返回 None。
pub(crate) fn struct_block_target(t: &str) -> Option<&str> {
    match crate::lang::syntax::struct_block_header(t)? {
        crate::lang::syntax::StructHead::Struct { target, .. }
        | crate::lang::syntax::StructHead::Object { target } => (!target.is_empty()).then_some(target),
        crate::lang::syntax::StructHead::Json { .. } => None,
    }
}

/// 赋值右侧只有一个变量引用的方括号：`变量:[%原变量%]`。
///
/// `[...]` 只有在内容构成算术 / 字符串表达式时才在文本行里求值（`interp::should_eval_bracket`
/// 走 `count::is_string_or_arith_expr`），但赋值路径会把值整体交给 `count_text` 算一遍：
/// 同一个 `[%数%]` 在赋值里得到 `3`、在文本行里又原样印出 `[3]` —— 同一写法两种结果。
/// 这种「一半功能」的包装没有意义；如果这个中间变量只在本词条的循环上界读过一次
/// （`循环:i=0~%上%`），整行都能删掉，直接把原变量写进上界。
pub(crate) fn check_bare_bracket_assign(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut code: Vec<usize> = Vec::new();
    for_each_code_line(lines, |idx, _| code.push(idx));
    if code.is_empty() {
        return;
    }
    for (pos, &idx) in code.iter().enumerate() {
        let t = lines[idx].trim();
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value {
            continue;
        }
        let key = a.key.trim();
        if key.is_empty()
            || key.contains('.')
            || key.contains(',')
            || key.contains('%')
            || is_global_var(key)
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
                && crate::lang::syntax::parse_entry_head(raw.trim()).is_some()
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
            crate::lang::diagnostic::code::BARE_BRACKET_ASSIGN,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            text,
        ));
    }
}

/// `变量:[%原变量%]` 右侧方括号里的内容；带运算符、不是整段方括号、或没有变量引用时返回 None。
///
/// 带运算符（`[%数%+0]`）是真的算术，两条路径都会求值，不存在两套行为，不提示。
/// 方括号只是值的一部分（`[img=%键%]` 这类模板前缀 / 多段拼接）也不算「多余包装」，同样不提示。
pub(crate) fn bare_bracket_var(value: &str) -> Option<&str> {
    let v = value.trim();
    if !v.starts_with('[') {
        return None;
    }
    let close = bracket_close(v, 0)?;
    if close + 1 != v.len() {
        return None;
    }
    let inner = v[1..close].trim();
    if !is_bare_var_ref(inner) || crate::runtime::num::count::is_string_or_arith_expr(inner) {
        return None;
    }
    Some(inner)
}

/// 整段只有一个 `%变量%` 引用：`%数%` 是，`img=%键%` / `%a%%b%` / `[%a%]` 都不是。
pub(crate) fn is_bare_var_ref(inner: &str) -> bool {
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
