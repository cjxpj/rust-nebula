//! 最小 LSP 服务：stdio JSON-RPC、诊断、补全、悬停、定义、引用、文档符号与格式化。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{self, BufRead, BufReader, BufWriter, Write};

use serde_json::{json, Value};

const MAX_DIAGNOSTIC_BYTES: usize = 1024 * 1024;

/// 编辑器打开的一份词库。
struct Document {
    text: String,
    version: i64,
}

/// LSP 会话状态。每个连接一个实例，文档只保存在内存中。
pub struct Server {
    docs: BTreeMap<String, Document>,
    shutdown: bool,
    exit: bool,
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        crate::init();
        Server {
            docs: BTreeMap::new(),
            shutdown: false,
            exit: false,
        }
    }

    /// 是否已收到 exit 通知。
    pub fn exit_requested(&self) -> bool {
        self.exit
    }

    /// 处理一条 JSON-RPC 消息，返回需要写回客户端的消息。
    /// 通知通常返回 0 条或 1 条 publishDiagnostics；请求返回 1 条响应。
    pub fn handle_json(&mut self, msg: Value) -> Vec<Value> {
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = msg.get("id").cloned();

        if method == "exit" {
            self.exit = true;
            return Vec::new();
        }
        if method == "initialize" {
            return vec![response(id, initialize_result())];
        }
        if method == "shutdown" {
            self.shutdown = true;
            return vec![response(id, Value::Null)];
        }
        if method.starts_with("$/") {
            return Vec::new();
        }

        if self.shutdown {
            if let Some(id) = id {
                return vec![error(id, -32600, "服务器正在关闭")];
            }
            return Vec::new();
        }

        match method.as_str() {
            "textDocument/didOpen" => self.did_open(&params),
            "textDocument/didChange" => self.did_change(&params),
            "textDocument/didSave" => self.did_save(&params),
            "textDocument/didClose" => self.did_close(&params),
            "textDocument/completion" => vec![response(id, self.completion(&params))],
            "textDocument/hover" => vec![response(id, self.hover(&params))],
            "textDocument/definition" => vec![response(id, self.definition(&params))],
            "textDocument/references" => vec![response(id, self.references(&params))],
            "textDocument/documentSymbol" => vec![response(id, self.document_symbols(&params))],
            "textDocument/prepareRename" => vec![response(id, self.prepare_rename(&params))],
            "textDocument/rename" => vec![response(id, self.rename(&params))],
            "workspace/symbol" => vec![response(id, self.workspace_symbols(&params))],
            "textDocument/signatureHelp" => vec![response(id, self.signature_help(&params))],
            "textDocument/formatting" => vec![response(id, self.formatting(&params))],
            _ => {
                if let Some(id) = id {
                    vec![error(id, -32601, format!("未知方法：{method}"))]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn did_open(&mut self, params: &Value) -> Vec<Value> {
        let Some(td) = params.get("textDocument") else {
            return Vec::new();
        };
        let uri = td.get("uri").and_then(Value::as_str).unwrap_or("");
        let text = td.get("text").and_then(Value::as_str).unwrap_or("");
        if uri.is_empty() {
            return Vec::new();
        }
        let version = td.get("version").and_then(Value::as_i64).unwrap_or(0);
        self.docs.insert(
            uri.to_string(),
            Document {
                text: text.to_string(),
                version,
            },
        );
        vec![self.publish(uri)]
    }

    fn did_change(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        let Some(doc) = self.docs.get_mut(uri) else {
            return Vec::new();
        };
        let Some(changes) = params.get("contentChanges").and_then(Value::as_array) else {
            return Vec::new();
        };
        // 客户端使用全量同步（textDocumentSync.change = 1），取最后一份文本。
        if let Some(text) = changes
            .last()
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
        {
            doc.text = text.to_string();
            doc.version = params
                .get("textDocument")
                .and_then(|v| v.get("version"))
                .and_then(Value::as_i64)
                .unwrap_or(doc.version);
        }
        vec![self.publish(uri)]
    }

    fn did_save(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        if let Some(text) = params.get("text").and_then(Value::as_str) {
            if let Some(doc) = self.docs.get_mut(uri) {
                doc.text = text.to_string();
            }
        }
        vec![self.publish(uri)]
    }

    fn did_close(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        self.docs.remove(uri);
        vec![json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": []}
        })]
    }

    fn publish(&self, uri: &str) -> Value {
        let (version, diagnostics) = match self.docs.get(uri) {
            Some(doc) => (doc.version, self.diagnostics(uri, doc)),
            None => (0, Vec::new()),
        };
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": uri,
                "version": version,
                "diagnostics": diagnostics
            }
        })
    }

    fn diagnostics(&self, uri: &str, doc: &Document) -> Vec<Value> {
        let text = &doc.text;
        if text.trim().is_empty() || text.len() > MAX_DIAGNOSTIC_BYTES {
            return Vec::new();
        }
        let path = uri_to_path(uri);
        let warnings = match crate::runner::check_dic(&path, text) {
            Ok(w) => w,
            Err(e) => {
                return vec![json!({
                    "range": range(0, 0, 0, 1),
                    "severity": 1,
                    "source": "nebula",
                    "message": e.to_string()
                })]
            }
        };
        let mut out = Vec::new();
        for w in warnings {
            let line_no = (w.line.max(1) - 1) as usize;
            let line = line_at(text, line_no).unwrap_or("");
            let start = utf16_offset(line, (w.column.max(1) - 1) as usize);
            let end = utf16_len(line).max(start + 1);
            let severity = if w.level == "error" {
                1
            } else if w.level == "warning" {
                2
            } else {
                3
            };
            out.push(json!({
                "range": range(line_no, start, line_no, end),
                "severity": severity,
                "code": w.code,
                "source": "nebula",
                "message": w.text
            }));
        }
        out
    }

    fn completion(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return json!([]);
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let prefix = word_prefix(line, char_idx);
        let mut items = Vec::new();
        let mut seen = HashSet::new();

        for (label, detail, kind, documentation) in keywords() {
            if prefix.is_empty() || label.starts_with(&prefix) {
                push_item(&mut items, &mut seen, label, kind, detail, documentation, 0);
            }
        }

        for (name, rule) in crate::funcs::list_funcs() {
            if prefix.is_empty() || name.starts_with(&prefix) {
                push_item(
                    &mut items,
                    &mut seen,
                    &name,
                    3,
                    &format!("内置函数（参数 {rule}）"),
                    "Nebula 内置函数",
                    2,
                );
            }
        }

        for (line_idx, entry_line) in doc.text.lines().enumerate() {
            if let Some(head) = crate::syntax::parse_entry_head(entry_line) {
                let label = entry_display(&head);
                if prefix.is_empty() || label.starts_with(&prefix) {
                    let sig = if head.param.is_empty() {
                        format!("[{}]{}", head.category, head.name)
                    } else {
                        format!("[{}]{} {}", head.category, head.name, head.param)
                    };
                    let detail = format!("{} 第 {} 行", sig, line_idx + 1);
                    let kind = if head.class.is_empty() { 12 } else { 6 };
                    push_item(&mut items, &mut seen, &label, kind, &detail, "", 1);
                }
            }
        }

        for name in collect_variables(&doc.text) {
            if prefix.is_empty() || name.starts_with(&prefix) {
                push_item(&mut items, &mut seen, &name, 6, "变量", "", 3);
            }
        }

        json!(items)
    }

    fn hover(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return Value::Null;
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((start, end, token)) = token_bounds(line, char_idx) else {
            return Value::Null;
        };
        let qualified = qualified_token(line, start, &token);
        let text = self
            .symbol_doc(doc, &qualified)
            .or_else(|| self.symbol_doc(doc, &token));
        let Some(text) = text else {
            return Value::Null;
        };
        json!({
            "contents": {"kind": "markdown", "value": text},
            "range": range(
                line_no,
                utf16_offset(line, start),
                line_no,
                utf16_offset(line, end)
            )
        })
    }

    fn definition(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return Value::Null;
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((start, _end, token)) = token_bounds(line, char_idx) else {
            return Value::Null;
        };
        let qualified = qualified_token(line, start, &token);
        let Some(found) = self
            .find_entry(doc, &qualified)
            .or_else(|| self.find_entry(doc, &token))
        else {
            return Value::Null;
        };
        let target_line = line_at(&doc.text, found).unwrap_or("");
        json!({
            "uri": params
                .get("textDocument")
                .and_then(|v| v.get("uri"))
                .cloned()
                .unwrap_or(Value::Null),
            "range": line_range(found, target_line)
        })
    }

    fn references(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return json!([]);
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((_start, _end, token)) = token_bounds(line, char_idx) else {
            return json!([]);
        };
        let token_chars: Vec<char> = token.chars().collect();
        if token_chars.is_empty() {
            return json!([]);
        }
        let mut out = Vec::new();
        for (line_idx, text_line) in doc.text.lines().enumerate() {
            let chars: Vec<char> = text_line.chars().collect();
            if chars.len() < token_chars.len() {
                continue;
            }
            for i in 0..=chars.len() - token_chars.len() {
                if chars[i..i + token_chars.len()] == token_chars[..] {
                    out.push(json!({
                        "uri": params
                            .get("textDocument")
                            .and_then(|v| v.get("uri"))
                            .cloned()
                            .unwrap_or(Value::Null),
                        "range": range(
                            line_idx,
                            utf16_offset(text_line, i),
                            line_idx,
                            utf16_offset(text_line, i + token_chars.len())
                        )
                    }));
                }
            }
        }
        json!(out)
    }

    fn document_symbols(&self, params: &Value) -> Value {
        let Some((doc, _line_no, _char_idx)) = self.doc_position(params) else {
            return json!([]);
        };
        let mut out = Vec::new();
        for (line_idx, line) in doc.text.lines().enumerate() {
            let Some(head) = crate::syntax::parse_entry_head(line) else {
                continue;
            };
            let label = entry_display(&head);
            let kind = if !head.class.is_empty() {
                if head.category == "成员" {
                    8
                } else {
                    6
                }
            } else {
                12
            };
            let detail = if head.param.is_empty() {
                format!("[{}]", head.category)
            } else {
                format!("[{} {}]", head.category, head.param)
            };
            out.push(json!({
                "name": label,
                "detail": detail,
                "kind": kind,
                "range": line_range(line_idx, line),
                "selectionRange": line_range(line_idx, line)
            }));
        }
        json!(out)
    }

    /// 重命名前的检查：光标处必须是可重命名的标识符。
    fn prepare_rename(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return Value::Null;
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((start, end, token)) = token_bounds(line, char_idx) else {
            return Value::Null;
        };
        json!({
            "range": range(
                line_no,
                utf16_offset(line, start),
                line_no,
                utf16_offset(line, end)
            ),
            "placeholder": token
        })
    }

    /// 重命名当前文档内的同名标识符（按词边界匹配，不跨文件/库）。
    fn rename(&self, params: &Value) -> Value {
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return json!({"changes": {}});
        };
        let Some(new_name) = params.get("newName").and_then(Value::as_str) else {
            return json!({"changes": {}});
        };
        if !valid_identifier(new_name) {
            return json!({"changes": {}});
        }
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((_start, _end, token)) = token_bounds(line, char_idx) else {
            return json!({"changes": {}});
        };
        let token_chars: Vec<char> = token.chars().collect();
        let mut edits = Vec::new();
        for (line_idx, text_line) in doc.text.lines().enumerate() {
            for (start, end) in word_occurrences(text_line, &token_chars) {
                edits.push(json!({
                    "range": range(
                        line_idx,
                        utf16_offset(text_line, start),
                        line_idx,
                        utf16_offset(text_line, end)
                    ),
                    "newText": new_name
                }));
            }
        }
        let mut changes = serde_json::Map::new();
        changes.insert(uri.to_string(), Value::Array(edits));
        json!({"changes": changes})
    }

    /// 工作区符号：扫描所有已打开文档的词条（可带 query 过滤）。
    fn workspace_symbols(&self, params: &Value) -> Value {
        let query = params
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let mut out = Vec::new();
        for (uri, doc) in &self.docs {
            for (line_idx, line) in doc.text.lines().enumerate() {
                let Some(head) = crate::syntax::parse_entry_head(line) else {
                    continue;
                };
                let name = entry_display(&head);
                if !query.is_empty() && !name.to_lowercase().contains(&query) {
                    continue;
                }
                let kind = if !head.class.is_empty() {
                    if head.category == "成员" {
                        8
                    } else {
                        6
                    }
                } else {
                    12
                };
                let mut item = json!({
                    "name": name,
                    "kind": kind,
                    "location": {
                        "uri": uri,
                        "range": line_range(line_idx, line)
                    }
                });
                if !head.class.is_empty() {
                    item["containerName"] = json!(head.class);
                }
                out.push(item);
            }
        }
        json!(out)
    }

    /// 签名帮助：光标位于 `$...$` 内时显示本地词条或内置函数的参数规则。
    fn signature_help(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return Value::Null;
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((start, close)) = dollar_span(line, char_idx) else {
            return Value::Null;
        };
        let chars: Vec<char> = line.chars().collect();
        let inner: String = chars[start..char_idx.min(close)].iter().collect();
        let name = inner.split_whitespace().next().unwrap_or("");
        if name.is_empty() {
            return Value::Null;
        }

        let local = doc.text.lines().find_map(|text_line| {
            let head = crate::syntax::parse_entry_head(text_line)?;
            if entry_display(&head) == name || head.name == name {
                let label = if head.param.is_empty() {
                    format!("[{}]{}", head.category, head.name)
                } else {
                    format!("[{}]{} {}", head.category, head.name, head.param)
                };
                Some(label)
            } else {
                None
            }
        });
        let (label, documentation) = match local {
            Some(label) => (label, "当前词库中的本地词条".to_string()),
            None => match crate::funcs::list_funcs()
                .into_iter()
                .find(|(n, _)| n == name)
            {
                Some((_, rule)) if rule.is_empty() => {
                    (format!("${name}$"), "Nebula 内置函数".to_string())
                }
                Some((_, rule)) => (format!("${name} {rule}$"), "Nebula 内置函数".to_string()),
                None => return Value::Null,
            },
        };
        json!({
            "signatures": [{
                "label": label,
                "documentation": {"kind": "markdown", "value": documentation}
            }],
            "activeSignature": 0
        })
    }

    fn formatting(&self, params: &Value) -> Value {
        let Some((doc, _line_no, _char_idx)) = self.doc_position(params) else {
            return json!([]);
        };
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let path = uri_to_path(uri);
        let formatted = if path.to_ascii_lowercase().ends_with(".wn") {
            crate::format::format_web_dic(&doc.text)
        } else {
            crate::format::format_dic(&doc.text)
        };
        if formatted == doc.text {
            return json!([]);
        }
        let (end_line, end_char) = document_end(&doc.text);
        json!([{
            "range": range(0, 0, end_line, end_char),
            "newText": formatted
        }])
    }

    fn doc_position(&self, params: &Value) -> Option<(&Document, usize, usize)> {
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)?;
        let doc = self.docs.get(uri)?;
        let position = params.get("position")?;
        let line_no = position.get("line")?.as_u64()? as usize;
        let character = position.get("character")?.as_u64()? as usize;
        let line = line_at(&doc.text, line_no)?;
        let char_idx = utf16_to_char(line, character);
        Some((doc, line_no, char_idx))
    }

    fn find_entry(&self, doc: &Document, name: &str) -> Option<usize> {
        for (line_idx, line) in doc.text.lines().enumerate() {
            if let Some(head) = crate::syntax::parse_entry_head(line) {
                if entry_display(&head) == name || head.name == name {
                    return Some(line_idx);
                }
            }
        }
        None
    }

    fn symbol_doc(&self, doc: &Document, name: &str) -> Option<String> {
        for (line_idx, line) in doc.text.lines().enumerate() {
            let Some(head) = crate::syntax::parse_entry_head(line) else {
                continue;
            };
            if entry_display(&head) == name || head.name == name {
                let sig = if head.param.is_empty() {
                    format!("[{}]{}", head.category, head.name)
                } else {
                    format!("[{}]{} {}", head.category, head.name, head.param)
                };
                return Some(format!("**{sig}**\n\n定义于第 {} 行。", line_idx + 1));
            }
        }
        if let Some((rule, _)) = crate::funcs::list_funcs()
            .into_iter()
            .find(|(n, _)| n == name)
        {
            let display = format!("{}{}{}", "$", name, "$");
            return Some(format!(
                "**{display}**\n\nNebula 内置函数，参数规则：{rule}。"
            ));
        }
        keyword_help(name).map(|help| format!("**{name}**\n\n{help}"))
    }
}

