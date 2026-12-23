use super::*;

#[test]
fn runtime_env_defaults_cover_minimal_process_set() {
    let items = process_env_items();
    assert!(
        items.iter().any(|(k, v)| k == "PATH" && !v.is_empty()),
        "PATH 必须有平台默认值：{items:?}"
    );
    if cfg!(windows) {
        assert!(
            items.iter().any(|(k, _)| k == "SystemRoot"),
            "Windows 必须注入 SystemRoot：{items:?}"
        );
    }
    assert!(!host_name().is_empty(), "主机名不能为空");
}

#[test]
fn runtime_env_comes_from_global_vars() {
    assert_eq!(runtime_key("path"), "PATH");
    assert_eq!(runtime_key("主机名"), "主机名");

    crate::runtime::core::value::set_global_var("主机名", Value::Str("面板机".to_string()));
    assert_eq!(runtime_env("主机名", ""), "面板机");
    assert_eq!(effective_runtime_env("主机名"), "面板机");

    crate::runtime::core::value::set_global_var("主机名", Value::Str(String::new()));
    assert_eq!(runtime_env("主机名", DEFAULT_HOST_NAME), DEFAULT_HOST_NAME);
}

#[test]
fn yaml_parses_nested_types_comments_and_sequences() {
    let root = parse_yaml(
        "# top\nserver:\n  port: 8080  # comment\n  debug: true\n  names: [a, \"b\"]\n",
    );
    let Node::Map(m) = &root else { panic!("root") };
    let Node::Map(server) = &m["server"] else {
        panic!("server")
    };
    assert_eq!(server["port"], Node::Int(8080));
    assert_eq!(server["debug"], Node::Bool(true));
    assert_eq!(
        server["names"],
        Node::Seq(vec![Node::Str("a".into()), Node::Str("b".into())])
    );
}

#[test]
fn yaml_block_sequence_of_maps_keeps_fields() {
    let root = parse_yaml(
        "servers:\n  - name: a\n    port: 8080\n    tags: [x, y]\n  - name: b\n    port: 8081\n",
    );
    let Node::Map(m) = &root else { panic!("root") };
    let Node::Seq(items) = &m["servers"] else {
        panic!("servers")
    };
    assert_eq!(items.len(), 2, "{items:?}");
    let Node::Map(first) = &items[0] else {
        panic!("first")
    };
    assert_eq!(first["name"], Node::Str("a".into()));
    assert_eq!(first["port"], Node::Int(8080));
    assert_eq!(
        first["tags"],
        Node::Seq(vec![Node::Str("x".into()), Node::Str("y".into())])
    );
    let Node::Map(second) = &items[1] else {
        panic!("second")
    };
    assert_eq!(second["name"], Node::Str("b".into()));
    assert_eq!(second["port"], Node::Int(8081));
}

#[test]
fn ini_text_supports_continuation_and_sectionless_keys() {
    let doc = ConfigDoc::from_text(
        ConfigKind::Ini,
        "\u{feff}名称 = QQ 官方机器人\n描述 = 第一行\n     第二行\n     第三行\n作者 = cjxpj\n\n[QQ]\n启用 = true\n",
    )
    .expect("ini 文本应能解析");
    assert_eq!(doc.effective_text("名称", ""), "QQ 官方机器人");
    assert_eq!(doc.effective_text("描述", ""), "第一行\n第二行\n第三行");
    assert_eq!(doc.effective_text("作者", ""), "cjxpj");
    assert_eq!(doc.effective_text("缺失", "默认"), "默认");
    assert_eq!(doc.effective_text("QQ.启用", ""), "true");
    assert!(kind_from_name("yaml").is_ok());
    assert!(kind_from_name("ini").is_ok());
    assert!(kind_from_name("json").is_err());
}

#[test]
fn schema_reports_type_and_required_errors_without_leaking_secrets() {
    let doc = ConfigDoc {
        path: PathBuf::from("config.yaml"),
        kind: ConfigKind::Yaml,
        raw: String::new(),
        root: parse_yaml("server:\n  port: nope\n  password: hunter2\n"),
    };
    let rules = serde_json::json!({
        "server.port": {"类型": "数值", "必填": true},
        "server.password": {"类型": "数值", "必填": true},
        "missing.key": {"类型": "字符串", "必填": true}
    });
    let issues = validate(&doc, &rules);
    assert_eq!(issues.len(), 3, "{issues:?}");
    assert!(issues
        .iter()
        .any(|i| i.path == "server.password" && i.actual == "***"));
    assert!(issues
        .iter()
        .any(|i| i.path == "missing.key" && i.actual == "缺失"));
}

#[test]
fn secret_file_must_stay_under_config_dir() {
    let base = std::env::temp_dir().join(format!("nebula_cfg_secret_{}", std::process::id()));
    let _ = fs::create_dir_all(&base);
    let cfg = base.join("config.yaml");
    assert!(resolve_secret("secret://file/../escape.txt", &cfg).is_err());
}

#[test]
fn oversized_config_and_secret_are_rejected() {
    let base = std::env::temp_dir().join(format!("nebula_cfg_big_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let cfg = base.join("config.yaml");
    let big = vec![b'a'; MAX_CONFIG_BYTES as usize + 1];
    fs::write(&cfg, &big).unwrap();
    let err = write_setting(&cfg, "a", "b").unwrap_err();
    assert!(err.contains("配置文件过大"), "{err}");
    assert_eq!(fs::metadata(&cfg).unwrap().len(), MAX_CONFIG_BYTES + 1);

    let secret = base.join("big.secret");
    fs::write(&secret, vec![b'x'; MAX_SECRET_BYTES as usize + 1]).unwrap();
    let err = resolve_secret("secret://file/big.secret", &cfg).unwrap_err();
    assert!(err.contains("secret 文件过大"), "{err}");
    let _ = fs::remove_dir_all(&base);
}
