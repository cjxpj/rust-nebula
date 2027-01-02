use serde_json::{json, Value};

const URI: &str = "file:///tmp/nebula_lsp_test.n";

/// 涉及工作区 / 程序目录全局状态的测试串行执行，避免并行互相覆盖。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn open(server: &mut nebula::toolkit::lsp::Server, text: &str) -> Value {
    open_at(server, URI, text)
}

fn open_at(server: &mut nebula::toolkit::lsp::Server, uri: &str, text: &str) -> Value {
    // 诊断 / 补全依赖内置函数表；测试进程先打开的文件也要稳定拿到完整符号。
    nebula::init();
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": uri,
                "languageId": "nebula",
                "version": 1,
                "text": text
            }
        }
    }));
    assert_eq!(out.len(), 1, "didOpen 应发布一次诊断");
    out[0].clone()
}

fn initialize(server: &mut nebula::toolkit::lsp::Server, root: &std::path::Path) -> Value {
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"rootPath": root.to_string_lossy()}
    }));
    assert_eq!(out.len(), 1, "initialize 应返回一条响应");
    out[0].clone()
}

fn file_url(path: &std::path::Path) -> String {
    format!("file:///{}", path.to_string_lossy().replace('\\', "/"))
}

/// 把 `file://` URI 还原成本地路径（解码百分号编码），用于比较跳转目标。
fn path_of_uri(uri: &str) -> std::path::PathBuf {
    let raw = uri.strip_prefix("file://").unwrap_or(uri);
    let bytes = raw.as_bytes();
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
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
    let text = String::from_utf8_lossy(&out).into_owned();
    #[cfg(windows)]
    {
        let text = text.strip_prefix('/').unwrap_or(&text);
        std::path::PathBuf::from(text.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(text)
    }
}

fn request(server: &mut nebula::toolkit::lsp::Server, method: &str, params: Value) -> Value {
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
    let mut server = nebula::toolkit::lsp::Server::new();
    let res = request(&mut server, "initialize", json!({}));
    let caps = &res["result"]["capabilities"];
    assert_eq!(caps["textDocumentSync"]["change"], 1);
    assert_eq!(caps["completionProvider"]["resolveProvider"], false);
    assert_eq!(caps["documentFormattingProvider"], true);
    assert_eq!(caps["codeActionProvider"], true);
    assert!(!server.exit_requested());
    let out = server.handle_json(json!({"jsonrpc": "2.0", "method": "exit"}));
    assert!(out.is_empty());
    assert!(server.exit_requested());
}

#[test]
fn did_open_publishes_diagnostics_for_bad_loop() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let note = open(&mut server, "\n[f]main\n循环:abc\n    X\n结尾\n");
    assert_eq!(note["method"], "textDocument/publishDiagnostics");
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty(), "应至少给出一条诊断");
    let error = diagnostics
        .iter()
        .find(|d| d["severity"] == json!(1) && d["code"] == json!("NEB0003"))
        .unwrap_or_else(|| panic!("应给出循环框错误：{diagnostics:?}"));
    assert_eq!(error["source"], "nebula");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or("")
            .contains("循环框缺少"),
        "实际诊断：{diagnostics:?}"
    );
}

#[test]
fn did_change_clears_previous_diagnostics() {
    let mut server = nebula::toolkit::lsp::Server::new();
    open(&mut server, "\n[f]main\n循环:abc\n    X\n结尾\n");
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
fn did_open_publishes_lint_rule_warnings() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let note = open(&mut server, "\n[f]main\ntry=错:\n    $计算 1 + 1$\n结尾\n");
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    let item = diagnostics
        .iter()
        .find(|d| d["code"] == json!("T3-010"))
        .unwrap_or_else(|| panic!("应推送 T3-010：{diagnostics:?}"));
    assert_eq!(item["severity"], 2);
    assert_eq!(item["range"]["start"]["line"], 2);
}