fn initialize_result() -> Value {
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
            "documentFormattingProvider": true
        },
        "serverInfo": {"name": "nebula-lsp", "version": crate::VERSION}
    })
}

fn response(id: Option<Value>, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "result": result
    })
}

fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()}
    })
}

fn push_item(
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

fn keywords() -> Vec<(&'static str, &'static str, i32, &'static str)> {
    vec![
        ("如果:", "条件分支", 14, "条件分支：如果:条件"),
        ("否则如果:", "追加条件", 14, "追加条件：否则如果:条件"),
        ("否则", "否则分支", 14, "否则分支：否则"),
        ("匹配:", "模式匹配", 14, "模式匹配：匹配:表达式"),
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
        ("引入", "引入库", 14, "引入库：$引入 作者/库$"),
        ("函数", "函数词条", 14, "函数词条：[函数]名称"),
        (
            "JSON",
            "JSON 结构体",
            14,
            "JSON 结构体（无参数定义模块级常量；带参数按参数构建 JSON，用 `$名称 实参$` 调用）",
        ),
        (
            "公开JSON",
            "公开 JSON 结构体",
            14,
            "公开 JSON 结构体（跨库可用：其他库可直接 `$名称 实参$` / `$newJson 名称 实参$`）",
        ),
        ("类", "类方法", 14, "类方法：[函数:类名]方法"),
        ("返回", "返回结果", 14, "返回结果：$返回 值$"),
    ]
}

fn keyword_help(name: &str) -> Option<&'static str> {
    let key = name.trim_end_matches(':');
    keywords()
        .into_iter()
        .find(|(label, _, _, _)| label.trim_end_matches(':') == key)
        .map(|(_, _, _, help)| help)
}

