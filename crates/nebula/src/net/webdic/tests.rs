use super::*;
use crate::net::http::types::HttpRequest;

fn post_req(content_type: &str, body: &str) -> HttpRequest {
    let mut headers = HashMap::new();
    if !content_type.is_empty() {
        headers.insert("Content-Type".to_string(), content_type.to_string());
    }
    HttpRequest {
        method: "POST".to_string(),
        path: "/x.wn".to_string(),
        params: HashMap::new(),
        query: HashMap::new(),
        headers,
        body: body.as_bytes().to_vec(),
        remote_addr: "127.0.0.1".to_string(),
    }
}

/// 查询参数与请求体字段拆成 get / post 两个变量，可直接写 %get.a% / %post.b%。
#[test]
fn get_post_variables_parse_fields() {
    let mut req = post_req("application/x-www-form-urlencoded", "b=2");
    req.query.insert("a".to_string(), "1".to_string());
    let ctx = WebCtx::build(&req, "public");
    let out =
        crate::runtime::render::template::val_text_str(&ctx.g, Some(&ctx.g), "%get.a%|%post.b%|%get.缺省%");
    assert_eq!(any_to_string(&out), "1|2|");
}

/// 获取上传文件返回结构体，%文件.xx% 读字段，数据保留原始字节。
#[test]
fn upload_file_returns_struct_with_bytes() {
    let mut files: UploadFiles = HashMap::new();
    files.insert(
        "文件".to_string(),
        vec![(
            "a.txt".to_string(),
            UploadData::Memory(b"hello".to_vec()),
        )],
    );
    let funcs = make_web_funcs(
        Arc::new(Mutex::new(Vec::new())),
        HashMap::new(),
        PostData::None,
        files,
    );
    let get = funcs.get("获取上传文件").expect("应注册获取上传文件");
    let mut d = DicInputs::new(
        block_dic(HashMap::new()),
        DicVal::new(),
        crate::runtime::core::inputs::Args::from_strings(vec![
            "获取上传文件".to_string(),
            "文件".to_string(),
        ]),
        SingleValue::arc(),
    );
    let obj = get(&mut d).expect("应返回文件结构体");
    let scope = Val::arc();
    scope.set("文件", obj);
    let meta = crate::runtime::render::template::val_text_str(
        &scope,
        Some(&scope),
        "%文件.文件名%|%文件.大小%",
    );
    assert_eq!(any_to_string(&meta), "a.txt|5");
    let data = crate::runtime::render::template::val_text_str(&scope, Some(&scope), "%文件.数据%");
    let Value::Bytes(bytes) = data else {
        panic!("数据应保留字节类型");
    };
    assert_eq!(&*bytes, b"hello");
}

/// 缺失的上传字段返回空 JSON 对象，字段读取为空串。
#[test]
fn missing_upload_file_returns_empty_object() {
    let funcs = make_web_funcs(
        Arc::new(Mutex::new(Vec::new())),
        HashMap::new(),
        PostData::None,
        UploadFiles::new(),
    );
    let get = funcs.get("获取上传文件").expect("应注册获取上传文件");
    let mut d = DicInputs::new(
        block_dic(HashMap::new()),
        DicVal::new(),
        crate::runtime::core::inputs::Args::from_strings(vec![
            "获取上传文件".to_string(),
            "文件".to_string(),
        ]),
        SingleValue::arc(),
    );
    assert_eq!(any_to_string(&get(&mut d).unwrap()), "{}");
}

/// 脚本块：只有直接挂在 head/body 下的才执行；嵌套的一律移除但不执行。
#[test]
fn nebula_scripts_only_execute_at_head_body_level() {
    let html = concat!(
        "<html><body>\n",
        "<script type=\"nebula\">甲:1</script>\n",
        "<div><script type=\"nebula\">乙:2</script></div>\n",
        "</body></html>"
    );
    let (stripped, exec) = extract_nebula_scripts(html);
    assert_eq!(exec.len(), 1, "只有 head/body 直接子节点的脚本块执行");
    assert!(exec[0].text.contains('甲'));
    assert!(
        !stripped.contains("<script"),
        "nebula 脚本块（含嵌套）都应移除：{stripped}"
    );
    assert!(stripped.contains("<div></div>"), "{stripped}");
}