#[test]
fn completion_offers_builtin_and_local_functions() {
    let mut server = nebula::toolkit::lsp::Server::new();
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
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n// 计算并返回结果\n[函数]辅助 甲\n%甲%\n\n[f]main\n$计算 1 + 1$\n$辅助 1$\n";
    open(&mut server, text);

    let builtin = request(&mut server, "textDocument/hover", position(6, 2));
    let value = builtin["result"]["contents"]["value"]
        .as_str()
        .unwrap_or("");
    assert!(value.contains("[函数]计算"), "内置悬停：{value}");
    assert!(!value.contains("内置函数"), "内置悬停：{value}");
    assert!(!value.contains("参数规则"), "内置悬停不再展示元信息：{value}");

    let local = request(&mut server, "textDocument/hover", position(7, 2));
    let value = local["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(value.contains("定义于第 3 行"), "本地悬停：{value}");
    // 函数上方的用途注释显示在签名下方。
    let sig = value.find("[函数]辅助").unwrap_or(usize::MAX);
    let comment = value.find("计算并返回结果").unwrap_or(0);
    assert!(comment > sig, "注释应在签名下方：{value}");
}

#[test]
fn hover_builtin_title_uses_function_header_and_signature() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[f]main\n列:[]\n$JSON追加 %列% 1$\n";
    open(&mut server, text);

    let res = request(&mut server, "textDocument/hover", position(3, 2));
    let value = res["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(
        value.starts_with("**[函数]JSON追加 容器=任意 键=文本 值=任意? => JSON**"),
        "内置悬停标题：{value}"
    );
    assert!(!value.contains("参数规则"), "内置悬停不展示参数规则：{value}");
    assert!(!value.contains("可用性"), "内置悬停不展示默认可用性：{value}");
    assert!(!value.contains("能力需求"), "内置悬停不展示纯函数能力提示：{value}");
}

