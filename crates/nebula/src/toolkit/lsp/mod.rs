//! 最小 LSP 服务：stdio JSON-RPC、诊断、补全、悬停、定义、引用、文档符号与格式化。

pub(crate) mod index;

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
    indexes: std::cell::RefCell<HashMap<PathBuf, crate::toolkit::lsp::index::LspIndex>>,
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
            crate::base::paths::set_extra_library_roots(&self.roots);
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

}

mod handlers;
mod lookup;
mod protocol;
mod workspace;
mod vars;
mod rpc;
#[allow(unused_imports)]
use protocol::initialize_result;
#[allow(unused_imports)]
use protocol::response;
#[allow(unused_imports)]
use protocol::error;
#[allow(unused_imports)]
use protocol::push_item;
#[allow(unused_imports)]
use protocol::keywords;
#[allow(unused_imports)]
use protocol::keyword_help;
#[allow(unused_imports)]
use protocol::builtin_doc_hint;
#[allow(unused_imports)]
use protocol::method_doc_hover;
#[allow(unused_imports)]
use protocol::entry_display;
#[allow(unused_imports)]
use protocol::entry_line;
#[allow(unused_imports)]
use protocol::entry_doc_at;
#[allow(unused_imports)]
use protocol::doc_comment_above;
#[allow(unused_imports)]
use workspace::workspace_roots;
#[allow(unused_imports)]
use workspace::push_unique_root;
#[allow(unused_imports)]
use workspace::push_unique_dir;
#[allow(unused_imports)]
use workspace::resolve_import_dir;
#[allow(unused_imports)]
use workspace::same_file;
#[allow(unused_imports)]
use workspace::file_uri;
#[allow(unused_imports)]
use vars::VarTypes;
#[allow(unused_imports)]
use vars::infer_variables;
#[allow(unused_imports)]
use vars::merge_declared;
#[allow(unused_imports)]
use vars::add_binding;
#[allow(unused_imports)]
use vars::is_reserved_var;
#[allow(unused_imports)]
use vars::toggle_text_box;
#[allow(unused_imports)]
use vars::infer_value_type;
#[allow(unused_imports)]
use vars::is_integer_literal;
#[allow(unused_imports)]
use vars::is_float_literal;
#[allow(unused_imports)]
use vars::is_variable_position;
#[allow(unused_imports)]
use vars::variable_doc;
#[allow(unused_imports)]
use vars::percent_span_at;
#[allow(unused_imports)]
use vars::percent_root;
#[allow(unused_imports)]
use vars::is_assign_target;
#[allow(unused_imports)]
use vars::collect_variables;
#[allow(unused_imports)]
use vars::is_word_char;
#[allow(unused_imports)]
use vars::valid_identifier;
#[allow(unused_imports)]
use vars::word_occurrences;
#[allow(unused_imports)]
use vars::dollar_span;
#[allow(unused_imports)]
use vars::word_prefix;
#[allow(unused_imports)]
use vars::token_bounds;
#[allow(unused_imports)]
use vars::collect_reference_hits;
#[allow(unused_imports)]
use vars::qualified_token;
#[allow(unused_imports)]
use vars::range_hits;
#[allow(unused_imports)]
use vars::line_at;
#[allow(unused_imports)]
use vars::line_range;
#[allow(unused_imports)]
use vars::range;
#[allow(unused_imports)]
use vars::utf16_len;
#[allow(unused_imports)]
use vars::utf16_offset;
#[allow(unused_imports)]
use vars::utf16_to_char;
#[allow(unused_imports)]
use vars::document_end;
#[allow(unused_imports)]
use rpc::uri_to_path;
#[allow(unused_imports)]
use rpc::percent_decode;
#[allow(unused_imports)]
use rpc::hex;
pub use rpc::run_stdio;
#[allow(unused_imports)]
use rpc::read_message;
#[allow(unused_imports)]
use rpc::write_message;
#[cfg(test)]
mod tests;
