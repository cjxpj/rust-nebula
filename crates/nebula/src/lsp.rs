//! 最小 LSP 服务：stdio JSON-RPC、诊断、补全、悬停、定义、引用、文档符号与格式化。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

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
    /// 工作区根列表（`initialize` 的 rootPath / rootUri + workspaceFolders），用于解析引入库的位置。
    roots: Vec<PathBuf>,
    /// 工作区符号索引：按工作区根分别缓存（多根工作区互不覆盖、不反复扫描）。
    indexes: std::cell::RefCell<HashMap<PathBuf, crate::lsp_index::LspIndex>>,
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
            roots: Vec::new(),
            indexes: std::cell::RefCell::new(HashMap::new()),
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
            self.roots = workspace_roots(&params);
            crate::layout::set_extra_library_roots(&self.roots);
            return vec![response(id, initialize_result())];
        }
        if method == "workspace/didChangeWorkspaceFolders" {
            self.change_workspace_folders(&params);
            return Vec::new();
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
            "textDocument/codeAction" => vec![response(id, self.code_actions(&params))],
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
        self.refresh_index(uri, Some(text));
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
    fn refresh_index(&self, uri: &str, text: Option<&str>) {
        let path = PathBuf::from(uri_to_path(uri));
        let mut slot = self.indexes.borrow_mut();
        for index in slot.values_mut() {
            if crate::lsp_index::refresh_file(index, &path, text) {
                crate::lsp_index::save(index);
                break;
            }
        }
    }

    /// 处理 `workspace/didChangeWorkspaceFolders`：按增删更新根列表并重建额外库映射。
    fn change_workspace_folders(&mut self, params: &Value) {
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
        crate::layout::set_extra_library_roots(&self.roots);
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
        // 库根按被检测文件定位：从文件目录向上找最近的库根目录（pkg / cloud-pkg），
        // 把程序目录设为它的父目录。否则 `$引入 兄弟库` 会按 LSP 进程自身目录找库，
        // 对工作区里的库文件误报「库不存在」。
        if let Some(dir) = crate::layout::program_dir_for_path(Path::new(&path)) {
            crate::layout::set_program_dir(&dir.to_string_lossy());
        }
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
            // 引入库的诊断指向被引入文件，行列号与当前文档无关，不能发布或套修复。
            // 按路径比较而不是字符串：词库包（`main.n` 与同目录其它 .n 并包编译）的警告
            // 带的是 OS 绝对路径（反斜杠、真实大小写），URI 解出来的是 `/` 分隔的路径，
            // 直接比字符串会把本文件的所有诊断当成「别的文件」全丢掉。
            if !w.file.is_empty() && !same_file(Path::new(&w.file), Path::new(&path)) {
                continue;
            }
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
            let mut item = json!({
                "range": range(line_no, start, line_no, end),
                "severity": severity,
                "code": w.code,
                "source": "nebula",
                "message": w.text
            });
            // 警告文案里已经给出等价写法时附上机器可读的修复，供 codeAction 直接套用。
            if let Some(fix) = crate::fix::suggestion(&w) {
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
        for f in crate::lint::lint_text(text, web) {
            let line_no = f.line.saturating_sub(1);
            let line = line_at(text, line_no).unwrap_or("");
            let start = utf16_offset(line, f.column.saturating_sub(1));
            let end = utf16_len(line).max(start + 1);
            out.push(json!({
                "range": range(line_no, start, line_no, end),
                "severity": match f.severity {
                    crate::lint::Severity::Error => 1,
                    crate::lint::Severity::Warning => 2,
                },
                "code": f.code,
                "source": "nebula",
                "message": f.message
            }));
        }
        out
    }

    /// `textDocument/codeAction`：只返回带修复数据的诊断对应的快捷修复。
    fn code_actions(&self, params: &Value) -> Value {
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
                    "内置函数",
                    2,
                );
            }
        }

        for (line_idx, entry_line) in doc.text.lines().enumerate() {
            if let Some(head) = crate::syntax::parse_entry_head(entry_line) {
                let labels: Vec<String> = if head.class.is_empty() {
                    crate::syntax::entry_names(&head)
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

    fn hover(&self, params: &Value) -> Value {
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
            self.symbol_doc(doc, &qualified)
                .or_else(|| self.symbol_doc(doc, &token))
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

    fn definition(&self, params: &Value) -> Value {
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

    /// 从工作区索引里找定义；索引懒加载，磁盘缓存见 `lsp_index`。
    fn find_entry_in_index(&self, uri: &str, name: &str) -> Option<(String, usize, String)> {
        let from = PathBuf::from(uri_to_path(uri));
        let lib = crate::lsp_index::lib_root_from(from.parent().unwrap_or(&from));
        // 索引里的文件路径经过 canonicalize（Windows 带 `\\?\` 前缀），库根取同源形式。
        let lib = lib.canonicalize().unwrap_or(lib);
        self.ensure_index(&lib);
        self.touch_index_file(&from);
        let cache = self.indexes.borrow();
        let index = cache
            .values()
            .find(|idx| idx.libs.iter().any(|l| crate::lsp_index::same_path(l, &lib)))
            .or_else(|| cache.values().next())?;
        let entry = index.lookup(name, &lib)?;
        let text = std::fs::read_to_string(&entry.file).ok()?;
        let line_text = line_at(&text, entry.line).unwrap_or("").to_string();
        Some((file_uri(&entry.file), entry.line, line_text))
    }

    /// 增量校验：只检查当前文件，磁盘内容变了就替换该文件的条目，不做全量扫描。
    fn touch_index_file(&self, path: &Path) {
        let mut slot = self.indexes.borrow_mut();
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        for index in slot.values_mut() {
            let found = index
                .files
                .iter()
                .find(|f| crate::lsp_index::same_path(&f.path, &key))
                .map(|f| (f.path.clone(), f.mtime, f.size));
            let Some((stored, mtime, size)) = found else {
                continue;
            };
            if crate::lsp_index::file_matches(&stored, mtime, size) {
                return;
            }
            if crate::lsp_index::refresh_file(index, &key, None) {
                crate::lsp_index::save(index);
            }
            return;
        }
    }

    /// 当前库归属的工作区根：优先包含它且路径最深的根，其次任一 Nebula 项目根。
    fn root_for_lib(&self, lib: &Path) -> Option<PathBuf> {
        let mut best: Option<PathBuf> = None;
        for root in &self.roots {
            if crate::imports::is_within(root, lib)
                && best
                    .as_ref()
                    .map_or(true, |cur| root.as_os_str().len() > cur.as_os_str().len())
            {
                best = Some(root.clone());
            }
        }
        best.or_else(|| {
            self.roots
                .iter()
                .find(|r| crate::lsp_index::is_nebula_project(r))
                .cloned()
        })
        .or_else(|| self.roots.first().cloned())
    }

    /// 确保索引覆盖当前库：内存已有直接复用，内存没有才读缓存，
    /// 缓存不存在（或版本 / 库不符）时才从启动词库全量构建。
    /// 非 Nebula 项目不建索引，直接返回（跳转退回目录扫描）。
    fn ensure_index(&self, lib: &Path) {
        let Some(root) = self.root_for_lib(lib) else {
            return;
        };
        if !crate::lsp_index::is_nebula_project(&root) {
            return;
        }
        {
            let slot = self.indexes.borrow();
            if slot.values().any(|index| {
                crate::lsp_index::same_path(&index.root, &root)
                    && index
                        .libs
                        .iter()
                        .any(|l| crate::lsp_index::same_path(l, lib))
            }) {
                return;
            }
        }
        let from_cache = crate::lsp_index::load(&root, lib);
        let index = match from_cache {
            Some(index) => index,
            None => {
                let index = crate::lsp_index::build(&root, lib);
                crate::lsp_index::save(&index);
                index
            }
        };
        self.indexes.borrow_mut().insert(index.root.clone(), index);
    }

    fn references(&self, params: &Value) -> Value {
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
            crate::lsp_index::collect_dic_files(root, &mut files, 0);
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
            if entry_display(&head) == name || crate::syntax::entry_names(&head).contains(&name) {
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
        entry_line(&doc.text, name)
    }

    /// 在当前库（含子包）与被 `$引入` 的库里找词条定义。
    fn find_entry_in_imports(
        &self,
        uri: &str,
        text: &str,
        name: &str,
    ) -> Option<(String, usize, String)> {
        let from = PathBuf::from(uri_to_path(uri));
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for dir in self.search_dirs(&from, text) {
            let mut files = BTreeSet::new();
            crate::lsp_index::collect_dic_files(&dir, &mut files, 0);
            for file in files {
                if same_file(&file, &from) {
                    continue;
                }
                let key = file.canonicalize().unwrap_or_else(|_| file.clone());
                if !seen.insert(key) {
                    continue;
                }
                let Ok(target) = std::fs::read_to_string(&file) else {
                    continue;
                };
                if let Some(line_no) = entry_line(&target, name) {
                    let target_line = line_at(&target, line_no).unwrap_or("").to_string();
                    return Some((file_uri(&file), line_no, target_line));
                }
            }
        }
        None
    }

    /// 跳转候选目录：当前文件目录、所属库根、库根的父目录，以及文档里 `$引入` 的目标。
    fn search_dirs(&self, from: &Path, text: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Some(dir) = from.parent() else {
            return out;
        };
        push_unique_dir(&mut out, dir.to_path_buf());

        // 库根：从文件目录向上找最近的 nebula.ini。
        let mut lib = dir.to_path_buf();
        let mut cur = Some(dir);
        let mut depth = 0;
        while let Some(d) = cur {
            if d.join("nebula.ini").is_file() {
                lib = d.to_path_buf();
                break;
            }
            if self.is_root_boundary(d) {
                break;
            }
            cur = d.parent();
            depth += 1;
            if depth > 16 {
                break;
            }
        }
        push_unique_dir(&mut out, lib.clone());

        let mut pkg_bases = Vec::new();
        // 从文件目录向上找最近的 `pkg/`：`start/main.n` 之类的非库文件也能按库名解析引入。
        let mut cur = Some(dir);
        let mut depth = 0;
        while let Some(d) = cur {
            let pkg = d.join("pkg");
            if pkg.is_dir() {
                pkg_bases.push(pkg);
                break;
            }
            if self.is_root_boundary(d) {
                break;
            }
            cur = d.parent();
            depth += 1;
            if depth > 16 {
                break;
            }
        }
        for root in &self.roots {
            push_unique_dir(&mut pkg_bases, root.join("pkg"));
        }
        for raw in text.lines() {
            let Some((_alias, target)) = crate::syntax::parse_import_line(raw.trim()) else {
                continue;
            };
            if let Some(rest) = target.trim().strip_prefix("@/") {
                let rest = rest.trim_start_matches(['/', '\\']);
                if rest.is_empty() {
                    continue;
                }
                let dir_buf = dir.to_path_buf();
                for base in [&lib, &dir_buf] {
                    let path = base.join(rest);
                    if path.join("main.n").is_file() {
                        push_unique_dir(&mut out, path);
                        break;
                    }
                    if base.join(format!("{rest}.n")).is_file() {
                        push_unique_dir(&mut out, base.clone());
                        break;
                    }
                }
            } else if let Some(found) = resolve_import_dir(&target, &pkg_bases)
                .or_else(|| crate::lsp_index::resolve_extra_library_target(&target))
            {
                push_unique_dir(&mut out, found);
            }
        }
        out
    }

    /// 路径是否正好等于某个工作区根。
    fn is_root_boundary(&self, dir: &Path) -> bool {
        self.roots.iter().any(|r| same_file(r, dir))
    }

    /// 工作区索引里的词条说明（跨文件 / 跨库）。
    fn index_entry_doc(&self, uri: &str, name: &str) -> Option<String> {
        let (target_uri, line, _) = self.find_entry_in_index(uri, name)?;
        entry_doc_at(&target_uri, line)
    }

    /// 按 `$引入` 扫描到的词条说明（索引不可用时兜底）。
    fn import_entry_doc(&self, uri: &str, text: &str, name: &str) -> Option<String> {
        let (target_uri, line, _) = self.find_entry_in_imports(uri, text, name)?;
        entry_doc_at(&target_uri, line)
    }

    fn symbol_doc(&self, doc: &Document, name: &str) -> Option<String> {
        let lines: Vec<&str> = doc.text.lines().collect();
        for (line_idx, line) in lines.iter().enumerate() {
            let Some(head) = crate::syntax::parse_entry_head(line) else {
                continue;
            };
            if entry_display(&head) == name || crate::syntax::entry_names(&head).contains(&name) {
                let sig = if head.param.is_empty() {
                    format!("[{}]{}", head.category, head.name)
                } else {
                    format!("[{}]{} {}", head.category, head.name, head.param)
                };
                let mut text = format!("**{sig}**\n\n定义于第 {} 行。", line_idx + 1);
                // 词条头上方的用途注释显示在签名下方。
                if let Some(comment) = doc_comment_above(&lines, line_idx) {
                    text.push_str("\n\n");
                    text.push_str(&comment);
                }
                return Some(text);
            }
        }
        if let Some((rule, _)) = crate::funcs::list_funcs()
            .into_iter()
            .find(|(n, _)| n == name)
        {
            let display = format!("{}{}{}", "$", name, "$");
            let mut text = format!("**{display}**\n\n内置函数，参数规则：{rule}。");
            if let Some(hint) = builtin_doc_hint(name) {
                text.push_str("\n\n");
                text.push_str(&hint);
            }
            return Some(text);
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
            "documentFormattingProvider": true,
            "codeActionProvider": true,
            "workspace": {
                "workspaceFolders": {"supported": true, "changeNotifications": true}
            }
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
            "JSON 结构体（定义模块级常量；`键=?` 可缺省，`变量:@名称` 复制出可赋值实例）",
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

fn keyword_help(name: &str) -> Option<&'static str> {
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
fn builtin_doc_hint(name: &str) -> Option<String> {
    use std::sync::OnceLock;

    static INDEX: OnceLock<BTreeMap<String, Vec<crate::doccheck::DocRef>>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let dir = crate::layout::app_dir_path()
            .join("pkg")
            .join("管理面板")
            .join("文档")
            .join("函数");
        crate::doccheck::scan(&[dir])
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

fn entry_display(head: &crate::syntax::EntryHead) -> String {
    if head.class.is_empty() {
        head.name.clone()
    } else {
        format!("{}.{}", head.class, head.name)
    }
}

/// 词条定义所在行（0 起算）：先按 `类.名` 匹配，再按词条名匹配。
fn entry_line(text: &str, name: &str) -> Option<usize> {
    text.lines().enumerate().find_map(|(i, line)| {
        let head = crate::syntax::parse_entry_head(line)?;
        (entry_display(&head) == name || crate::syntax::entry_names(&head).contains(&name))
            .then_some(i)
    })
}

/// 读目标文件里的词条行，生成签名 + 定义行 + 上方注释的说明。
fn entry_doc_at(uri: &str, line_idx: usize) -> Option<String> {
    let text = std::fs::read_to_string(uri_to_path(uri)).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let head = crate::syntax::parse_entry_head(lines.get(line_idx)?)?;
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
fn doc_comment_above(lines: &[&str], entry: usize) -> Option<String> {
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

/// `initialize` 参数里的全部工作区根：rootPath / rootUri + workspaceFolders（去重保序）。
fn workspace_roots(params: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(path) = params.get("rootPath").and_then(Value::as_str) {
        if !path.trim().is_empty() {
            push_unique_root(&mut roots, PathBuf::from(path));
        }
    }
    if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
        if !uri.trim().is_empty() {
            push_unique_root(&mut roots, PathBuf::from(uri_to_path(uri)));
        }
    }
    if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
        for folder in folders {
            if let Some(uri) = folder.get("uri").and_then(Value::as_str) {
                if !uri.trim().is_empty() {
                    push_unique_root(&mut roots, PathBuf::from(uri_to_path(uri)));
                }
            }
        }
    }
    roots
}

/// 追加工作区根：按文本路径去重（Windows 下大小写不敏感）。
fn push_unique_root(out: &mut Vec<PathBuf>, root: PathBuf) {
    if root.as_os_str().is_empty() {
        return;
    }
    let same = |a: &Path, b: &Path| {
        if cfg!(windows) {
            a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
        } else {
            a == b
        }
    };
    if !out.iter().any(|existing| same(existing, &root)) {
        out.push(root);
    }
}

fn push_unique_dir(out: &mut Vec<PathBuf>, dir: PathBuf) {
    if dir.is_dir() && !out.iter().any(|d| d == &dir) {
        out.push(dir);
    }
}

/// `$引入 目标$` → 目录：只在 pkg 根下按库路径解析；地址（如 `github.com/作者/库`）再按末段库名试一次。
fn resolve_import_dir(target: &str, pkg_bases: &[PathBuf]) -> Option<PathBuf> {
    let target = target.trim();
    if target.is_empty() || target.starts_with('@') {
        return None;
    }
    let rel = target.replace('\\', "/");
    let rel = rel.trim_start_matches("./").trim_matches('/');
    if rel.is_empty() {
        return None;
    }
    let mut names = vec![rel.to_string()];
    if let Some(last) = rel.rsplit('/').next() {
        if !last.is_empty() && last != rel {
            names.push(last.to_string());
        }
    }
    for base in pkg_bases {
        for name in &names {
            let path = base.join(name);
            if path.is_dir() && path.join("main.n").is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// 本地路径 → `file://` URI（非 ASCII / 空格按 UTF-8 百分号编码）。
fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    // Windows canonicalize 会带 `\\?\` 前缀，不属于真实路径。
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let text = raw.replace('\\', "/");
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'/'
            | b':' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 变量静态类型预测：`names` 是识别到的变量名，`types` 只放能确定类型的变量。
#[derive(Default)]
struct VarTypes {
    names: HashSet<String>,
    types: HashMap<String, String>,
}

/// 静态预测当前文档里的变量类型。只做保守推断：赋值字面量、类型标注、函数参数、
/// 循环 / 错误绑定、已知返回类型；其余变量只登记名字，悬停时显示「任意」。
fn infer_variables(text: &str) -> VarTypes {
    let mut names: HashSet<String> = HashSet::new();
    let mut declared: HashMap<String, String> = HashMap::new();
    let mut values: Vec<(String, String)> = Vec::new();
    let mut returns: HashMap<String, String> = HashMap::new();

    // 函数头：参数类型 + 返回类型（供 `$函数$` 返回值推断）。
    for raw in text.lines() {
        let t = raw.trim();
        if !t.starts_with('[') {
            continue;
        }
        let (head_text, ret) = crate::syntax::split_return_annotation(t);
        let Some(head) = crate::syntax::parse_entry_head(&head_text) else {
            continue;
        };
        if !matches!(
            head.category.as_str(),
            "函数" | "公开函数" | "广播函数" | "静态函数" | "类型函数" | "公开类型函数"
        ) {
            continue;
        }
        if !head.class.is_empty() {
            // 类型函数里 `本值` 是正在构造的实例；实例方法里类名指向当前对象。
            if matches!(head.category.as_str(), "类型函数" | "公开类型函数") {
                names.insert("本值".to_string());
                merge_declared(&mut declared, "本值", &head.class);
            } else {
                names.insert(head.class.clone());
                merge_declared(&mut declared, &head.class, "面对象");
            }
        }
        let spec = crate::inputs::parse_param_spec(&head.param);
        for p in spec.names {
            names.insert(p.name.clone());
            if let Some(ty) = p.ty {
                merge_declared(&mut declared, &p.name, &ty);
            }
        }
        if let Some(rest) = spec.rest {
            names.insert(rest.name.clone());
            if let Some(ty) = rest.ty {
                merge_declared(&mut declared, &rest.name, &ty);
            }
        }
        if head.category != "广播函数" {
            if let Some(ret) = ret.filter(|r| !r.trim().is_empty()) {
                for alias in head.name.split('|') {
                    let alias = alias.trim();
                    if !alias.is_empty() {
                        returns.insert(alias.to_string(), ret.trim().to_string());
                    }
                }
            }
        }
    }

    // 正文：赋值、循环 / 遍历 / 错误绑定。
    let mut in_text = false;
    // 原样 JSON 块（`变量:{` / `变量:[`）：正文是 JSON 原文，不登记变量。
    let mut json_depth: Option<i32> = None;
    for raw in text.lines() {
        let t = raw.trim();
        if let Some(depth) = json_depth.as_mut() {
            if t.ends_with('{') || t.ends_with('[') {
                *depth += 1;
            }
            if matches!(t, "}" | "]" | "}," | "],") {
                *depth -= 1;
            }
            let closed = *depth <= 0;
            if closed {
                json_depth = None;
            }
            continue;
        }
        if toggle_text_box(t, &mut in_text) {
            continue;
        }
        if in_text || t.is_empty() || t.starts_with("//") || t.starts_with('[') {
            continue;
        }
        // 网页词库里的 CSS / JS 行：不当作词库赋值。
        if t.ends_with(';') || t.contains("://") {
            continue;
        }
        let body = t.strip_prefix("var ").unwrap_or(t);
        if let Some(rest) = body.strip_prefix("循环:") {
            let name = rest.split('=').next().unwrap_or("").trim();
            add_binding(&mut names, &mut declared, name, "整数");
            continue;
        }
        if let Some(rest) = body.strip_prefix("遍历:") {
            let head = rest.split('=').next().unwrap_or("");
            for seg in head.split(',') {
                add_binding(&mut names, &mut declared, seg.trim(), "任意");
            }
            continue;
        }
        if let Some(rest) = body.strip_prefix("try=") {
            let name = rest.split(':').next().unwrap_or("").trim();
            add_binding(&mut names, &mut declared, name, "错误");
            continue;
        }
        if let Some(rest) = body.strip_prefix("回滚") {
            let name = rest.trim_start().split(':').next().unwrap_or("").trim();
            add_binding(&mut names, &mut declared, name, "错误");
            continue;
        }
        let Some(a) = crate::syntax::lex_assign(t) else {
            continue;
        };
        // 网页词库里的 CSS 选择器行（`a:hover {`）：不当作词库赋值。
        if t.ends_with('{') && a.value.trim() != "{" {
            continue;
        }
        // 原样 JSON 块开启：`变量:{` / `变量:[`，正文直到配对的 `}` / `]`。
        if a.op == crate::syntax::AssignOp::Value
            && !a.key.contains('.')
            && !a.key.contains(',')
            && valid_identifier(a.key.trim())
            && matches!(a.value.trim(), "{" | "[")
        {
            let name = a.key.trim();
            let ty = if a.value.trim() == "{" { "对象" } else { "列表" };
            names.insert(name.to_string());
            merge_declared(&mut declared, name, ty);
            json_depth = Some(1);
            continue;
        }
        if is_reserved_var(&a.key) {
            continue;
        }
        // `[JSON]` 正文的字段声明不是变量赋值。
        if a.value.trim_start().starts_with('=') {
            continue;
        }
        let multi = a.key.contains(',');
        for key in a.key.split(',') {
            let key = key.trim();
            if !valid_identifier(key) {
                continue;
            }
            names.insert(key.to_string());
            if let Some(ty) = a.ty.as_deref() {
                merge_declared(&mut declared, key, ty);
                continue;
            }
            if multi {
                continue;
            }
            match a.op {
                crate::syntax::AssignOp::New => merge_declared(&mut declared, key, "面对象"),
                crate::syntax::AssignOp::RawText | crate::syntax::AssignOp::IncRawText => {
                    merge_declared(&mut declared, key, "文本");
                }
                crate::syntax::AssignOp::Value => {
                    values.push((key.to_string(), a.value.trim().to_string()));
                }
                _ => {}
            }
        }
    }

    // 固定点推断：`a:1` / `b:%a%` 这类链式引用需要多轮才能拿到类型。
    let annotated: HashSet<String> = declared.keys().cloned().collect();
    let mut resolved = declared;
    for _ in 0..8 {
        let mut changed = false;
        for (name, value) in &values {
            if annotated.contains(name) {
                continue;
            }
            let inferred = infer_value_type(value, &resolved, &returns);
            match resolved.get(name) {
                None => {
                    if let Some(ty) = inferred {
                        resolved.insert(name.clone(), ty);
                        changed = true;
                    }
                }
                Some(old) if old == "任意" => {}
                Some(old) => match inferred {
                    // 推断不出的赋值（未知来源）保留已知类型，不让一条未知赋值把类型降级。
                    None => {}
                    Some(ty) if &ty == old => {}
                    _ => {
                        resolved.insert(name.clone(), "任意".to_string());
                        changed = true;
                    }
                },
            }
        }
        if !changed {
            break;
        }
    }

    VarTypes {
        names,
        types: resolved,
    }
}

/// 合并类型标注：同名标注冲突时退化为「任意」，避免给出错误结论。
fn merge_declared(map: &mut HashMap<String, String>, name: &str, ty: &str) {
    let ty = ty.trim();
    if name.is_empty() || ty.is_empty() {
        return;
    }
    match map.get(name) {
        None => {
            map.insert(name.to_string(), ty.to_string());
        }
        Some(old) if old == ty => {}
        Some(_) => {
            map.insert(name.to_string(), "任意".to_string());
        }
    }
}

fn add_binding(
    names: &mut HashSet<String>,
    declared: &mut HashMap<String, String>,
    name: &str,
    ty: &str,
) {
    if valid_identifier(name) {
        names.insert(name.to_string());
        merge_declared(declared, name, ty);
    }
}

fn is_reserved_var(name: &str) -> bool {
    matches!(
        name,
        "如果" | "否则如果" | "匹配" | "条件循环" | "循环" | "遍历" | "finally"
    )
}

/// 单行文本框开关：返回 true 表示本行属于文本框（不参与类型预测）。
fn toggle_text_box(line: &str, in_text: &mut bool) -> bool {
    for quote in ["\"\"\"", "'''"] {
        let Some(rest) = line.strip_prefix(quote) else {
            continue;
        };
        if rest.ends_with(quote) && rest.len() >= quote.len() {
            return true;
        }
        *in_text = !*in_text;
        return true;
    }
    false
}

/// 从赋值右值预测类型；推断不出返回 None（最终显示「任意」）。
fn infer_value_type(
    expr: &str,
    known: &HashMap<String, String>,
    returns: &HashMap<String, String>,
) -> Option<String> {
    let e = expr.trim();
    if e.is_empty() || e == "?" {
        return None;
    }
    if let Some(inner) = e.strip_prefix('$').and_then(|s| s.strip_suffix('$')) {
        let head = inner.trim().split_whitespace().next().unwrap_or("");
        if head == "new" {
            return Some("面对象".to_string());
        }
        match head {
            "创建JSON" => return Some("对象".to_string()),
            "创建列表" => return Some("文本".to_string()),
            "创建函数" => return Some("函数".to_string()),
            "创建任务" | "创建定时任务" => return Some("任务".to_string()),
            "创建错误" => return Some("错误".to_string()),
            _ => {}
        }
        if let Some((recv, method)) = head.split_once('.') {
            let recv_ty = known.get(recv)?;
            let ty = match (recv_ty.as_str(), method) {
                ("文本", "长度") => "整数",
                ("列表", "数量") => "整数",
                ("对象", "键列表") => "列表",
                ("文本" | "字节", "转PNG" | "转JPG" | "转JPEG" | "转ICO") => "字节",
                ("文本", "大写" | "小写" | "取") => "文本",
                _ => return None,
            };
            return Some(ty.to_string());
        }
        return returns.get(head).cloned();
    }
    if e == "true" || e == "false" {
        return Some("布尔".to_string());
    }
    if is_integer_literal(e) {
        return Some("整数".to_string());
    }
    if is_float_literal(e) {
        return Some("浮点".to_string());
    }
    if (e.starts_with('"') && e.ends_with('"') && e.len() >= 2)
        || (e.starts_with('\'') && e.ends_with('\'') && e.len() >= 2)
    {
        return Some("文本".to_string());
    }
    if e.starts_with("new ") {
        return Some("面对象".to_string());
    }
    if let Some(inner) = e.strip_prefix('%').and_then(|s| s.strip_suffix('%')) {
        let mut name = inner.trim();
        if let Some(pos) = name.rfind('@') {
            name = &name[pos + 1..];
        }
        name = name.trim_start_matches('!').trim();
        let root = name.split('.').next().unwrap_or(name).trim();
        // `%变量.字段%` 的字段类型未知：不能把根变量的类型当成字段类型。
        if root.len() != name.len() {
            return None;
        }
        return known.get(root).cloned();
    }
    if e.starts_with('[') && e.ends_with(']') {
        return Some("列表".to_string());
    }
    if (e.starts_with('{') && e.ends_with('}')) || e.starts_with('@') {
        return Some("对象".to_string());
    }
    // 动态语言里裸值默认按文本存：`a:abc` 就是文本。
    Some("文本".to_string())
}

fn is_integer_literal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

fn is_float_literal(s: &str) -> bool {
    (s.contains('.') || s.contains('e') || s.contains('E')) && s.parse::<f64>().is_ok()
}

/// 光标是否明确落在变量位置：`%变量%`、赋值目标、`$变量.方法$` 的接收者。
fn is_variable_position(
    line: &str,
    start: usize,
    end: usize,
    token: &str,
    vars: &VarTypes,
) -> bool {
    let chars: Vec<char> = line.chars().collect();
    if let Some((open, close)) = percent_span_at(&chars, start) {
        let inner: String = chars[open + 1..close].iter().collect();
        if percent_root(&inner) == token {
            return true;
        }
    }
    if is_assign_target(&chars, start, end, token) {
        return true;
    }
    if chars.get(end) == Some(&'.') && vars.names.contains(token) {
        let before: String = chars[..start].iter().collect();
        if before.trim_end().ends_with('$') {
            return true;
        }
    }
    false
}

fn variable_doc(vars: &VarTypes, name: &str) -> String {
    let ty = vars.types.get(name).map(String::as_str).unwrap_or("任意");
    format!("**变量 `{name}`**\n\n类型：{ty}")
}

/// 成对的 `%...%` 区间（按出现顺序两两配对，避免把两个插值之间的文本当成变量）。
fn percent_span_at(chars: &[char], idx: usize) -> Option<(usize, usize)> {
    let mut open: Option<usize> = None;
    for (i, &c) in chars.iter().enumerate() {
        if c != '%' {
            continue;
        }
        match open {
            None => open = Some(i),
            Some(o) => {
                if idx > o && idx < i {
                    return Some((o, i));
                }
                open = None;
            }
        }
    }
    None
}

/// `%变量.键%` / `%TYPE@变量%` / `%!变量%` 归一化成根变量名。
fn percent_root(inner: &str) -> &str {
    let mut name = inner.trim();
    if let Some(pos) = name.rfind('@') {
        name = &name[pos + 1..];
    }
    name = name.trim_start_matches('!');
    name.split('.').next().unwrap_or(name).trim()
}

/// 赋值目标：`名:值` / `let 名=类型:值` 里的 `名`。
fn is_assign_target(chars: &[char], start: usize, end: usize, token: &str) -> bool {
    if is_reserved_var(token) {
        return false;
    }
    let mut j = end;
    while j < chars.len() && chars[j] == ' ' {
        j += 1;
    }
    if chars.get(j) != Some(&':') || matches!(chars.get(j + 1), Some(&':') | Some(&'=')) {
        return false;
    }
    let prefix: String = chars[..start].iter().collect();
    let p = prefix.trim();
    if p.is_empty() {
        return true;
    }
    ["let ", "var ", "const "].iter().any(|kw| {
        p.strip_prefix(kw)
            .map(|rest| {
                let rest = rest.trim();
                rest.ends_with('=') && rest.len() > 1
            })
            .unwrap_or(false)
    })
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

/// 在一段文本里找 `token` 的全词出现，追加到引用列表（按 uri + range 去重）。
/// 与 `token_bounds` 用同一套词字符规则，避免把「取令牌」匹配进「取令牌缓存」。
fn collect_reference_hits(
    out: &mut Vec<Value>,
    seen: &mut HashSet<String>,
    uri: &str,
    text: &str,
    token: &str,
) {
    let needle: Vec<char> = token.chars().collect();
    if needle.is_empty() {
        return;
    }
    for (line_idx, text_line) in text.lines().enumerate() {
        let chars: Vec<char> = text_line.chars().collect();
        if chars.len() < needle.len() {
            continue;
        }
        for i in 0..=chars.len() - needle.len() {
            if i > 0 && is_word_char(chars[i - 1]) {
                continue;
            }
            let end = i + needle.len();
            if end < chars.len() && is_word_char(chars[end]) {
                continue;
            }
            if chars[i..end] != needle[..] {
                continue;
            }
            let start_u = utf16_offset(text_line, i);
            let end_u = utf16_offset(text_line, end);
            if !seen.insert(format!("{uri}:{line_idx}:{start_u}:{end_u}")) {
                continue;
            }
            out.push(json!({
                "uri": uri,
                "range": range(line_idx, start_u, line_idx, end_u)
            }));
        }
    }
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

/// 请求范围（可缺省）是否覆盖诊断所在行。
fn range_hits(want: Option<&Value>, diag: &Value) -> bool {
    let Some(want) = want else { return true };
    let Some(line) = diag
        .get("range")
        .and_then(|r| r.get("start"))
        .and_then(|p| p.get("line"))
        .and_then(Value::as_u64)
    else {
        return false;
    };
    let edge = |k: &str| {
        want.get(k)
            .and_then(|p| p.get("line"))
            .and_then(Value::as_u64)
    };
    match (edge("start"), edge("end")) {
        (Some(a), Some(b)) => line >= a && line <= b,
        _ => true,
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

    #[test]
    fn references_span_workspace_files_and_respect_word_boundaries() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_references_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sub = dir.join("子库");
        std::fs::create_dir_all(&sub).unwrap();
        let a = dir.join("a.n");
        let b = sub.join("b.n");
        std::fs::write(&a, "\n[函数]目标\nA\n").unwrap();
        std::fs::write(&b, "\n$目标$\n$目标缓存$\n").unwrap();
        let uri_a = file_uri(&a);
        let mut server = Server::new();
        server.roots = vec![dir.clone()];
        server.handle_json(json!({
            "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": uri_a, "languageId": "nebula", "version": 1,
                "text": std::fs::read_to_string(&a).unwrap()
            }}
        }));
        let replies = server.handle_json(json!({
            "id": 7,
            "method": "textDocument/references",
            "params": {
                "textDocument": { "uri": uri_a },
                "position": { "line": 1, "character": 5 },
                "context": { "includeDeclaration": true }
            }
        }));
        let hits = replies[0]["result"].as_array().unwrap();
        let uris: Vec<&str> = hits.iter().map(|h| h["uri"].as_str().unwrap()).collect();
        assert!(uris.contains(&uri_a.as_str()), "当前文件的定义应命中：{hits:?}");
        assert!(
            uris.iter().any(|u| u.ends_with("b.n")),
            "跨文件的调用应命中：{hits:?}"
        );
        assert_eq!(hits.len(), 2, "目标缓存不是同一个词，不能算引用：{hits:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