#[test]
fn hover_builtin_method_uses_panel_doc() {
    let _g = serial();
    let prev = nebula::base::paths::app_dir();
    let app = std::env::temp_dir().join(format!(
        "nebula_lsp_app_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let docs = app.join("pkg").join("管理面板").join("文档").join("函数");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("绘图与图片处理.md"),
        "| 函数名 | 可传参数 | 是否会报错 | 返回类型 | 详细介绍 |\n\
         | --- | --- | --- | --- | --- |\n\
         | `$创建画布$` | 高,宽 | 是 | 画布对象 | [查看](#画布) |\n\
         | `$a.获取$` | 格式（可选） | 是 | 字节 | [查看](#画布) |\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir_force(&app.to_string_lossy());
    let mut server = nebula::toolkit::lsp::Server::new();
    open(&mut server, "\n[f]main\n图:$创建画布 8 8$\n图:$图.获取 png$\n");
    let res = request(&mut server, "textDocument/hover", position(3, 5));
    nebula::base::paths::set_app_dir_force(&prev);
    let value = res["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(value.contains("[函数]获取 格式（可选） => 字节"), "方法悬停：{value}");
    assert!(value.contains("《绘图与图片处理.md》/ 画布"), "方法悬停：{value}");
    let _ = std::fs::remove_dir_all(&app);
}

#[test]
fn hover_predicts_variable_types() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[f]main\na:abc\nb:%a%\nlet 声明=数值:1\nc:$a.长度$\nd:%未知%\n循环:i=3\ne:%i%\n[函数]辅助 甲=文本\nf:%甲%\n";
    open(&mut server, text);

    let cases = [
        (2, 1, "文本"),
        (3, 3, "文本"),
        (4, 4, "数值"),
        (5, 3, "文本"),
        (6, 3, "任意"),
        (8, 3, "数值"),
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
fn hover_predicts_builtin_return_types() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[f]main\n数:$文本长度 你好$\n配:$字符切片 你好$\n锁:$创建锁$\n读:$读配置 cfg.yaml$\n";
    open(&mut server, text);

    let cases = [(2, "数值"), (3, "JSON"), (4, "对象"), (5, "文本|JSON")];
    for (line, want) in cases {
        let res = request(&mut server, "textDocument/hover", position(line, 0));
        let value = res["result"]["contents"]["value"].as_str().unwrap_or("");
        assert!(
            value.contains(&format!("类型：{want}")),
            "第 {line} 行应预测 {want}，实际：{value}"
        );
    }
}

#[test]
fn hover_predicts_container_and_self_types() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[f]main\n选:{}\n列表:[]\n助手:new $类 1$\n保留:[]\n保留:%未知%\n块:{\n\"a\": 1\n}\n块列:[\n1\n]\n\n[函数:类]方法\n自:%类%\n";
    open(&mut server, text);

    let cases = [
        (2, 0, "对象"),
        (3, 0, "列表"),
        (4, 0, "面对象"),
        (5, 0, "列表"),
        (7, 0, "对象"),
        (10, 0, "列表"),
        (15, 0, "面对象"),
        (15, 3, "面对象"),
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

/// `//@注册 目标 别名 名`：点击别名跳到紧邻函数定义。
#[test]
fn definition_jumps_to_registered_alias_target() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[函数:店铺]加价 值\n价格%值%\n\n//@注册 店铺 别名 涨价\n[函数]加价2 值\n新的%值%\n\n[f]main\n$涨价 5$\n";
    open(&mut server, text);

    // 点击调用行里的别名与注册行里的别名。
    let def = request(&mut server, "textDocument/definition", position(9, 1));
    assert_eq!(def["result"]["range"]["start"]["line"], 5, "{def:?}");
    let def = request(&mut server, "textDocument/definition", position(4, 15));
    assert_eq!(def["result"]["range"]["start"]["line"], 5, "{def:?}");
}

#[test]
fn definition_and_references_resolve_local_function() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[f]main\n$辅助 1$\n$辅助 2$\n\n[函数]辅助 甲\n%甲%\n";
    open(&mut server, text);

    let def = request(&mut server, "textDocument/definition", position(2, 2));
    assert_eq!(def["result"]["range"]["start"]["line"], 5);

    let refs = request(&mut server, "textDocument/references", position(2, 2));
    let list = refs["result"].as_array().unwrap();
    assert_eq!(list.len(), 3, "应找到两处调用和一处定义：{refs:?}");
}

/// 同库多文件：`//@注册 目标 别名 名` 的别名也能跨文件跳到函数定义。
#[test]
fn definition_jumps_to_registered_alias_in_same_library() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-register-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("nebula.ini"), "名称 = 演示库\n").unwrap();
    let main = root.join("main.n");
    let entry = root.join("入口.n");
    let main_text = "\n[f]main\n$问候 甲$\n";
    std::fs::write(&main, main_text).unwrap();
    std::fs::write(
        &entry,
        "\n//@注册 列表 别名 问候\n[函数]问候实现 名字\n你好 %名字%\n",
    )
    .unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let main_uri = file_url(&main);
    open_at(&mut server, &main_uri, main_text);

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 2}}),
    );
    assert_eq!(path_of_uri(res["result"]["uri"].as_str().unwrap_or("")), entry, "{res:?}");
    assert_eq!(res["result"]["range"]["start"]["line"], 2, "{res:?}");

    let _ = std::fs::remove_dir_all(&root);
}

/// Ctrl+点击自定义函数：同一库的其它文件也能跳（未写 `$引入` 时按库根扫描）。
#[test]
fn definition_jumps_to_function_in_same_library() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-same-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("nebula.ini"), "名称 = 演示库\n").unwrap();
    let main = root.join("main.n");
    let helper = root.join("工具.n");
    let main_text = "\n[f]main\n$问候 甲$\n";
    std::fs::write(&main, main_text).unwrap();
    std::fs::write(&helper, "\n[函数]问候 名字\n你好 %名字%\n").unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let main_uri = file_url(&main);
    open_at(&mut server, &main_uri, main_text);

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 2}}),
    );
    assert_eq!(
        path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
        helper,
        "应跳到同库文件：{res:?}"
    );
    assert_eq!(res["result"]["range"]["start"]["line"], 1);

    let _ = std::fs::remove_dir_all(&root);
}