fn entry_display(head: &crate::syntax::EntryHead) -> String {
    if head.class.is_empty() {
        head.name.clone()
    } else {
        format!("{}.{}", head.class, head.name)
    }
}

fn collect_variables(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let t = line.trim_start();
        for kw in ["let ", "var ", "const "] {
            if let Some(rest) = t.strip_prefix(kw) {
                let name = rest.split([':', ' ', '=']).next().unwrap_or("").trim();
                if !name.is_empty() && name.chars().all(is_word_char) {
                    out.insert(name.to_string());
                }
            }
        }
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '%' {
                if let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '%') {
                    let token: String = chars[i + 1..end].iter().collect();
                    if !token.is_empty() && token.chars().all(is_word_char) {
                        out.insert(token);
                    }
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 可作为新标识符的文本：不能为空、不能以数字开头、只含字母/数字/下划线（含中文）。
fn valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if !c.is_numeric() && is_word_char(c) => chars.all(is_word_char),
        _ => false,
    }
}

/// 在单行里按词边界查找 token 的所有出现位置（字符下标）。
fn word_occurrences(line: &str, token: &[char]) -> Vec<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    if token.is_empty() || chars.len() < token.len() {
        return out;
    }
    let mut i = 0;
    while i + token.len() <= chars.len() {
        let boundary_start = i == 0 || !is_word_char(chars[i - 1]);
        let boundary_end = i + token.len() == chars.len() || !is_word_char(chars[i + token.len()]);
        if boundary_start && boundary_end && chars[i..i + token.len()] == *token {
            out.push((i, i + token.len()));
            i += token.len();
        } else {
            i += 1;
        }
    }
    out
}