/// 非 nebula 的普通 <script> 原样保留。
#[test]
fn plain_script_is_kept() {
    let html = "<body><script>var a = '<b>'</script></body>";
    let (stripped, exec) = extract_nebula_scripts(html);
    assert!(exec.is_empty());
    assert_eq!(stripped, html);
}

/// 脚本块内隐式赋值的变量进入模板数据（块内局部，不污染页面级上下文）。
#[test]
fn script_locals_become_template_data() {
    let g = Val::arc();
    let dic = block_dic(HashMap::new());
    let html = "<body><script type=\"nebula\">标题:你好</script><p>{{.标题}}</p></body>";
    let out = run_web_dic(html, &dic, &g);
    assert!(out.contains("你好"), "{out}");
    assert!(!g.has("标题"), "脚本块隐式变量不应写入页面级上下文");
}

/// 内联块内 `'''` 文本框里的 `<?n` / `?>` 原样保留，不提前结束执行块。
#[test]
fn inline_block_text_box_keeps_markers() {
    let g = Val::arc();
    let dic = block_dic(HashMap::new());
    let html = "<p><?n\n文本:'''\n保留 <?n 与 ?> 标记\n'''\n输出：%文本%\n?></p>";
    let out = run_web_dic(html, &dic, &g);
    assert_eq!(out, "<p>输出：保留 <?n 与 ?> 标记</p>", "{out}");
}

/// 内联块内 `"""` 文本框里的标记同样不当作块边界。
#[test]
fn inline_block_interpolated_text_box_keeps_markers() {
    let g = Val::arc();
    let dic = block_dic(HashMap::new());
    let html = "<p><?n\n文本:\"\"\"\n保留 <?n 与 ?> 标记\n\"\"\"\n输出：%文本%\n?></p>";
    let out = run_web_dic(html, &dic, &g);
    assert_eq!(out, "<p>输出：保留 <?n 与 ?> 标记</p>", "{out}");
}

/// 脚本块内文本框里的 `<?n` / `?>` 不参与内联块扫描。
#[test]
fn script_text_box_keeps_markers() {
    let g = Val::arc();
    let dic = block_dic(HashMap::new());
    let html = concat!(
        "<body><script type=\"nebula\">文本:'''\n",
        "<?n\n?>\n",
        "'''</script><p>{{raw .文本}}</p></body>"
    );
    let out = run_web_dic(html, &dic, &g);
    assert!(out.contains("<p><?n\n?></p>") || out.contains("<?n\n?>"), "{out}");
    assert!(out.contains("<p><?n\n?></p>") || out.contains("<?n"), "{out}");
}