/// 多根工作区：workspaceFolders 里的独立库目录按名称解析跨库 `$引入` 与跳转。
#[test]
fn multi_root_workspace_resolves_cross_library_imports() {
    let _g = serial();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!(
        "nebula-lsp-roots-{}-{stamp}",
        std::process::id()
    ));
    let root_a = base.join("主库");
    let root_b = base.join("依赖库");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    std::fs::write(root_a.join("nebula.ini"), "名称 = 主库\n").unwrap();
    std::fs::write(root_b.join("nebula.ini"), "名称 = 依赖库\n").unwrap();
    let main_a = root_a.join("main.n");
    let main_b = root_b.join("main.n");
    let text_a = "\n依赖库:$引入 依赖库$\n\n[f]main\n_:$依赖库.跨库值$\n";
    let text_b = "\n[公开函数]跨库值\n42\n";
    std::fs::write(&main_a, text_a).unwrap();
    std::fs::write(&main_b, text_b).unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    let out = server.handle_json(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "rootPath": root_a.to_string_lossy(),
            "workspaceFolders": [
                {"uri": file_url(&root_a), "name": "主库"},
                {"uri": file_url(&root_b), "name": "依赖库"}
            ]
        }
    }));
    let caps = &out[0]["result"]["capabilities"];
    assert_eq!(caps["workspace"]["workspaceFolders"]["supported"], true);

    let uri_a = file_url(&main_a);
    let note = open_at(&mut server, &uri_a, text_a);
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics
            .iter()
            .all(|d| d["severity"] != json!(1) && !d["message"].as_str().unwrap_or("").contains("库不存在")),
        "多根工作区跨库引入不应报错：{diagnostics:?}"
    );

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri_a}, "position": {"line": 4, "character": 8}}),
    );
    assert_eq!(
        path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
        main_b,
        "应跳到另一个工作目录里的库定义：{res:?}"
    );

    nebula::base::paths::set_extra_library_roots(&[]);
    let _ = std::fs::remove_dir_all(&base);
}

