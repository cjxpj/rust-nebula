use serde_json::{json, Value};

const URI: &str = "file:///tmp/nebula_lsp_test.n";

fn open(server: &mut nebula::lsp::Server, text: &str) -> Value {
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": URI,
                "languageId": "nebula",
                "version": 1,
                "text": text
            }
        }
    }));
    assert_eq!(out.len(), 1, "didOpen 应发布一次诊断");
    out[0].clone()
}

fn request(server: &mut nebula::lsp::Server, method: &str, params: Value) -> Value {
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": method,
        "params": params
    }));
    assert_eq!(out.len(), 1, "{method} 应返回一条响应");
    out[0].clone()
}

fn position(line: u64, character: u64) -> Value {
    json!({"textDocument": {"uri": URI}, "position": {"line": line, "character": character}})
}

#[test]
fn initialize_reports_capabilities_and_exit() {
    let mut server = nebula::lsp::Server::new();
    let res = request(&mut server, "initialize", json!({}));
    let caps = &res["result"]["capabilities"];
    assert_eq!(caps["textDocumentSync"]["change"], 1);
    assert_eq!(caps["completionProvider"]["resolveProvider"], false);
    assert_eq!(caps["documentFormattingProvider"], true);
    assert_eq!(server.exit_requested(), false);
    let out = server.handle_json(json!({"jsonrpc": "2.0", "method": "exit"}));
    assert!(out.is_empty());
    assert!(server.exit_requested());
}

#[test]
fn did_open_publishes_diagnostics_for_bad_loop() {
    let mut server = nebula::lsp::Server::new();
    let note = open(&mut server, "\n[f]main\n循环:abc\n    X\n结束\n");
    assert_eq!(note["method"], "textDocument/publishDiagnostics");
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty(), "应至少给出一条诊断");
    assert_eq!(diagnostics[0]["severity"], 1);
    assert_eq!(diagnostics[0]["source"], "nebula");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("循环框缺少"),
        "实际诊断：{diagnostics:?}"
    );
}

#[test]
fn did_change_clears_previous_diagnostics() {
    let mut server = nebula::lsp::Server::new();
    open(&mut server, "\n[f]main\n循环:abc\n    X\n结束\n");
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": {"uri": URI, "version": 2},
            "contentChanges": [{"text": "\n[f]main\nX\n"}]
        }
    }));
    assert_eq!(out.len(), 1);
    let diagnostics = out[0]["params"]["diagnostics"].as_array().unwrap();
    assert!(diagnostics.is_empty(), "修复后诊断应清空：{diagnostics:?}");
}

#[test]
fn completion_offers_builtin_and_local_functions() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[函数]辅助 甲\n%甲%\n\n[f]main\n$计\n$辅\n";
    open(&mut server, text);

    let builtin = request(&mut server, "textDocument/completion", position(5, 2));
    let labels: Vec<&str> = builtin["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"计算"), "补全缺少内置函数：{labels:?}");

    let local = request(&mut server, "textDocument/completion", position(6, 2));
    let labels: Vec<&str> = local["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"辅助"), "补全缺少本地函数：{labels:?}");
}

#[test]
fn hover_has_builtin_and_local_docs() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[函数]辅助 甲\n%甲%\n\n[f]main\n$计算 1 + 1$\n$辅助 1$\n";
    open(&mut server, text);

    let builtin = request(&mut server, "textDocument/hover", position(5, 2));
    let value = builtin["result"]["contents"]["value"]
        .as_str()
        .unwrap_or("");
    assert!(value.contains("内置函数"), "内置悬停：{value}");

    let local = request(&mut server, "textDocument/hover", position(6, 2));
    let value = local["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(value.contains("定义于第 2 行"), "本地悬停：{value}");
}

#[test]
fn hover_predicts_variable_types() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[f]main\na:abc\nb:%a%\nlet 整数=声明:1\nc:$a.长度$\nd:%未知%\n循环:i=3\ne:%i%\n[函数]辅助 甲:文本\nf:%甲%\n";
    open(&mut server, text);

    let cases = [
        (2, 1, "文本"),
        (3, 3, "文本"),
        (4, 7, "整数"),
        (5, 3, "文本"),
        (6, 3, "任意"),
        (8, 3, "整数"),
        (10, 3, "文本"),
    ];
    for (line, ch, want) in cases {
        let res = request(&mut server, "textDocument/hover", position(line, ch));
        let value = res["result"]["contents"]["value"].as_str().unwrap_or("");
        assert!(
            value.contains(&format!("类型：{want}")),
            "第 {line} 行应预测 {want}，实际：{value}"
        );
    }
}

