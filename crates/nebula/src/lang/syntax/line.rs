use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineForm {
    Blank,
    Comment,
    Import,
    Call,
    Assign(Assign),
    BlockOpen(BlockKind),
    BlockClose(BlockKind),
    EntryHead(EntryHead),
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryHead {
    pub category: String,
    pub class: String,
    pub param: String,
    pub name: String,
}

/// 词法分析一行源码。识别顺序与运行时一致： 空行 → 注释 → 引入 → 整行调用 → 块闭合 → 块开启 → 赋值 → 词条头 → 文本。
pub fn lex_line(line: &str) -> LineForm {
    let t = line.trim();
    if t.is_empty() {
        return LineForm::Blank;
    }
    if t.starts_with("//") {
        return LineForm::Comment;
    }
    if parse_import_line(t).is_some() {
        return LineForm::Import;
    }
    if is_call_line(t) {
        return LineForm::Call;
    }
    if let Some(k) = block_close(t) {
        return LineForm::BlockClose(k);
    }
    if let Some(k) = block_open(t) {
        return LineForm::BlockOpen(k);
    }
    if let Some(a) = lex_assign(t) {
        return LineForm::Assign(a);
    }
    if let Some(e) = parse_entry_head(t) {
        return LineForm::EntryHead(e);
    }
    LineForm::Text
}

/// 判断一行是否为词条定义行（`[函数]`名 参数1 参数2 / `[内部]`名 / `[函数:类]`名 等）。
pub fn parse_entry_head(line: &str) -> Option<EntryHead> {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return None;
    }
    let (category, class, param, name) = parse_trigger_prefix(t);
    // `[装饰器:变量名]名称` 的冒号段是函数指针变量名，不是类名。
    let class = if category == "装饰器" {
        String::new()
    } else {
        class
    };
    if category == "函数"
        || category == "公开函数"
        || category == "内部"
        || category == "测试"
        || category == "广播函数"
        || category == "装饰器"
        || category == "变量"
        || category == "公开变量"
        || category == "JSON"
        || category == "公开JSON"
        // 机器人事件词条：`[系统]启动` / `[群事件]…` / `[按钮事件]…` / `[菜单事件]…`。
        || category == "系统"
        || category == "群事件"
        || category == "按钮事件"
        || category == "菜单事件"
        || !class.is_empty()
        || (!category.is_empty() && !param.is_empty())
    {
        Some(EntryHead {
            category,
            class,
            param,
            name,
        })
    } else {
        None
    }
}

/// 是否为词条定义行（[parse_entry_head] 的布尔形态）。
pub fn is_entry_definition_line(line: &str) -> bool {
    parse_entry_head(line).is_some()
}

/// 词条的可调用名称：顶层 `[函数]` / `[公开函数]` 支持 `主名|别名…`，其余类别只用原名。
pub fn entry_names(head: &EntryHead) -> Vec<&str> {
    if head.class.is_empty() && matches!(head.category.as_str(), "函数" | "公开函数") {
        let names: Vec<&str> = head
            .name
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !names.is_empty() {
            return names;
        }
    }
    vec![head.name.as_str()]
}

/// 任意 `[类别]名称` 形式的词条头（不做类别白名单）。
///
/// 只用于「文件第一行就是词条头」这类位置提示：`parse_entry_head` 只认内置类别，
/// 自定义类别（如 `[我的事件]上线`）在语法层不算词条头，但同样会被并入头部脚本。
/// `[1,2]` / `[注]` 这种没有名称的行不算。
pub fn is_any_entry_head_line(line: &str) -> bool {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return false;
    }
    let Some(end) = t.find(']') else {
        return false;
    };
    if end <= 1 {
        return false;
    }
    let tag = &t[1..end];
    if tag
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ',' | ' ' | '-' | '~'))
    {
        return false;
    }
    !t[end + 1..].trim().is_empty()
}

/// 该行是否会被语法层识别为块头 / 词条头。
///
/// 覆盖缩进块、文本框、`如果:` 系列分支、匹配分支与 `[...]` 词条头，供语法清单
/// （`grammar::spec`）与实现做一致性校验，也便于工具链判断一行是否为头部。
pub fn recognizes_head(line: &str) -> bool {
    let line = line.trim();
    block_open(line).is_some()
        || parse_entry_head(line).is_some()
        || python_if_header(line).is_some()
        || is_bare_if(line)
        || python_elif_header(line).is_some()
        || python_else_header(line).is_some()
        || is_match_branch_head(line)
}

/// 解析引入行：变量:$引入 目标$ / $引入 目标$。
/// 返回（实例变量名, 目标）；变量名为空表示不写值的引入。
pub fn parse_import_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    let parse_target = |rest: &str| -> Option<String> {
        let inner = rest.strip_prefix("$引入 ")?.strip_suffix('$')?.trim();
        if inner.is_empty() {
            return None;
        }
        Some(inner.to_string())
    };
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let name = line[..idx].trim();
            let rest = line[idx + 1..].trim();
            if valid_import_alias(name) && rest.starts_with("$引入 ") && rest.ends_with('$') {
                if let Some(target) = parse_target(rest) {
                    return Some((name.to_string(), target));
                }
            }
        }
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        if let Some(target) = parse_target(line) {
            return Some((String::new(), target));
        }
    }
    None
}

/// 自动模块名必须能作为变量/类名使用：非空，不含空白与语法结构字符。
pub fn valid_import_alias(alias: &str) -> bool {
    !alias.is_empty()
        && !alias.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '$' | '%' | ':' | '#' | '/' | '\\' | '.' | '[' | ']' | '{' | '}' | '"' | '\''
                )
        })
}