/// 多名称函数（`[函数]主名|别名`）：主名与别名都能 hover / Ctrl+点击。
#[test]
fn definition_and_hover_resolve_multi_name_function() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-multi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("nebula.ini"), "名称 = 演示库\n").unwrap();
    let main = root.join("main.n");
    let helper = root.join("状态.n");
    let main_text = "\n[f]main\n$连接取 键$\n$上下文取 键$\n";
    std::fs::write(&main, main_text).unwrap();
    std::fs::write(&helper, "\n[函数]连接取|上下文取|统计取 参数1\n%参数1%\n").unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let main_uri = file_url(&main);
    open_at(&mut server, &main_uri, main_text);

    for line in [2, 3] {
        let res = request(
            &mut server,
            "textDocument/definition",
            json!({"textDocument": {"uri": main_uri}, "position": {"line": line, "character": 2}}),
        );
        assert_eq!(
            path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
            helper,
            "第 {line} 行应跳到多名称函数定义：{res:?}"
        );
        assert_eq!(res["result"]["range"]["start"]["line"], 1);
    }

    let hover = request(
        &mut server,
        "textDocument/hover",
        json!({"textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 2}}),
    );
    let value = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(
        value.contains("定义于第 2 行"),
        "hover 应显示跨文件定义信息：{hover:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 跨库：`*:$引入 库B$` 后 Ctrl+点击能跳到 `pkg/库B/main.n`。
#[test]
fn definition_jumps_to_imported_library() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib_a = root.join("pkg").join("库A");
    let lib_b = root.join("pkg").join("库B");
    std::fs::create_dir_all(&lib_a).unwrap();
    std::fs::create_dir_all(&lib_b).unwrap();
    std::fs::write(lib_a.join("nebula.ini"), "名称 = 库A\n").unwrap();
    std::fs::write(lib_b.join("nebula.ini"), "名称 = 库B\n").unwrap();
    let main = lib_a.join("main.n");
    let target = lib_b.join("main.n");
    let main_text = "\n*:$引入 库B$\n\n[f]main\n$问候 甲$\n";
    std::fs::write(&main, main_text).unwrap();
    std::fs::write(&target, "\n[函数]问候 名字\n你好 %名字%\n").unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let main_uri = file_url(&main);
    open_at(&mut server, &main_uri, main_text);

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": main_uri}, "position": {"line": 4, "character": 2}}),
    );
    assert_eq!(
        path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
        target,
        "应跳到引入库：{res:?}"
    );
    assert_eq!(res["result"]["range"]["start"]["line"], 1);

    let _ = std::fs::remove_dir_all(&root);
}

/// 非库目录（如 `start/`）向上找 `pkg/`，按库名解析引入后跳转。
#[test]
fn definition_from_non_library_dir_finds_pkg_library() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let start = root.join("start");
    let lib = root.join("pkg").join("库B");
    std::fs::create_dir_all(&start).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 库B\n").unwrap();
    std::fs::write(lib.join("main.n"), "\n[函数]问候 名字\n你好 %名字%\n").unwrap();
    let main = start.join("main.n");
    let main_text = "\n*:$引入 库B$\n\n[f]main\n$问候 甲$\n";
    std::fs::write(&main, main_text).unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let main_uri = file_url(&main);
    open_at(&mut server, &main_uri, main_text);

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": main_uri}, "position": {"line": 4, "character": 2}}),
    );
    assert_eq!(
        path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
        lib.join("main.n"),
        "应跳到 pkg 下的库：{res:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 引入库里的警告行列号属于库文件，不能发布到当前文档或套成当前文档的快捷修复。
#[test]
fn diagnostics_ignore_warnings_from_imported_libraries() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = root.join("pkg").join("库C");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 库C\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[公开函数]坏\n体:{}\n体:$JSON设置文本 %体% cmd \"发送\"$\n",
    )
    .unwrap();
    let start = root.join("start");
    std::fs::create_dir_all(&start).unwrap();
    let main = start.join("main.n");
    let main_text = "$引入 库C$\n\n[f]main\n$坏$\n";
    std::fs::write(&main, main_text).unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let main_uri = file_url(&main);
    let note = open_at(&mut server, &main_uri, main_text);
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics.iter().all(|d| d["code"] != json!("NEB0093")),
        "库文件里的 NEB0093 不应出现在当前文档：{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().all(|d| d["data"].get("fix").is_none()),
        "当前文档没有对应警告，不应带快捷修复：{diagnostics:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 词库包里的 `main.n`（同目录还有其它 .n / nebula.ini）按包语义编译，警告带的是 OS
/// 绝对路径；URI 解出来是 `/` 分隔的路径，路径比较不能按字符串做，否则整个文件一条诊断都没有。
#[test]
fn diagnostics_keep_package_main_warnings() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-pkg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("nebula.ini"), "名称 = 包\n").unwrap();
    let main = root.join("main.n");
    let main_text = "\n[f]main\n%甲%\n";
    std::fs::write(&main, main_text).unwrap();
    std::fs::write(root.join("同包.n"), "\n[函数]辅助\n%乙%\n").unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    // 工作区根指向父目录：库目录本身不作为额外库根登记，才能验证「包内 main.n 仍检查未定义变量」。
    initialize(&mut server, root.parent().unwrap());
    let note = open_at(&mut server, &file_url(&main), main_text);
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics.iter().any(|d| {
            d["code"] == json!("NEB0015")
                && d["message"].as_str().unwrap_or("").contains("%甲%")
        }),
        "包内 main.n 自己的诊断不能被路径写法差异丢掉：{diagnostics:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 从启动词库开始索引，并写入 `.nebula/index.json` 缓存。
