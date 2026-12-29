use super::*;

#[test]
fn lex_assign_all_operators() {
    let cases = [
        ("a-:1", AssignOp::Dec, "a", "1"),
        ("a+:1", AssignOp::Inc, "a", "1"),
        ("a+::1", AssignOp::IncRawText, "a", "1"),
        ("a*:2", AssignOp::Mul, "a", "2"),
        ("a/:2", AssignOp::Div, "a", "2"),
        ("a::%b%", AssignOp::RawText, "a", "%b%"),
        ("a:%b%", AssignOp::Value, "a", "%b%"),
    ];
    for (src, op, key, value) in cases {
        let t = lex_assign(src).unwrap_or_else(|| panic!("未识别：{}", src));
        assert_eq!(t.op, op, "{}", src);
        assert_eq!(t.key, key, "{}", src);
        assert_eq!(t.value, value, "{}", src);
    }
}

#[test]
fn lex_assign_declarations() {
    assert_eq!(lex_assign("a:1").unwrap().decl, Decl::None);
    assert_eq!(lex_assign("let a:1").unwrap().decl, Decl::Let);
    assert_eq!(lex_assign("const a:1").unwrap().decl, Decl::Const);
    assert!(lex_assign("var a:1").is_none());
    assert!(lex_assign("var 名字:%值%").is_none());
    let d = lex_assign("let AT%n%:%号%").unwrap();
    assert_eq!(d.key, "AT%n%");
    assert_eq!(d.value, "%号%");
    assert_eq!(d.decl, Decl::Let);
    assert!(lex_assign("AT%n%:1").is_none());
    let l = lex_assign("let:1").unwrap();
    assert_eq!(l.decl, Decl::None);
    assert_eq!(l.key, "let");
}

#[test]
fn lex_assign_new_instance() {
    let a = lex_assign("a:new $玩家 张三$").unwrap();
    assert_eq!(a.op, AssignOp::New);
    assert_eq!(a.key, "a");
    assert_eq!(a.value, "$玩家 张三$");
    assert_eq!(new_ctor_open("a:new $玩家 张三$"), Some("a:new ".len()));
    let d = lex_assign("let 玩家对象:new $玩家$").unwrap();
    assert_eq!(d.op, AssignOp::New);
    assert_eq!(d.decl, Decl::Let);
    // 不是整段 `$...$` 时仍是普通赋值；`$new` 不再是构造语法。
    assert_eq!(lex_assign("a:new 玩家").unwrap().op, AssignOp::Value);
    assert_eq!(lex_assign("a:$new 玩家$").unwrap().op, AssignOp::Value);
    assert_eq!(new_ctor_open("a:$new 玩家$"), None);
}

#[test]
fn lex_assign_multi_value() {
    let a = lex_assign("a,b,c:$函数$").unwrap();
    assert_eq!(a.op, AssignOp::Value);
    assert_eq!(a.key, "a,b,c");
    assert_eq!(a.value, "$函数$");
    let d = lex_assign("let 甲,乙:$函数$").unwrap();
    assert_eq!(d.decl, Decl::Let);
    assert_eq!(d.key, "甲,乙");
    // 同值多赋：右值不是整段 $...$ 时每个变量都赋同一个值。
    let s = lex_assign("横,纵,宽,高:0").unwrap();
    assert_eq!(s.op, AssignOp::Value);
    assert_eq!(s.key, "横,纵,宽,高");
    assert_eq!(s.value, "0");
    assert_eq!(lex_assign("a,b:").unwrap().value, "");
    // 逗号后不是纯变量名的不算多值赋值，整行按普通文本处理。
    assert!(lex_assign("a, b:$函数$").is_none());
    assert!(lex_assign("a,b,$函数$").is_none());
    // 复合赋值不支持多值。
    assert!(lex_assign("a,b+:1").is_none());
    assert!(lex_assign("a,b::文本").is_none());
}

#[test]
fn lex_dot_assign_multi_value() {
    let a = lex_dot_assign(".甲,.乙:0").unwrap();
    assert_eq!(a.op, AssignOp::Value);
    assert_eq!(a.key, "甲,乙");
    assert_eq!(a.value, "0");
    let d = lex_dot_assign(".甲,.乙:$两值$").unwrap();
    assert_eq!(d.key, "甲,乙");
    let p = lex_assign("pub .甲,.乙:0").unwrap();
    assert!(p.lib_scope);
    assert_eq!(p.key, "甲,乙");
    // 每个变量名 ≤ 64 字节即可，多键合计长度不限制。
    let k1 = "甲".repeat(21);
    let k2 = "乙".repeat(21);
    assert!(lex_dot_assign(&format!(".{},{}:0", k1, k2)).is_some());
    assert!(lex_assign(&format!("{},{}:0", k1, k2)).is_some());
    // 单个变量名超过 64 字节时整行不解析。
    let long = "甲".repeat(22);
    assert!(lex_assign(&format!("{},{}:0", long, k2)).is_none());
    assert!(lex_dot_assign(&format!(".{}.{}:0", long, k2)).is_none());
    let a64 = "a".repeat(64);
    let a65 = "a".repeat(65);
    assert!(lex_assign(&format!("{}:0", a64)).is_some());
    assert!(lex_assign(&format!("{}:0", a65)).is_none());
    assert!(lex_assign(&format!("{},乙:0", a65)).is_none());
    // 逗号后不是纯变量名时不算多值赋值。
    assert!(lex_dot_assign(".甲, 乙:0").is_none());
    assert!(lex_dot_assign(".甲,乙+:1").is_none());
}