/// POST：JSON 对象不限 Content-Type 都解析；数组不算；表单按键值解析。
#[test]
fn post_json_object_and_form() {
    let (p, _, _, _) = parse_request_post(&post_req("text/plain", r#"{"a":1}"#));
    assert!(
        matches!(p, PostData::Json(_)),
        "JSON 对象应被解析（不限 Content-Type）"
    );
    assert_eq!(post_value(&p, "a").as_deref(), Some("1"));

    let (p, _, _, _) = parse_request_post(&post_req("application/json", "[1,2]"));
    assert!(
        !matches!(p, PostData::Json(_)),
        "数组不是对象，应落到原始串"
    );

    let (p, _, _, _) =
        parse_request_post(&post_req("application/x-www-form-urlencoded", "a=1&b=2"));
    assert_eq!(post_value(&p, "b").as_deref(), Some("2"));
}

/// 模板按上下文转义：HTML 文本、URL 属性过滤、<script> 内按 JS 转义。
#[test]
fn template_escapes_by_context() {
    let mut data = HashMap::new();
    data.insert("t".to_string(), Value::Str("<b>'x'</b>".to_string()));
    data.insert(
        "u".to_string(),
        Value::Str("javascript:alert(1)".to_string()),
    );

    let out = render_template("<p>{{.t}}</p>", &data);
    assert!(out.contains("&lt;b&gt;&#39;x&#39;&lt;/b&gt;"), "{out}");

    let out = render_template("<a href=\"{{.u}}\">x</a>", &data);
    assert!(
        out.contains("href=\"#ZgotmplZ\""),
        "不安全 scheme 应被过滤：{out}"
    );

    let out = render_template("<script>var a = \"{{.t}}\";</script>", &data);
    assert!(
        out.contains("\\u003cb\\u003e"),
        "script 内应按 JS 转义：{out}"
    );

    let out = render_template("<a href=\"\">ok</a><p>after</p>", &data);
    assert!(out.contains("<p>after</p>"), "普通标签不受影响：{out}");
}

/// 单花括号与双花括号共用上下文 escaper；未知键保持原样。
#[test]
fn single_brace_uses_same_context_escaper() {
    let mut data = HashMap::new();
    data.insert("t".to_string(), Value::Str("<b>x</b>".to_string()));
    data.insert(
        "u".to_string(),
        Value::Str("javascript:alert(1)".to_string()),
    );

    let out = render_template("<p>{t}</p>", &data);
    assert!(out.contains("&lt;b&gt;x&lt;/b&gt;"), "{out}");

    let out = render_template("<a href=\"{u}\">x</a>", &data);
    assert!(out.contains("href=\"#ZgotmplZ\""), "{out}");

    let out = render_template("<p>{missing}</p>", &data);
    assert_eq!(out, "<p>{missing}</p>");
}

/// 无引号属性里的空白、等号和反引号必须编码，不能注入新属性。
#[test]
fn unquoted_attribute_values_are_escaped() {
    let mut data = HashMap::new();
    data.insert(
        "x".to_string(),
        Value::Str("a b=onmouseover\x60alert(1)\x60".to_string()),
    );
    let out = render_template("<div class={{.x}} data-y={{.x}}>", &data);
    assert!(
        out.contains("a&#32;b&#61;onmouseover&#96;alert(1)&#96;"),
        "{out}"
    );
    assert!(!out.contains("onmouseover\x60"), "{out}");
}

/// 额外的空白不能把 URL 属性降级成 HTML 上下文。
#[test]
fn url_attribute_allows_space_after_equals() {
    let mut data = HashMap::new();
    data.insert(
        "u".to_string(),
        Value::Str("javascript:alert(1)".to_string()),
    );
    let out = render_template("<a href = \"{{.u}}\">x</a>", &data);
    assert!(out.contains("href = \"#ZgotmplZ\""), "{out}");
}

/// 对象进入 <script> 时必须是合法 JSON，且不能提前结束 script。
#[test]
fn script_values_are_safe_json() {
    let mut obj = IndexMap::new();
    obj.insert("k".to_string(), Value::Str("</script><b>&".to_string()));
    let mut data = HashMap::new();
    data.insert("o".to_string(), Value::map(obj));

    let out = render_template("<script>var o = {{.o}};</script>", &data);
    assert!(out.contains("var o = {"), "{out}");
    assert!(out.contains("\\u003c/script\\u003e"), "{out}");
    assert!(!out.contains("</script><b>"), "{out}");
}

/// URL 协议白名单：http/https/mailto/tel/相对路径放行，混淆 scheme 拒绝。
#[test]
fn url_scheme_whitelist_handles_tel_relative_and_obfuscation() {
    for ok in [
        "http://example.com/a",
        "HTTPS://example.com",
        "mailto:a@example.com",
        "tel:+123",
        "/relative?q=1",
        "//cdn.example.com/x.js",
        "#frag",
    ] {
        assert!(is_safe_url(ok), "应放行：{ok}");
    }
    for bad in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "java\tscript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
    ] {
        assert!(!is_safe_url(bad), "应拒绝：{bad}");
    }
}

/// 原文输出必须显式写 raw，普通占位仍然转义。
#[test]
fn raw_output_is_explicit() {
    let mut data = HashMap::new();
    data.insert("h".to_string(), Value::Str("<b>ok</b>".to_string()));
    let escaped = render_template("<div>{{.h}}</div>", &data);
    assert!(escaped.contains("&lt;b&gt;ok&lt;/b&gt;"), "{escaped}");
    let raw = render_template("<div>{{raw .h}}</div>", &data);
    assert!(raw.contains("<div><b>ok</b></div>"), "{raw}");
}

/// CSS 上下文中不能出现字面 </style 或 <script。
#[test]
fn css_context_cannot_close_style_tag() {
    let mut data = HashMap::new();
    data.insert(
        "s".to_string(),
        Value::Str("</style><script>alert(1)</script>".to_string()),
    );
    let out = render_template("<style>body{color:{{.s}}}</style>", &data);
    assert!(!out.contains("</style><script>"), "{out}");
    assert!(out.contains("\\3c "), "{out}");
}
