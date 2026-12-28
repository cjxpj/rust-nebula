//! 预编译检测：const / pub const 变量修改检查（NEB0121）与 `let` 可改 `const` 建议（NEB0127）。

use crate::lang::parser::shared::code_lines;
use crate::runtime::core::model::BuildWarning;
use std::collections::{HashMap, HashSet};

use super::{data_block_open, entry_params, is_block_key, line_writes_var, DataBlock};

/// 常量检查用的有效代码行（跳过注释、文本框、JSON 正文与数据块正文）。
struct ConstLine {
    idx: usize,
    text: String,
    indent: usize,
    module: bool,
    entry: usize,
    params: Vec<String>,
}

/// 按词条与数据块扫描出参与常量写入检查的代码行。
fn scan_const_lines(lines: &[String]) -> Vec<ConstLine> {
    let is_head = |k: usize| {
        crate::toolkit::precompile::lint::indent_width(&lines[k]) == 0
            && crate::lang::syntax::is_any_entry_head_line(&lines[k])
    };
    let mut out = Vec::new();
    let mut module = true;
    let mut entry = 0usize;
    let mut params: Vec<String> = Vec::new();
    let mut skip_json = false;
    let mut data_blocks: Vec<DataBlock> = Vec::new();
    for (idx, t) in code_lines(lines) {
        if is_head(idx) {
            data_blocks.clear();
            entry += 1;
            skip_json = false;
            params = Vec::new();
            match crate::lang::syntax::parse_entry_head(&t) {
                Some(h) => {
                    module = h.name == "初始化";
                    skip_json = matches!(h.category.as_str(), "JSON" | "公开JSON");
                    params = entry_params(&t);
                }
                None => module = false,
            }
            continue;
        }
        if skip_json {
            continue;
        }
        if let Some(block) = data_blocks.last_mut() {
            if block.feed(&t) {
                data_blocks.pop();
                continue;
            }
        }
        if !data_blocks.is_empty() {
            if matches!(data_blocks.last(), Some(DataBlock::Brace(_))) {
                if let Some(nested) = data_block_open(&t) {
                    data_blocks.push(nested);
                }
            }
            continue;
        }
        let indent = crate::toolkit::precompile::lint::indent_width(&lines[idx]);
        if let Some(block) = data_block_open(&t) {
            out.push(ConstLine {
                idx,
                text: t.clone(),
                indent,
                module,
                entry,
                params: params.clone(),
            });
            data_blocks.push(block);
            continue;
        }
        out.push(ConstLine {
            idx,
            text: t,
            indent,
            module,
            entry,
            params: params.clone(),
        });
    }
    out
}

/// 常量赋值目标名：支持逗号多键，跳过指针 / 动态键 / 成员路径与块头保留名。
fn const_write_keys(key: &str) -> Vec<String> {
    key.split(',')
        .map(str::trim)
        .filter(|k| {
            !k.is_empty()
                && *k != "_"
                && !k.starts_with('*')
                && !k.contains('%')
                && !k.contains('.')
                && !k.chars().all(|c| c.is_ascii_digit())
                && !is_block_key(k)
        })
        .map(str::to_string)
        .collect()
}

/// 收集一行里可能被写入的变量名：（变量名, 是否只写库作用域）。
fn const_line_writes(t: &str, decl: crate::lang::syntax::Decl) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut seen: HashSet<(String, bool)> = HashSet::new();
    let mut push = |name: String, module_only: bool| {
        if seen.insert((name.clone(), module_only)) {
            out.push((name, module_only));
        }
    };
    if let Some(a) = crate::lang::syntax::lex_assign(t) {
        if matches!(
            decl,
            crate::lang::syntax::Decl::None | crate::lang::syntax::Decl::Pub
        ) {
            for key in const_write_keys(&a.key) {
                push(key, decl == crate::lang::syntax::Decl::Pub);
            }
        }
    }
    if let Some(a) = crate::lang::syntax::lex_dot_assign(t) {
        for key in const_write_keys(&a.key) {
            push(key, true);
        }
    }
    if let Some((base, ..)) = crate::lang::syntax::json_member_write_path(t) {
        for key in const_write_keys(base) {
            push(key, false);
        }
    }
    if let Some((base, ..)) = crate::lang::syntax::json_member_append_path(t) {
        for key in const_write_keys(base) {
            push(key, false);
        }
    }
    for call in [
        "$JSON设置 %",
        "$JSON设置文本 %",
        "$JSON追加 %",
        "$JSON追加文本 %",
    ] {
        if let Some(rest) = t.split_once(call).map(|(_, rest)| rest) {
            if let Some(end) = rest.find('%') {
                let base = rest[..end]
                    .split(['.', '['])
                    .next()
                    .unwrap_or_default()
                    .trim();
                if !base.is_empty() {
                    push(base.to_string(), false);
                }
            }
        }
    }
    out
}

