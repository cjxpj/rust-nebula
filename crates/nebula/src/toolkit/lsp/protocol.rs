use super::*;

pub(super) fn initialize_result() -> Value {
    json!({
        "capabilities": {
            "textDocumentSync": {
                "openClose": true,
                "change": 1,
                "save": {"includeText": true}
            },
            "completionProvider": {
                "resolveProvider": false,
                "triggerCharacters": ["$", "%", ".", " "]
            },
            "hoverProvider": true,
            "definitionProvider": true,
            "referencesProvider": true,
            "documentSymbolProvider": true,
            "renameProvider": {"prepareProvider": true},
            "workspaceSymbolProvider": true,
            "signatureHelpProvider": {"triggerCharacters": ["$", " "]},
            "documentFormattingProvider": true,
            "codeActionProvider": true,
            "workspace": {
                "workspaceFolders": {"supported": true, "changeNotifications": true}
            }
        },
        "serverInfo": {"name": "nebula-lsp", "version": crate::VERSION}
    })
}

pub(super) fn response(id: Option<Value>, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "result": result
    })
}

pub(super) fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()}
    })
}

pub(super) fn push_item(
    items: &mut Vec<Value>,
    seen: &mut HashSet<String>,
    label: &str,
    kind: i32,
    detail: &str,
    documentation: &str,
    rank: i32,
) {
    if !seen.insert(label.to_string()) {
        return;
    }
    let mut item = json!({
        "label": label,
        "kind": kind,
        "detail": detail,
        "insertText": label,
        "sortText": format!("{rank:02}{label}")
    });
    if !documentation.is_empty() {
        item["documentation"] = json!({"kind": "markdown", "value": documentation});
    }
    items.push(item);
}

pub(super) fn keywords() -> Vec<(&'static str, &'static str, i32, &'static str)> {
    vec![
        ("如果:", "条件分支", 14, "条件分支：如果:条件"),
        ("否则如果:", "追加条件", 14, "追加条件：否则如果:条件"),
        ("否则", "否则分支", 14, "否则分支：否则"),
        ("匹配:", "模式匹配", 14, "模式匹配：匹配:表达式"),
        ("如果是:", "匹配分支", 14, "匹配分支：如果是:值"),
        ("循环:", "循环块", 14, "循环块：循环:次数"),
        ("条件循环:", "条件循环", 14, "条件循环：条件循环:条件"),
        ("遍历:", "遍历集合", 14, "遍历集合：遍历:列表"),
        ("try", "错误捕获块", 14, "错误捕获块：try"),
        ("finally:", "清理块", 14, "清理块：finally:"),
        ("结束", "闭合块", 14, "闭合当前块：结束（不能闭合判断块）"),
        (
            "如果尾",
            "闭合判断块",
            14,
            "闭合判断块：如果尾（判断块唯一闭合写法）",
        ),
        ("引入", "引入库", 14, "引入库：$引入 库名$"),
        ("函数", "函数词条", 14, "函数词条：[函数]名称"),
        (
            "JSON",
            "JSON 结构体",
            14,
            "JSON 结构体（定义模块级常量；`键?` / `键?=类型` 可缺省，`变量:@名称` 复制出可赋值实例）",
        ),
        (
            "公开JSON",
            "公开 JSON 结构体",
            14,
            "公开 JSON 结构体（跨库可用：其他库可直接 `$名称$` 取常量）",
        ),
        ("类", "类方法", 14, "类方法：[函数:类名]方法"),
        ("返回", "返回结果", 14, "返回结果：$返回 值$"),
    ]
}

pub(super) fn keyword_help(name: &str) -> Option<&'static str> {
    let key = name.trim_end_matches(':');
    keywords()
        .into_iter()
        .find(|(label, _, _, _)| label.trim_end_matches(':') == key)
        .map(|(_, _, _, help)| help)
}

/// 内置函数在面板文档里的位置：首次调用时扫描 `pkg/管理面板/文档/函数` 并缓存，
/// 找不到（例如未安装面板库）时返回 None，不影响悬停的其他内容。
///
/// 只给文件名与标题、不给行号：文档一改行号就漂移，而悬停内容不该有会过期的数字。
pub(super) fn builtin_doc_hint(name: &str) -> Option<String> {
    use std::sync::OnceLock;

    static INDEX: OnceLock<BTreeMap<String, Vec<crate::toolkit::precompile::doccheck::DocRef>>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let dir = crate::base::paths::app_dir_path()
            .join("pkg")
            .join("管理面板")
            .join("文档")
            .join("函数");
        crate::toolkit::precompile::doccheck::scan(&[dir])
            .map(|report| report.index)
            .unwrap_or_default()
    });
    let hit = index.get(name)?.first()?;
    let file = hit
        .file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| hit.file.display().to_string());
    Some(format!("详见面板文档《{}》/ {}", file, hit.title))
}

