use super::*;

impl Server {
    pub(super) fn did_open(&mut self, params: &Value) -> Vec<Value> {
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
        self.refresh_index(uri, Some(text));
        vec![self.publish(uri)]
    }

    pub(super) fn did_change(&mut self, params: &Value) -> Vec<Value> {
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

    pub(super) fn did_save(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        let text = params.get("text").and_then(Value::as_str);
        if let Some(text) = text {
            if let Some(doc) = self.docs.get_mut(uri) {
                doc.text = text.to_string();
            }
        }
        // 保存时只刷新这个文件的条目，不重新从启动词库展开整棵依赖树。
        self.refresh_index(uri, text);
        vec![self.publish(uri)]
    }

    /// 增量刷新索引中的单个文件；索引尚未构建时什么都不做。
    pub(super) fn refresh_index(&self, uri: &str, text: Option<&str>) {
        let path = PathBuf::from(uri_to_path(uri));
        let mut slot = self.indexes.borrow_mut();
        for index in slot.values_mut() {
            if crate::toolkit::lsp::index::refresh_file(index, &path, text) {
                crate::toolkit::lsp::index::save(index);
                break;
            }
        }
    }

    /// 处理 `workspace/didChangeWorkspaceFolders`：按增删更新根列表并重建额外库映射。
    pub(super) fn change_workspace_folders(&mut self, params: &Value) {
        let event = params.get("event").cloned().unwrap_or(Value::Null);
        if let Some(removed) = event.get("removed").and_then(Value::as_array) {
            for folder in removed {
                let Some(uri) = folder.get("uri").and_then(Value::as_str) else {
                    continue;
                };
                let path = PathBuf::from(uri_to_path(uri));
                self.roots.retain(|r| !same_file(r, &path));
            }
        }
        if let Some(added) = event.get("added").and_then(Value::as_array) {
            for folder in added {
                let Some(uri) = folder.get("uri").and_then(Value::as_str) else {
                    continue;
                };
                push_unique_root(&mut self.roots, PathBuf::from(uri_to_path(uri)));
            }
        }
        self.indexes.borrow_mut().clear();
        crate::base::paths::set_extra_library_roots(&self.roots);
    }

    pub(super) fn did_close(&mut self, params: &Value) -> Vec<Value> {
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

    pub(super) fn publish(&self, uri: &str) -> Value {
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

    pub(super) fn diagnostics(&self, uri: &str, doc: &Document) -> Vec<Value> {
        let text = &doc.text;
        if text.trim().is_empty() || text.len() > MAX_DIAGNOSTIC_BYTES {
            return Vec::new();
        }
        let path = uri_to_path(uri);
        // 库根按被检测文件定位：从文件目录向上找最近的库根目录（pkg / cloud-pkg），
        // 把程序目录设为它的父目录。否则 `$引入 兄弟库` 会按 LSP 进程自身目录找库，
        // 对工作区里的库文件误报「库不存在」。
        if let Some(dir) = crate::base::paths::program_dir_for_path(Path::new(&path)) {
            crate::base::paths::set_program_dir(&dir.to_string_lossy());
        }
        let warnings = match crate::runtime::dict::runner::check_dic(&path, text) {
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
            // 引入库的诊断指向被引入文件，行列号与当前文档无关，不能发布或套修复。
            // 按路径比较而不是字符串：词库包（`main.n` 与同目录其它 .n 并包编译）的警告
            // 带的是 OS 绝对路径（反斜杠、真实大小写），URI 解出来的是 `/` 分隔的路径，
            // 直接比字符串会把本文件的所有诊断当成「别的文件」全丢掉。
            if !w.file.is_empty() && !same_file(Path::new(&w.file), Path::new(&path)) {
                continue;
            }
            let line_no = (w.line.max(1) - 1) as usize;
            let line = line_at(text, line_no).unwrap_or("");
            let start_char = (w.column.max(1) - 1) as usize;
            let start = utf16_offset(line, start_char);
            let end = if w.length > 0 {
                utf16_offset(line, start_char + w.length as usize).max(start + 1)
            } else {
                utf16_len(line).max(start + 1)
            };
            let severity = if w.level == "error" {
                1
            } else if w.level == "warning" {
                2
            } else {
                3
            };
            let mut item = json!({
                "range": range(line_no, start, line_no, end),
                "severity": severity,
                "code": w.code,
                "source": "nebula",
                "message": w.text
            });
            // 警告文案里已经给出等价写法时附上机器可读的修复，供 codeAction 直接套用。
            if let Some(fix) = crate::toolkit::precompile::fix::suggestion(&w) {
                if let Some(idx) = line.find(&fix.old) {
                    let char_idx = line[..idx].chars().count();
                    let fix_start = utf16_offset(line, char_idx);
                    item["data"] = json!({
                        "fix": {
                            "range": range(line_no, fix_start, line_no, fix_start + utf16_len(&fix.old)),
                            "newText": fix.new
                        }
                    });
                }
            }
            out.push(item);
        }
        // lint 规则（T3-*）与编译诊断一起发布：单行 try、危险调用等才能边写边提示，
        // 而不是只有手动执行 `nebula lint` 才看得到。行号列号同样按当前文档算。
        let web = path.to_ascii_lowercase().ends_with(".wn");
        for f in crate::toolkit::precompile::lint::lint_text(text, web) {
            let line_no = f.line.saturating_sub(1);
            let line = line_at(text, line_no).unwrap_or("");
            let start_char = f.column.saturating_sub(1);
            let start = utf16_offset(line, start_char);
            let end = if f.length > 0 {
                utf16_offset(line, start_char + f.length).max(start + 1)
            } else {
                utf16_len(line).max(start + 1)
            };
            out.push(json!({
                "range": range(line_no, start, line_no, end),
                "severity": match f.severity {
                    crate::toolkit::precompile::lint::Severity::Error => 1,
                    crate::toolkit::precompile::lint::Severity::Warning => 2,
                },
                "code": f.code,
                "source": "nebula",
                "message": f.message
            }));
        }
        out
    }

    /// `textDocument/codeAction`：只返回带修复数据的诊断对应的快捷修复。
    pub(super) fn code_actions(&self, params: &Value) -> Value {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
        else {
            return json!([]);
        };
        let Some(doc) = self.docs.get(uri) else {
            return json!([]);
        };
        let want = params.get("range");
        let mut out = Vec::new();
        for diag in self.diagnostics(uri, doc) {
            let Some(fix) = diag.get("data").and_then(|v| v.get("fix")) else {
                continue;
            };
            if !range_hits(want, &diag) {
                continue;
            }
            let (Some(fix_range), Some(new_text)) = (fix.get("range"), fix.get("newText")) else {
                continue;
            };
            out.push(json!({
                "title": format!("改用 `{}`", new_text.as_str().unwrap_or("")),
                "kind": "quickfix",
                "isPreferred": true,
                "diagnostics": [diag.clone()],
                "edit": {"changes": { (uri): [{"range": fix_range, "newText": new_text}] }}
            }));
        }
        Value::Array(out)
    }

    pub(super) fn completion(&self, params: &Value) -> Value {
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

        for (name, rule) in crate::builtins::list_funcs() {
            let meta = crate::builtins::find_meta(&name);
            if meta
                .as_ref()
                .is_some_and(super::lookup::builtin_hidden_from_completion)
            {
                continue;
            }
            if prefix.is_empty() || name.starts_with(&prefix) {
                let detail = match &meta {
                    Some(meta) => super::lookup::builtin_completion_detail(meta, &rule),
                    None => format!("内置函数 · 参数 {rule}"),
                };
                let documentation = match &meta {
                    Some(meta) => {
                        let info = super::lookup::builtin_hover_meta(meta);
                        if info.is_empty() {
                            "内置函数".to_string()
                        } else {
                            info
                        }
                    }
                    None => "内置函数".to_string(),
                };
                push_item(
                    &mut items,
                    &mut seen,
                    &name,
                    3,
                    &detail,
                    &documentation,
                    2,
                );
            }
        }

        for (line_idx, entry_line) in doc.text.lines().enumerate() {
            if let Some(head) = crate::lang::syntax::parse_entry_head(entry_line) {
                let labels: Vec<String> = if head.class.is_empty() {
                    crate::lang::syntax::entry_names(&head)
                        .into_iter()
                        .map(str::to_string)
                        .collect()
                } else {
                    vec![entry_display(&head)]
                };
                let sig = if head.param.is_empty() {
                    format!("[{}]{}", head.category, head.name)
                } else {
                    format!("[{}]{} {}", head.category, head.name, head.param)
                };
                let detail = format!("{} 第 {} 行", sig, line_idx + 1);
                let kind = if head.class.is_empty() { 12 } else { 6 };
                for label in labels {
                    if prefix.is_empty() || label.starts_with(&prefix) {
                        push_item(&mut items, &mut seen, &label, kind, &detail, "", 1);
                    }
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

    pub(super) fn hover(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return Value::Null;
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((start, end, token)) = token_bounds(line, char_idx) else {
            return Value::Null;
        };
        let qualified = qualified_token(line, start, &token);
        let vars = infer_variables(&doc.text);
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = if is_variable_position(line, start, end, &token, &vars) {
            Some(variable_doc(&vars, &token))
        } else {
            self.symbol_doc(doc, &vars, &qualified)
                .or_else(|| self.symbol_doc(doc, &vars, &token))
                .or_else(|| self.index_entry_doc(uri, &qualified))
                .or_else(|| self.index_entry_doc(uri, &token))
                .or_else(|| self.import_entry_doc(uri, &doc.text, &qualified))
                .or_else(|| self.import_entry_doc(uri, &doc.text, &token))
                .or_else(|| {
                    vars.names
                        .contains(&token)
                        .then(|| variable_doc(&vars, &token))
                })
        };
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

    pub(super) fn definition(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return Value::Null;
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((start, _end, token)) = token_bounds(line, char_idx) else {
            return Value::Null;
        };
        let qualified = qualified_token(line, start, &token);
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(found) = self
            .find_entry(doc, &qualified)
            .or_else(|| self.find_entry(doc, &token))
        {
            let target_line = line_at(&doc.text, found).unwrap_or("");
            return json!({
                "uri": uri,
                "range": line_range(found, target_line)
            });
        }
        // 当前文件没有：走工作区索引（从启动词库沿 $引入 展开），再退回目录扫描。
        if let Some((target_uri, found, target_line)) = self
            .find_entry_in_index(uri, &qualified)
            .or_else(|| self.find_entry_in_index(uri, &token))
            .or_else(|| self.find_entry_in_imports(uri, &doc.text, &qualified))
            .or_else(|| self.find_entry_in_imports(uri, &doc.text, &token))
        {
            return json!({
                "uri": target_uri,
                "range": line_range(found, &target_line)
            });
        }
        Value::Null
    }

    pub(super) fn references(&self, params: &Value) -> Value {
        let Some((doc, line_no, char_idx)) = self.doc_position(params) else {
            return json!([]);
        };
        let line = line_at(&doc.text, line_no).unwrap_or("");
        let Some((_start, _end, token)) = token_bounds(line, char_idx) else {
            return json!([]);
        };
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        // 当前文档用内存文本，保证未保存的改动也算进来。
        collect_reference_hits(&mut out, &mut seen, uri, &doc.text, &token);
        // 工作区其它 .n / .wn 全量扫一遍：Ctrl+点击引用应当跨文件，而不是只看当前页。
        // 多根工作区按根展开并去重；总读取量设上限，避免大工作区把一次引用查询拖成全盘扫描。
        let mut budget = 16 * 1024 * 1024usize;
        let mut scanned: HashSet<PathBuf> = HashSet::new();
        for root in &self.roots {
            let mut files = BTreeSet::new();
            crate::toolkit::lsp::index::collect_dic_files(root, &mut files, 0);
            for path in files {
                if budget == 0 {
                    break;
                }
                // 仓库根的 dev/、pkg/、dist/ 是运行期副本（已 gitignore），
                // 源码在 cloud-pkg/ 与 assets/pkg/；扫进去会让同一处调用列三遍。
                if path
                    .strip_prefix(root)
                    .ok()
                    .and_then(|rel| rel.components().next())
                    .and_then(|c| c.as_os_str().to_str())
                    .is_some_and(|first| matches!(first, "dev" | "pkg" | "dist"))
                {
                    continue;
                }
                let key = path.canonicalize().unwrap_or_else(|_| path.clone());
                if !scanned.insert(key) {
                    continue;
                }
                let file_uri = file_uri(&path);
                if file_uri == uri {
                    continue;
                }
                let text = if let Some(open) = self.docs.get(&file_uri) {
                    open.text.clone()
                } else {
                    match std::fs::read_to_string(&path) {
                        Ok(text) if text.len() <= MAX_DIAGNOSTIC_BYTES => text,
                        _ => continue,
                    }
                };
                budget = budget.saturating_sub(text.len());
                collect_reference_hits(&mut out, &mut seen, &file_uri, &text, &token);
            }
        }
        json!(out)
    }

    pub(super) fn document_symbols(&self, params: &Value) -> Value {
        let Some((doc, _line_no, _char_idx)) = self.doc_position(params) else {
            return json!([]);
        };
        let mut out = Vec::new();
        for (line_idx, line) in doc.text.lines().enumerate() {
            let Some(head) = crate::lang::syntax::parse_entry_head(line) else {
                continue;
            };
            let label = entry_display(&head);
            let kind = if !head.class.is_empty() { 6 } else { 12 };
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
    pub(super) fn prepare_rename(&self, params: &Value) -> Value {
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
    pub(super) fn rename(&self, params: &Value) -> Value {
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
    pub(super) fn workspace_symbols(&self, params: &Value) -> Value {
        let query = params
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let mut out = Vec::new();
        for (uri, doc) in &self.docs {
            for (line_idx, line) in doc.text.lines().enumerate() {
                let Some(head) = crate::lang::syntax::parse_entry_head(line) else {
                    continue;
                };
                let name = entry_display(&head);
                if !query.is_empty() && !name.to_lowercase().contains(&query) {
                    continue;
                }
                let kind = if !head.class.is_empty() { 6 } else { 12 };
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
    pub(super) fn signature_help(&self, params: &Value) -> Value {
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
            let head = crate::lang::syntax::parse_entry_head(text_line)?;
            if entry_display(&head) == name || crate::lang::syntax::entry_names(&head).contains(&name) {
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
            None => match crate::builtins::list_funcs()
                .into_iter()
                .find(|(n, _)| n == name)
            {
                Some((_, rule)) if rule.is_empty() => {
                    (format!("${name}$"), "内置函数".to_string())
                }
                Some((_, rule)) => (format!("${name} {rule}$"), "内置函数".to_string()),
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

    pub(super) fn formatting(&self, params: &Value) -> Value {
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
            crate::toolkit::format::format_web_dic(&doc.text)
        } else {
            crate::toolkit::format::format_dic(&doc.text)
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

}
