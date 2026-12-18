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