/// 常量修改检查（NEB0121）：`const` / `pub const .变量` 声明后再次赋值、复合赋值、重新声明或字段 / JSON 写入报 error。
pub(crate) fn check_const_reassign(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let scanned = scan_const_lines(lines);
    let mut module_consts: HashMap<String, usize> = HashMap::new();
    for cl in &scanned {
        let Some(a) = crate::lang::syntax::lex_assign(&cl.text) else {
            continue;
        };
        if a.decl != crate::lang::syntax::Decl::Const || !(a.lib_scope || cl.module) {
            continue;
        }
        for key in const_write_keys(&a.key) {
            module_consts.entry(key).or_insert(cl.idx);
        }
    }
    struct LocalDecl {
        name: String,
        indent: usize,
        is_const: bool,
        line: usize,
    }
    let mut locals: Vec<LocalDecl> = Vec::new();
    let mut current_entry = usize::MAX;
    let report = |warnings: &mut Vec<BuildWarning>, cl: &ConstLine, name: &str, decl_line: usize| {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::CONST_REASSIGN,
            "error",
            dic_path,
            (cl.idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[cl.idx]),
            format!(
                "常量「{}」已在第 {} 行声明（`const` / `pub const .` 初始化后即锁定），不能再次赋值或修改；运行期该写入会被忽略，需要可变变量请改为 `let {}` 或 `pub .{}:值`",
                name,
                decl_line + 1,
                name,
                name
            ),
        ));
    };
    for cl in &scanned {
        if cl.entry != current_entry {
            current_entry = cl.entry;
            locals.clear();
        }
        locals.retain(|d| d.indent <= cl.indent);
        let assign = crate::lang::syntax::lex_assign(&cl.text);
        let decl = assign
            .as_ref()
            .map(|a| a.decl)
            .unwrap_or(crate::lang::syntax::Decl::None);
        if decl == crate::lang::syntax::Decl::Const {
            let a = assign.as_ref().unwrap();
            let keys = const_write_keys(&a.key);
            if a.lib_scope || cl.module {
                for key in keys {
                    if let Some(&first) = module_consts.get(&key) {
                        if first < cl.idx {
                            report(warnings, cl, &key, first);
                        }
                    }
                }
            } else {
                for key in keys {
                    if let Some(last) = locals
                        .iter()
                        .rev()
                        .find(|d| d.name == key && d.indent == cl.indent)
                    {
                        if last.is_const {
                            report(warnings, cl, &key, last.line);
                            continue;
                        }
                    }
                    locals.push(LocalDecl {
                        name: key,
                        indent: cl.indent,
                        is_const: true,
                        line: cl.idx,
                    });
                }
            }
            continue;
        }
        if decl == crate::lang::syntax::Decl::Let {
            let a = assign.as_ref().unwrap();
            for key in const_write_keys(&a.key) {
                if cl.module {
                    if let Some(&first) = module_consts.get(&key) {
                        if first < cl.idx {
                            report(warnings, cl, &key, first);
                        }
                    }
                } else if let Some(last) = locals
                    .iter()
                    .rev()
                    .find(|d| d.name == key && d.indent == cl.indent)
                {
                    if last.is_const {
                        report(warnings, cl, &key, last.line);
                    }
                } else {
                    locals.push(LocalDecl {
                        name: key,
                        indent: cl.indent,
                        is_const: false,
                        line: cl.idx,
                    });
                }
            }
            continue;
        }
        let mut reported: HashSet<String> = HashSet::new();
        for (name, module_only) in const_line_writes(&cl.text, decl) {
            if module_only {
                if let Some(&first) = module_consts.get(&name) {
                    if !(cl.module && first >= cl.idx) && reported.insert(name.clone()) {
                        report(warnings, cl, &name, first);
                    }
                }
                continue;
            }
            if let Some(last) = locals.iter().rev().find(|d| d.name == name) {
                if last.is_const && reported.insert(name.clone()) {
                    let line = last.line;
                    report(warnings, cl, &name, line);
                }
                continue;
            }
            if cl.params.iter().any(|p| p == &name) {
                continue;
            }
            if let Some(&first) = module_consts.get(&name) {
                if !(cl.module && first >= cl.idx) && reported.insert(name.clone()) {
                    report(warnings, cl, &name, first);
                }
            }
        }
    }
}