#[test]
fn hover_predicts_container_and_self_types() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[f]main\n选:{}\n列表:[]\n助手:new $类 1$\n保留:[]\n保留:%未知%\n块:{\n\"a\": 1\n}\n块列:[\n1\n]\n\n[函数:类]方法\n自:%自己%\n";
    open(&mut server, text);

    let cases = [
        (2, 0, "对象"),
        (3, 0, "列表"),
        (4, 0, "面对象"),
        (5, 0, "列表"),
        (7, 0, "对象"),
        (10, 0, "列表"),
        (15, 0, "面对象"),
        (15, 4, "面对象"),
    ];
    for (line, ch, want) in cases {
        let res = request(&mut server, "textDocument/hover", position(line, ch));
        let value = res["result"]["contents"]["value"].as_str().unwrap_or("");
        assert!(
            value.contains(&format!("类型：{want}")),
            "第 {line} 行应预测 {want}，实际：{value}"
        );
    }
}

#[test]
fn definition_and_references_resolve_local_function() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[f]main\n$辅助 1$\n$辅助 2$\n\n[函数]辅助 甲\n%甲%\n";
    open(&mut server, text);

    let def = request(&mut server, "textDocument/definition", position(2, 2));
    assert_eq!(def["result"]["range"]["start"]["line"], 5);

    let refs = request(&mut server, "textDocument/references", position(2, 2));
    let list = refs["result"].as_array().unwrap();
    assert_eq!(list.len(), 3, "应找到两处调用和一处定义：{refs:?}");
}

#[test]
fn document_symbols_list_entries() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[f]main\nX\n\n[函数]辅助 甲\n%甲%\n";
    open(&mut server, text);
    let res = request(&mut server, "textDocument/documentSymbol", position(1, 1));
    let names: Vec<&str> = res["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(names.contains(&"main"), "符号：{names:?}");
    assert!(names.contains(&"辅助"), "符号：{names:?}");
}

#[test]
fn rename_prepares_and_edits_word_boundaries() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[函数]辅助 甲\n%甲%\n\n[f]main\n$辅助 1$\n$辅助 2$\n";
    open(&mut server, text);

    let prep = request(&mut server, "textDocument/prepareRename", position(2, 1));
    assert_eq!(prep["result"]["placeholder"], "甲", "占位符：{prep:?}");

    let edit = request(
        &mut server,
        "textDocument/rename",
        json!({
            "textDocument": {"uri": URI},
            "position": {"line": 2, "character": 1},
            "newName": "乙"
        }),
    );
    let edits = edit["result"]["changes"][URI].as_array().unwrap();
    assert_eq!(edits.len(), 2, "应重命名定义与引用：{edit:?}");
    assert!(edits.iter().all(|e| e["newText"] == "乙"));

    let bad = request(
        &mut server,
        "textDocument/rename",
        json!({
            "textDocument": {"uri": URI},
            "position": {"line": 2, "character": 1},
            "newName": "1乙"
        }),
    );
    assert!(
        bad["result"]["changes"].as_object().map(|m| m.is_empty()).unwrap_or(true),
        "非法标识符不应产生编辑：{bad:?}"
    );
}

#[test]
fn workspace_symbols_scan_opened_documents() {
    let mut server = nebula::lsp::Server::new();
    open(&mut server, "\n[函数]辅助 甲\n%甲%\n");
    let other = "file:///tmp/nebula_lsp_other.n";
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": other,
                "languageId": "nebula",
                "version": 1,
                "text": "\n[函数:工具]问候 名字\n你好\n"
            }
        }
    }));
    assert_eq!(out.len(), 1);

    let res = request(&mut server, "workspace/symbol", json!({"query": "工"}));
    let names: Vec<&str> = res["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(
        names.contains(&"工具.问候"),
        "工作区符号：{names:?}"
    );
    assert!(!names.contains(&"辅助"), "query 应过滤无关符号：{names:?}");
    let container = res["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "工具.问候")
        .and_then(|s| s["containerName"].as_str())
        .unwrap_or("");
    assert_eq!(container, "工具");
}

#[test]
fn signature_help_shows_builtin_and_local_rules() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[函数]辅助 甲\n%甲%\n\n[f]main\n$计算 1 + 1$\n$辅助 1$\n";
    open(&mut server, text);

    let builtin = request(&mut server, "textDocument/signatureHelp", position(5, 4));
    let label = builtin["result"]["signatures"][0]["label"]
        .as_str()
        .unwrap_or("");
    assert!(label.contains("计算"), "内置签名：{builtin:?}");

    let local = request(&mut server, "textDocument/signatureHelp", position(6, 3));
    let label = local["result"]["signatures"][0]["label"]
        .as_str()
        .unwrap_or("");
    assert!(label.contains("辅助") && label.contains("甲"), "本地签名：{local:?}");
}

#[test]
fn formatting_returns_a_full_document_edit() {
    let mut server = nebula::lsp::Server::new();
    let text = "\n[函数]辅助 甲\n  输出\n";
    open(&mut server, text);
    let res = request(&mut server, "textDocument/formatting", position(0, 0));
    let edits = res["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1, "应返回一个编辑：{res:?}");
    assert_eq!(edits[0]["range"]["start"]["line"], 0);
    let new_text = edits[0]["newText"].as_str().unwrap();
    assert!(new_text.contains("    输出"), "格式化结果：{new_text:?}");
}