/// 光标所在的 `$...$` 区间：返回 `$` 之后的起点与结束 `$` 的下标。
fn dollar_span(line: &str, char_idx: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let i = char_idx.min(chars.len());
    let open = (0..i).rev().find(|&j| chars[j] == '$')?;
    let close = (i..chars.len()).find(|&j| chars[j] == '$')?;
    if close <= open + 1 {
        return None;
    }
    Some((open + 1, close))
}

fn word_prefix(line: &str, char_idx: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    let i = char_idx.min(chars.len());
    let mut start = i;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    chars[start..i].iter().collect()
}

fn token_bounds(line: &str, char_idx: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut i = char_idx.min(chars.len());
    if i == chars.len() {
        i -= 1;
    }
    if !is_word_char(chars[i]) {
        if i > 0 && is_word_char(chars[i - 1]) {
            i -= 1;
        } else {
            return None;
        }
    }
    let mut start = i;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = i + 1;
    while end < chars.len() && is_word_char(chars[end]) {
        end += 1;
    }
    let token: String = chars[start..end].iter().collect();
    Some((start, end, token))
}

fn qualified_token(line: &str, start: usize, token: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    if start == 0 || chars[start - 1] != '.' {
        return token.to_string();
    }
    let mut i = start - 1;
    while i > 0 && is_word_char(chars[i - 1]) {
        i -= 1;
    }
    let class: String = chars[i..start - 1].iter().collect();
    if class.is_empty() {
        token.to_string()
    } else {
        format!("{class}.{token}")
    }
}