pub(super) fn entry_display(head: &crate::lang::syntax::EntryHead) -> String {
    if head.class.is_empty() {
        head.name.clone()
    } else {
        format!("{}.{}", head.class, head.name)
    }
}

/// 词条定义所在行（0 起算）：先按 `类.名` 匹配，再按词条名匹配；
/// 点击类命名空间名时落到该类的首个成员声明（如 `[函数:数据库]new`），
/// 点击 `//@注册` 目标方法时落在紧邻的函数定义行。
pub(super) fn entry_line(text: &str, name: &str) -> Option<usize> {
    if let Some(line) = text.lines().enumerate().find_map(|(i, line)| {
        let head = crate::lang::syntax::parse_entry_head(line)?;
        (entry_display(&head) == name || crate::lang::syntax::entry_names(&head).contains(&name))
            .then_some(i)
    }) {
        return Some(line);
    }
    if let Some(line) = text.lines().enumerate().find_map(|(i, line)| {
        let head = crate::lang::syntax::parse_entry_head(line)?;
        (head.class == name).then_some(i)
    }) {
        return Some(line);
    }
    let lines: Vec<&str> = text.lines().collect();
    registration_entry_line(&lines, name)
}

/// `//@注册` / `//@注入` 行到紧邻函数定义行的映射：点击 `目标 别名 名` 里的别名
/// 或目标索引名，跳到该函数的定义行（异常缺少函数时退回指令行本身）。
pub(super) fn registration_entry_line(lines: &[&str], name: &str) -> Option<usize> {
    let mut fallback = None;
    let mut pending: Option<(String, usize)> = None;
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        let spec = ["//@注册", "//@注入", "//注入"].iter().find_map(|p| {
            t.strip_prefix(p)
                .filter(|r| r.is_empty() || r.starts_with([' ', '\t']))
                .map(|r| r.trim())
        });
        if let Some(spec) = spec {
            let mut parts = spec.split_whitespace();
            let target = parts.next().unwrap_or("");
            let alias = match (parts.next(), parts.next(), parts.next()) {
                (Some(kw), Some(n), None) if kw == "别名" => Some(n.to_string()),
                _ => None,
            };
            let index = alias.unwrap_or_else(|| {
                target.rsplit('.').next().unwrap_or(target).to_string()
            });
            if index == name && fallback.is_none() {
                fallback = Some(i);
            }
            pending = Some((index, i));
            continue;
        }
        if let Some((index, reg_line)) = pending.take() {
            if !t.is_empty() && index == name {
                return Some(if crate::lang::syntax::parse_entry_head(raw).is_some() {
                    i
                } else {
                    reg_line
                });
            }
        }
    }
    fallback
}

/// 读目标文件里的词条行，生成签名 + 定义行 + 上方注释的说明。
pub(super) fn entry_doc_at(uri: &str, line_idx: usize) -> Option<String> {
    let text = std::fs::read_to_string(uri_to_path(uri)).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let head = crate::lang::syntax::parse_entry_head(lines.get(line_idx)?)?;
    let sig = if head.param.is_empty() {
        format!("[{}]{}", head.category, head.name)
    } else {
        format!("[{}]{} {}", head.category, head.name, head.param)
    };
    let mut out = format!("**{sig}**\n\n定义于第 {} 行。", line_idx + 1);
    if let Some(comment) = doc_comment_above(&lines, line_idx) {
        out.push_str("\n\n");
        out.push_str(&comment);
    }
    Some(out)
}

/// 词条头上方紧邻的 `//` 用途注释（跳过 `//@` 元信息），多行用空行分段。
pub(super) fn doc_comment_above(lines: &[&str], entry: usize) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = entry;
    while i > 0 {
        i -= 1;
        let text = lines[i].trim();
        if text.is_empty() {
            break;
        }
        let Some(rest) = text.strip_prefix("//") else {
            break;
        };
        if rest.starts_with('@') {
            break;
        }
        out.push(rest.trim().to_string());
    }
    if out.is_empty() {
        return None;
    }
    out.reverse();
    Some(out.join("\n\n"))
}