#[test]
fn lex_assign_comma_ok_type_assertion() {
    let a = lex_assign("原,ok=JSON:$db_读 panel opui$").unwrap();
    assert_eq!(a.op, AssignOp::Value);
    assert_eq!(a.key, "原,ok");
    assert_eq!(a.ty.as_deref(), Some("JSON"));
    assert_eq!(a.value, "$db_读 panel opui$");
    assert_eq!(a.decl, Decl::Let);
    assert!(lex_assign("a,b,c=数值:1").is_none());
    assert!(lex_assign("a, b=数值:1").is_none());
}

#[test]
fn split_if_init_separates_statement_and_condition() {
    let (init, cond) = split_if_init("原,ok=JSON:$db_读 panel opui$;%ok%").unwrap();
    assert_eq!(init, "原,ok=JSON:$db_读 panel opui$");
    assert_eq!(cond, "%ok%");
    let (init, cond) = split_if_init("x:$计算 a;b$;%x%==1").unwrap();
    assert_eq!(init, "x:$计算 a;b$");
    assert_eq!(cond, "%x%==1");
    assert!(split_if_init("%ok%").is_none());
    assert!(split_if_init("x:$函数$;").is_none());
    assert!(split_if_init("普通文本;%ok%").is_none());
}

#[test]
fn lex_assign_rejects_non_assignment() {
    assert!(lex_assign("普通文本").is_none());
    assert!(lex_assign("$调用 参数$").is_none());
    assert!(lex_assign("").is_none());
    let long = "a".repeat(super::assign::MAX_ASSIGN_KEY_BYTES + 1);
    assert!(lex_assign(&format!("{}:值", long)).is_none());
    let ok = "a".repeat(super::assign::MAX_ASSIGN_KEY_BYTES);
    assert!(lex_assign(&format!("{}:值", ok)).is_some());
}

#[test]
fn trigger_prefix_parses_space_params() {
    let (cat, class, param, name) = parse_trigger_prefix("[函数]演示 甲 乙:默认乙");
    assert_eq!(cat, "函数");
    assert_eq!(class, "");
    assert_eq!(param, "甲 乙:默认乙");
    assert_eq!(name, "演示");

    let (cat, _, param, name) = parse_trigger_prefix("[内部]事件(测试)");
    assert_eq!(cat, "内部");
    assert_eq!(param, "");
    assert_eq!(name, "事件(测试)");
}

#[test]
fn line_forms_are_classified() {
    assert_eq!(lex_line(""), LineForm::Blank);
    assert_eq!(lex_line("  // 注释"), LineForm::Comment);
    assert_eq!(lex_line("$引入 工具$"), LineForm::Import);
    assert_eq!(lex_line("$函数 参数$"), LineForm::Call);
    assert_eq!(
        lex_line(&format!("{MATCH_OPEN}1")),
        LineForm::BlockOpen(BlockKind::Match)
    );
    assert_eq!(lex_line(MATCH_CLOSE), LineForm::BlockClose(BlockKind::Match));
    assert_eq!(
        lex_line("a:1"),
        LineForm::Assign(lex_assign("a:1").unwrap())
    );
    assert!(matches!(lex_line("[函数]名"), LineForm::EntryHead(_)));
}

#[test]
fn head_line_covers_directives_imports_assignments_and_calls() {
    assert!(is_head_line("//@资源"));
    assert!(is_head_line("$引入 a$"));
    assert!(is_head_line("变量:$引入 a$"));
    assert!(!is_head_line("#引入=a"));
    assert!(is_head_line("a:1"));
    assert!(is_head_line("$执行词库 a$"));
    assert!(!is_head_line("// 普通注释"));
    assert!(!is_head_line("普通触发词"));
}

#[test]
fn first_line_decides_head_mode_for_blank_free_files() {
    assert!(first_head_like_line(&["$引入 a$".to_string()]));
    assert!(first_head_like_line(&["a:1".to_string()]));
    assert!(first_head_like_line(&[format!("{LOOP_OPEN}i=3")]));
    assert!(!first_head_like_line(&["触发词".to_string()]));
}

#[test]
fn tracker_keeps_blank_inside_plain_blocks() {
    let mut t = BlockTracker::new();
    t.feed(&format!("{MATCH_OPEN}1"));
    assert!(t.is_open());
    t.feed("甲");
    assert!(t.is_open());
    t.feed(MATCH_CLOSE);
    assert!(!t.is_open());
}