#[test]
fn index_builds_from_start_and_writes_cache() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = root.join("pkg").join("库B");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 库B\n").unwrap();
    std::fs::write(lib.join("main.n"), "\n[函数]问候 名字\n你好 %名字%\n").unwrap();
    let start = root.join("start.n");
    let start_text = "\n*:$引入 库B$\n\n[f]main\n$问候 甲$\n";
    std::fs::write(&start, start_text).unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let uri = file_url(&start);
    open_at(&mut server, &uri, start_text);

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri}, "position": {"line": 4, "character": 2}}),
    );
    assert_eq!(
        path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
        lib.join("main.n"),
        "应从启动词库的引入跳到库文件：{res:?}"
    );

    let cache = root.join(".nebula").join("index.json");
    assert!(cache.is_file(), "应生成索引缓存：{}", cache.display());
    let text = std::fs::read_to_string(&cache).unwrap();
    assert!(text.contains("问候"), "缓存应包含词条：{text}");

    // 第二次请求复用缓存，结果一致。
    let again = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri}, "position": {"line": 4, "character": 2}}),
    );
    assert_eq!(again["result"]["uri"], res["result"]["uri"]);

    // 保存库文件：didSave 只增量刷新这个文件，不重新从启动词库展开。
    let updated = "\n[函数]问候 名字\n你好 %名字%\n\n[函数]新增 参数1\n%参数1%\n";
    std::fs::write(lib.join("main.n"), updated).unwrap();
    let saved = server.handle_json(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didSave",
        "params": {
            "textDocument": {"uri": file_url(&lib.join("main.n"))},
            "text": updated
        }
    }));
    assert_eq!(saved.len(), 1, "didSave 应只发布一次诊断");
    let cache_text = std::fs::read_to_string(&cache).unwrap();
    assert!(
        cache_text.contains("新增"),
        "保存后缓存应包含新词条：{cache_text}"
    );

    // 原子写不应留下临时文件。
    let leftovers: Vec<String> = std::fs::read_dir(root.join(".nebula"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name != "index.json")
        .collect();
    assert!(leftovers.is_empty(), "缓存目录不应残留临时文件：{leftovers:?}");

    // 缓存仍在：新会话直接读缓存，不再从启动词库全量构建。
    let mut second = nebula::toolkit::lsp::Server::new();
    initialize(&mut second, &root);
    open_at(&mut second, &uri, start_text);
    let cached = request(
        &mut second,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri}, "position": {"line": 4, "character": 2}}),
    );
    assert_eq!(cached["result"]["uri"], res["result"]["uri"]);

    // 缓存删除后才全量重建，并重新写回缓存。
    std::fs::remove_file(&cache).unwrap();
    let mut third = nebula::toolkit::lsp::Server::new();
    initialize(&mut third, &root);
    open_at(&mut third, &uri, start_text);
    let rebuilt = request(
        &mut third,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri}, "position": {"line": 4, "character": 2}}),
    );
    assert_eq!(rebuilt["result"]["uri"], res["result"]["uri"]);
    assert!(cache.is_file(), "重建后应重新写出缓存");

    let _ = std::fs::remove_dir_all(&root);
}