/// 一行是否会修改指定变量：赋值、复合赋值、字段 / JSON 写入、循环或 try 绑定、条件初始化等。
fn line_modifies_var(t: &str, name: &str) -> bool {
    if let Some(a) = crate::lang::syntax::lex_assign(t) {
        for key in a.key.split(',') {
            if key.trim().trim_start_matches('*') == name {
                return true;
            }
        }
    }
    if let Some((base, ..)) = crate::lang::syntax::json_member_write_path(t) {
        if base.trim() == name {
            return true;
        }
    }
    if let Some((base, ..)) = crate::lang::syntax::json_member_append_path(t) {
        if base.trim() == name {
            return true;
        }
    }
    if let Some((base, ..)) = crate::lang::syntax::member_typed_assign(t) {
        if base.trim() == name {
            return true;
        }
    }
    for call in [
        "$JSON设置 %",
        "$JSON设置文本 %",
        "$JSON追加 %",
        "$JSON追加文本 %",
        "$JSON删 %",
        "$JSON删值 %",
    ] {
        if let Some(rest) = t.split_once(call).map(|(_, rest)| rest) {
            if let Some(end) = rest.find('%') {
                let base = rest[..end]
                    .split(['.', '['])
                    .next()
                    .unwrap_or_default()
                    .trim();
                if base == name {
                    return true;
                }
            }
        }
    }
    if let Some(rest) = t.strip_prefix("如果:") {
        if let Some((init, _)) = crate::lang::syntax::split_if_init(rest.trim()) {
            if line_modifies_var(init, name) {
                return true;
            }
        }
    }
    line_writes_var(t, name)
}