fn line_at(text: &str, line: usize) -> Option<&str> {
    text.lines().nth(line)
}

fn line_range(line: usize, text: &str) -> Value {
    range(line, 0, line, utf16_len(text))
}

fn range(start_line: usize, start_char: usize, end_line: usize, end_char: usize) -> Value {
    json!({
        "start": {"line": start_line, "character": start_char},
        "end": {"line": end_line, "character": end_char}
    })
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn utf16_offset(s: &str, char_idx: usize) -> usize {
    s.chars().take(char_idx).map(char::len_utf16).sum()
}

fn utf16_to_char(s: &str, units: usize) -> usize {
    let mut used = 0;
    for (i, c) in s.chars().enumerate() {
        let n = c.len_utf16();
        if used + n > units {
            return i;
        }
        used += n;
        if used == units {
            return i + 1;
        }
    }
    s.chars().count()
}

fn document_end(text: &str) -> (usize, usize) {
    let line = text.matches('\n').count();
    if text.ends_with('\n') {
        (line, 0)
    } else {
        let last = text.rsplit('\n').next().unwrap_or("");
        (line, utf16_len(last.trim_end_matches('\r')))
    }
}

fn uri_to_path(uri: &str) -> String {
    let raw = uri.strip_prefix("file://").unwrap_or(uri);
    let decoded = percent_decode(raw);
    #[cfg(windows)]
    {
        let bytes = decoded.as_bytes();
        if bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':' {
            return decoded[1..].to_string();
        }
    }
    decoded
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 从 stdin 读取 LSP 帧并循环处理，直到 exit 或 EOF。
pub fn run_stdio() -> Result<(), String> {
    crate::init();
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());
    let mut server = Server::new();
    loop {
        let Some(msg) = read_message(&mut input)? else {
            break;
        };
        for out in server.handle_json(msg) {
            write_message(&mut output, &out)?;
        }
        if server.exit {
            break;
        }
    }
    Ok(())
}

fn read_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("读取 LSP 头失败：{e}"))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().ok();
            }
        }
    }
    let len = content_length.ok_or_else(|| "LSP 消息缺少 Content-Length".to_string())?;
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .map_err(|e| format!("读取 LSP 正文失败：{e}"))?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| format!("LSP 正文不是合法 JSON：{e}"))
}

fn write_message<W: Write>(writer: &mut W, msg: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(msg).map_err(|e| format!("序列化 LSP 消息失败：{e}"))?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())
        .map_err(|e| format!("写 LSP 头失败：{e}"))?;
    writer
        .write_all(&body)
        .map_err(|e| format!("写 LSP 正文失败：{e}"))?;
    writer
        .flush()
        .map_err(|e| format!("刷新 LSP 输出失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_and_percent_decoding() {
        let p = uri_to_path("file:///tmp/a%20b.n");
        assert!(p.ends_with("a b.n"));
    }

    #[test]
    fn utf16_positions_handle_chinese() {
        assert_eq!(utf16_len("中文"), 2);
        assert_eq!(utf16_len("a中"), 2);
        assert_eq!(utf16_to_char("a中", 2), 2);
        assert_eq!(utf16_to_char("a中", 1), 1);
    }

    #[test]
    fn token_bounds_and_qualified_names() {
        let (s, e, t) = token_bounds("$工具.问候 1$", 5).unwrap();
        assert_eq!(t, "问候");
        assert_eq!(qualified_token("$工具.问候 1$", s, &t), "工具.问候");
        assert_eq!((s, e), (4, 6));
    }
}