/// 非 Nebula 项目（没有任何项目标记）不建索引，也不生成 `.nebula/`。
#[test]
fn non_nebula_workspace_skips_index_cache() {
    let _g = serial();
    let root = std::env::temp_dir().join(format!("nebula-lsp-plain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let helper = root.join("工具.n");
    std::fs::write(&helper, "\n[函数]辅助 甲\n%甲%\n").unwrap();
    let main = root.join("main.n");
    let main_text = "\n[f]main\n$辅助 1$\n";
    std::fs::write(&main, main_text).unwrap();

    let mut server = nebula::toolkit::lsp::Server::new();
    initialize(&mut server, &root);
    let uri = file_url(&main);
    open_at(&mut server, &uri, main_text);

    let res = request(
        &mut server,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri}, "position": {"line": 2, "character": 2}}),
    );
    assert_eq!(
        path_of_uri(res["result"]["uri"].as_str().unwrap_or("")),
        helper,
        "仍应能按目录扫描跳转：{res:?}"
    );
    assert!(
        !root.join(".nebula").exists(),
        "非 Nebula 项目不应生成 .nebula 目录"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn document_symbols_list_entries() {
    let mut server = nebula::toolkit::lsp::Server::new();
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
    let mut server = nebula::toolkit::lsp::Server::new();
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
    let mut server = nebula::toolkit::lsp::Server::new();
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
    let mut server = nebula::toolkit::lsp::Server::new();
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
    let mut server = nebula::toolkit::lsp::Server::new();
    let text = "\n[函数]辅助 甲\n  输出\n";
    open(&mut server, text);
    let res = request(&mut server, "textDocument/formatting", position(0, 0));
    let edits = res["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1, "应返回一个编辑：{res:?}");
    assert_eq!(edits[0]["range"]["start"]["line"], 0);
    let new_text = edits[0]["newText"].as_str().unwrap();
    assert!(new_text.contains("    输出"), "格式化结果：{new_text:?}");
}

/// 诊断文案里的改写建议要带机器可读的修复数据，供编辑器做快捷修复。
#[test]
fn diagnostics_carry_quick_fix_for_json_shortcut() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let note = open(&mut server, "\n[f]m\n体:{}\n体:$JSON设置文本 %体% cmd \"发送\"$\n");
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    let diag = diagnostics
        .iter()
        .find(|d| d["code"] == json!("NEB0093"))
        .unwrap_or_else(|| panic!("应有 NEB0093：{diagnostics:?}"));
    assert_eq!(
        diag["data"]["fix"]["newText"],
        json!("体.cmd::发送"),
        "修复文本：{diag:?}"
    );
    assert_eq!(diag["data"]["fix"]["range"]["start"]["line"], 3);
}

/// 循环起点 0 这类文案里带等价写法的警告也应带修复数据。
#[test]
fn diagnostics_carry_quick_fix_for_loop_zero_start() {
    let mut server = nebula::toolkit::lsp::Server::new();
    let note = open(&mut server, "\n[f]m\n循环:i=0~3\n结尾\n");
    let diagnostics = note["params"]["diagnostics"].as_array().unwrap();
    let diag = diagnostics
        .iter()
        .find(|d| d["code"] == json!("NEB0096"))
        .unwrap_or_else(|| panic!("应有 NEB0096：{diagnostics:?}"));
    assert_eq!(diag["data"]["fix"]["newText"], json!("循环:i=3"));
    assert_eq!(diag["data"]["fix"]["range"]["start"]["line"], 2);
}

/// `textDocument/codeAction` 把带修复数据的诊断变成可直接套用的快捷修复。
#[test]
fn code_action_offers_quick_fix_for_json_shortcut() {
    let mut server = nebula::toolkit::lsp::Server::new();
    open(&mut server, "\n[f]m\n体:{}\n体:$JSON设置文本 %体% cmd \"发送\"$\n");
    let res = request(
        &mut server,
        "textDocument/codeAction",
        json!({
            "textDocument": {"uri": URI},
            "range": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 0}},
            "context": {"diagnostics": []}
        }),
    );
    let actions = res["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1, "应给一条快捷修复：{actions:?}");
    assert_eq!(actions[0]["kind"], json!("quickfix"));
    assert!(
        actions[0]["title"].as_str().unwrap_or("").contains("体.cmd::发送"),
        "标题应带目标写法：{actions:?}"
    );
    let change = &actions[0]["edit"]["changes"][URI][0];
    assert_eq!(change["newText"], json!("体.cmd::发送"));
    assert_eq!(change["range"]["start"]["line"], 3);
}

/// 只改目标行：请求范围外的诊断不给快捷修复。
#[test]
fn code_action_is_limited_to_requested_line() {
    let mut server = nebula::toolkit::lsp::Server::new();
    open(&mut server, "\n[f]m\n体:{}\n体:$JSON设置文本 %体% cmd \"发送\"$\n");
    let res = request(
        &mut server,
        "textDocument/codeAction",
        json!({
            "textDocument": {"uri": URI},
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}},
            "context": {"diagnostics": []}
        }),
    );
    assert_eq!(res["result"], json!([]), "范围外不应给修复：{res:?}");
}