#[test]
fn tracker_handles_leaf_blocks() {
    let mut t = BlockTracker::new();
    t.feed("a:\"\"\"");
    assert!(t.is_open());
    t.feed("正文");
    assert!(t.is_open());
    t.feed("\"\"\"");
    assert!(!t.is_open());

    let mut t = BlockTracker::new();
    t.feed("a:{");
    assert!(t.is_open());
    t.feed("\"nested\": {");
    assert!(t.is_open());
    t.feed("}");
    assert!(t.is_open());
    t.feed("}");
    assert!(!t.is_open());
}

#[test]
fn tracker_covers_all_block_kinds() {
    // 匹配块用内部标记，单独测（其它仍是旧式 `xxx>` 管线标记）。
    {
        let mut t = BlockTracker::new();
        let open = format!("{MATCH_OPEN}1");
        t.feed(&open);
        assert!(t.is_open(), "未开启：{open:?}");
        t.feed("内容");
        assert!(t.is_open(), "内容不应关闭：{open:?}");
        t.feed(MATCH_CLOSE);
        assert!(!t.is_open(), "未关闭：{open:?}");
    }
    let cases: Vec<(String, &str)> = vec![
        ("a:{".to_string(), "}"),
        ("a:[".to_string(), "]"),
        ("a:>>>".to_string(), "<<<"),
        ("#:>>>".to_string(), "<<<"),
        ("a:\"\"\"".to_string(), "\"\"\""),
        ("a:'''".to_string(), "'''"),
        (format!("a:{FUNC_OPEN}触发"), FUNC_CLOSE),
        (format!("a:{TRY_OPEN}触发"), TRY_CLOSE),
    ];
    for (open, close) in cases {
        let mut t = BlockTracker::new();
        t.feed(&open);
        assert!(t.is_open(), "未开启：{}", open);
        t.feed("内容");
        assert!(t.is_open(), "内容不应关闭：{}", open);
        t.feed(close);
        assert!(!t.is_open(), "未关闭：{} / {}", open, close);
    }
    // 循环框默认按旧版显式块处理（正文不缩进，由闭合行结束）。
    for (open, close) in [
        (format!("{LOOP_OPEN}i=2"), LOOP_CLOSE),
        (format!("{FOREVER_OPEN}1==1"), LOOP_CLOSE),
        (format!("{EACH_OPEN}v=%a%"), EACH_CLOSE),
    ] {
        let mut t = BlockTracker::new();
        t.feed_with_next(&open, Some("内容"));
        assert!(t.is_open(), "未开启：{}", open);
        t.feed("内容");
        assert!(t.is_open(), "内容不应关闭：{}", open);
        t.feed_with_next(close, None);
        assert!(!t.is_open(), "未关闭：{} / {}", open, close);
    }
}

#[test]
fn blank_boundary_skips_block_internal_blanks() {
    let lines: Vec<String> = vec![
        format!("{MATCH_OPEN}1"),
        String::new(),
        "甲".to_string(),
        MATCH_CLOSE.to_string(),
        String::new(),
        "[f]main".to_string(),
    ];
    assert_eq!(first_blank_outside_block(&lines), Some(4));
}

#[test]
fn blank_boundary_ignores_block_comments() {
    let lines: Vec<String> = ["/*", "", "*/", "", "[f]main"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(first_blank_outside_block(&lines), Some(3));
}

#[test]
fn typed_multiline_anon_struct_expands_to_single_line() {
    let lines: Vec<String> = ["a=@{", "键=文本", "键2=任意", "键3=@[文本]", "}"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (out, issues) = expand_end_blocks(&lines, &[]);
    assert!(issues.is_empty(), "issues: {issues:?}");
    assert_eq!(out[0], "a=@{键:文本, 键2:任意, 键3:@[文本]}:", "out: {out:?}");
    let a = lex_assign(&out[0]).expect("应识别为类型声明");
    assert_eq!(a.key, "a");
    assert_eq!(a.ty.as_deref(), Some("@{键:文本, 键2:任意, 键3:@[文本]}"));
    assert_eq!(a.value, "");
    let ty = crate::lang::types::parse_type(a.ty.as_deref().unwrap()).expect("类型应可解析");
    assert!(matches!(ty, crate::lang::types::Type::Record(_)), "ty: {ty:?}");
    // 可空写法 `?=@{` 展开到类型尾部 `?`。
    let opt: Vec<String> = ["let a?=@{", "键=文本", "}"].iter().map(|s| s.to_string()).collect();
    let (out, issues) = expand_end_blocks(&opt, &[]);
    assert!(issues.is_empty(), "issues: {issues:?}");
    assert_eq!(out[0], "let a=@{键:文本}?");
    // 块内字段必须写成 `键=类型`，冒号写法给出明确错误。
    let bad: Vec<String> = ["a=@{", "键:文本", "}"].iter().map(|s| s.to_string()).collect();
    let (_, issues) = expand_end_blocks(&bad, &[]);
    assert!(
        issues.iter().any(|(_, m)| m.contains("键=类型")),
        "issues: {issues:?}"
    );
}