/// `let` 赋了值却从未被修改：推荐改用 `const` 赋值（NEB0127）。
pub(crate) fn check_let_should_be_const(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if lines.iter().any(|l| {
        let t = l.trim();
        t.contains("$执行词库") || t.contains("$执行词库文件")
    }) {
        return;
    }
    struct PendingLet {
        name: String,
        line: usize,
        modified: bool,
    }
    let scanned = scan_const_lines(lines);
    let mut pending: Vec<PendingLet> = Vec::new();
    let mut current_entry = usize::MAX;
    let flush = |pending: &mut Vec<PendingLet>, warnings: &mut Vec<BuildWarning>| {
        for d in pending.drain(..) {
            if d.modified {
                continue;
            }
            let raw = lines.get(d.line).map(String::as_str).unwrap_or("");
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::LET_SHOULD_BE_CONST,
                "warning",
                dic_path,
                (d.line + 1) as i64,
                crate::lang::diagnostic::indent_column(raw),
                format!(
                    "`let` 变量「{}」赋值后从未被修改：推荐改用 `const` 赋值（`const {}:值`），初始化后即锁定，避免被误改",
                    d.name, d.name
                ),
            ));
        }
    };
    for cl in &scanned {
        if cl.entry != current_entry {
            flush(&mut pending, warnings);
            current_entry = cl.entry;
        }
        // 顶层与 `[f]初始化` 的 `let` 写库作用域，可能被同库其它词条 / 文件改写，不做建议。
        if cl.module {
            continue;
        }
        if let Some(a) = crate::lang::syntax::lex_assign(&cl.text) {
            if a.decl == crate::lang::syntax::Decl::Let {
                let keys = const_write_keys(&a.key);
                for key in &keys {
                    for d in pending.iter_mut().filter(|d| d.name == *key) {
                        d.modified = true;
                    }
                }
                if a.op == crate::lang::syntax::AssignOp::Value && !a.value.trim().is_empty() {
                    for key in keys {
                        pending.push(PendingLet {
                            name: key,
                            line: cl.idx,
                            modified: false,
                        });
                    }
                }
                continue;
            }
        }
        for d in pending.iter_mut() {
            if !d.modified && line_modifies_var(&cl.text, &d.name) {
                d.modified = true;
            }
        }
    }
    flush(&mut pending, warnings);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 以固定测试词库名构建并返回预编译警告。
    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        crate::lang::parser::build_dic(
            "测试.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings
    }

    /// 修改 const / pub const 变量在预编译阶段报 NEB0121（error），只读不报。
    #[test]
    fn const_reassign_reports_error() {
        let src = "\nconst 甲:1\n甲:2\n甲+:1\n甲.字段:1\n$JSON设置 %甲% 字段 1$\n";
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::CONST_REASSIGN)
            .collect();
        assert_eq!(hits.len(), 4, "4 处写入都应报错：{:?}", hits);
        assert!(hits.iter().all(|w| w.level == "error"), "{:?}", hits);
        assert!(
            hits[0].text.contains("甲") && hits[0].text.contains("第 2 行"),
            "{}",
            hits[0].text
        );

        crate::init();
        let lib = "\n[f]初始化\npub const .常甲:1\npub const .常乙=数值:5\n.常甲:9\n常甲:8\n.常甲+:1\npub const .常乙=数值:9\npub .常甲:7\n\n[公开函数]改\n.常甲:4\npub const .常甲:5\n";
        let lines: Vec<String> = lib.lines().map(|s| s.to_string()).collect();
        let w = crate::lang::parser::build_dic("pkg/常库/main.n", &lines).warnings;
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::CONST_REASSIGN)
            .collect();
        assert_eq!(hits.len(), 7, "库常量修改应逐行报错：{:?}", hits);
        assert!(hits.iter().all(|w| w.level == "error"), "{:?}", hits);
        assert!(hits.iter().any(|w| w.text.contains("第 3 行")), "{:?}", hits);
    }

    /// 参数 / let 阴影、只读、块内局部常量与 JSON 正文里的字段不误报。
    #[test]
    fn const_reassign_skips_shadow_and_readonly() {
        let src = concat!(
            "\nconst 外:1\n",
            "%外%\n\n",
            "[函数]参数阴影 外\n",
            "外:2\n\n",
            "[函数]局部同名\n",
            "let 外:2\n",
            "外:3\n\n",
            "[函数]分块\n",
            "如果:1\n",
            "    const 内:1\n",
            "    内:2\n",
            "如果尾\n",
            "内:3\n\n",
            "[公开JSON]对象\n",
            "外:值\n\n",
            "[函数]数据块\n",
            "项:{\n",
            "    外:值\n",
            "}\n",
        );
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::CONST_REASSIGN)
            .collect();
        assert_eq!(hits.len(), 1, "只应报块内局部常量的修改：{:?}", hits);
        assert!(hits[0].text.contains("内"), "{}", hits[0].text);
    }

    /// `let` 赋了值却从未被修改：推荐改用 `const`（warning）。
    #[test]
    fn let_never_modified_suggests_const() {
        let src = "\n[f]入口\nlet 只读:1\nlet 只读文本:%只读%\n%只读%%只读文本%\n";
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::LET_SHOULD_BE_CONST)
            .collect();
        assert_eq!(hits.len(), 2, "两个只读 let 都应提示：{:?}", hits);
        assert!(hits.iter().all(|w| w.level == "warning"), "{:?}", hits);
        assert!(hits[0].text.contains("只读"), "{}", hits[0].text);
    }

    /// 被再次赋值 / 复合赋值 / 写字段 / JSON 改写 / 循环或 try 绑定 / 条件初始化改写的 `let` 不提示；
    /// 空声明、`const`、顶层与 `[f]初始化`、含 `$执行词库$` 的文件也不提示。
    #[test]
    fn let_never_modified_skips_modified_and_module_scope() {
        let src = concat!(
            "\nlet 顶层只读:1\n",
            "[f]初始化\n",
            "let 模块只读:1\n\n",
            "[函数]各种修改\n",
            "let 重赋:1\n",
            "重赋:2\n",
            "let 复合:1\n",
            "复合+:1\n",
            "let 字段:初始\n",
            "字段.键:值\n",
            "let JSON改写:初始\n",
            "$JSON设置 %JSON改写% 键 值$\n",
            "let JSON删除:初始\n",
            "$JSON删 %JSON删除% 键$\n",
            "let 循环绑定:1\n",
            "遍历:循环绑定,项=%数据%\n",
            "结束\n",
            "let 捕获:1\n",
            "try=捕获:\n",
            "结束\n",
            "let 条件初始化:1\n",
            "如果:条件初始化:2;%条件初始化%==2\n",
            "    条件初始化\n",
            "如果尾\n",
            "let 空声明:\n",
            "空声明:1\n",
            "const 常量:1\n",
            "%顶层只读%%模块只读%%重赋%%复合%%字段%%JSON改写%%JSON删除%%循环绑定%%捕获%%条件初始化%%空声明%%常量%\n",
            "[函数]另一词条改同名\n",
            "let 独立:1\n",
            "%独立%\n",
            "[函数]其它词条\n",
            "独立:2\n",
        );
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::LET_SHOULD_BE_CONST)
            .collect();
        assert_eq!(hits.len(), 1, "只应提示「独立」：{:?}", hits);
        assert!(hits[0].text.contains("独立"), "{}", hits[0].text);

        crate::init();
        let exec = "\n[f]入口\nlet 子库改写:1\n$执行词库 子.n$\n";
        let w = build(exec);
        assert!(
            !w.iter()
                .any(|x| x.code == crate::lang::diagnostic::code::LET_SHOULD_BE_CONST),
            "{:?}",
            w
        );
    }
}
