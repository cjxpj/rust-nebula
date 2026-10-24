//! 语法一致性（conformance）测试：与 `docs/nebula.ebnf` 一一对应。
//!
//! 覆盖：行级词法（赋值 / 块 / 引入 / 头部）、块嵌套、诊断错误码与行列号。

use nebula_engine::ast::{parse_body, Node};
use nebula_engine::parser::build_dic;
use nebula_engine::syntax::{
    block_close, block_open, first_head_like_line, is_head_line, lex_assign, lex_line, AssignOp,
    BlockKind, LineForm,
};

// ----------------------------- 词法：赋值 -----------------------------

#[test]
fn assignment_operators_match_grammar() {
    let cases = [
        ("a-:1", AssignOp::Dec),
        ("a+:1", AssignOp::Inc),
        ("a*:2", AssignOp::Mul),
        ("a/:2", AssignOp::Div),
        ("a:$:$函数 参数$", AssignOp::ExecFunc),
        ("a:%:%b%", AssignOp::ExecVar),
        ("a::%b%", AssignOp::RawText),
        ("a:%b%", AssignOp::Value),
    ];
    for (src, op) in cases {
        let t = lex_assign(src).unwrap_or_else(|| panic!("未识别赋值：{}", src));
        assert_eq!(t.op, op, "{}", src);
    }
}

#[test]
fn assignment_key_is_limited_to_32_bytes() {
    let ok = "a".repeat(32);
    let too_long = "a".repeat(33);
    assert!(lex_assign(&format!("{}:v", ok)).is_some());
    assert!(lex_assign(&format!("{}:v", too_long)).is_none());
}

#[test]
fn plain_text_and_calls_are_not_assignments() {
    assert!(lex_assign("普通文本").is_none());
    assert!(lex_assign("$函数 参数$").is_none());
}

// ----------------------------- 词法：行形态 -----------------------------

#[test]
fn line_forms_cover_grammar_productions() {
    assert_eq!(lex_line(""), LineForm::Blank);
    assert_eq!(lex_line("// 注释"), LineForm::Comment);
    assert_eq!(lex_line("$引入 工具$"), LineForm::Import);
    assert_eq!(lex_line("#引入=工具"), LineForm::Text);
    assert_eq!(lex_line("$执行词库 a.n main$"), LineForm::Call);
    assert_eq!(
        lex_line("a:1"),
        LineForm::Assign(lex_assign("a:1").unwrap())
    );
    assert!(matches!(lex_line("[函数]名"), LineForm::EntryHead(_)));
    assert!(matches!(
        lex_line("如果>%a%==1"),
        LineForm::BlockOpen(BlockKind::If)
    ));
    assert!(matches!(
        lex_line("<如果"),
        LineForm::BlockClose(BlockKind::If)
    ));
    assert!(matches!(lex_line("正文 # {"), LineForm::Text)); // 仅 `#{` 紧邻行尾才识别
    assert!(matches!(lex_line("正文#{"), LineForm::RunBlockStart));
    assert!(matches!(lex_line("}#"), LineForm::RunBlockEnd));
}

// ----------------------------- 头部判定 -----------------------------

#[test]
fn head_line_rule_matches_grammar() {
    for line in [
        "//@资源",
        "$引入 a$",
        "变量:$引入 a$",
        "a:1",
        "$执行词库 a$",
    ] {
        assert!(is_head_line(line), "应为头部行：{}", line);
    }
    for line in ["// 普通注释", "普通触发词", "[函数]名"] {
        assert!(!is_head_line(line), "不应为头部行：{}", line);
    }
}

#[test]
fn legacy_hash_import_is_removed() {
    let lines: Vec<String> = ["#引入=lib", "", "[f]main", "ok"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let bv = build_dic("t.n", &lines);
    let bad: Vec<_> = bv.warnings.iter().filter(|w| w.code == "NEB0012").collect();
    assert_eq!(bad.len(), 1, "应报告 `#引入=` 已移除");
    assert_eq!(bad[0].level, "error");
}

#[test]
fn blank_free_file_head_mode() {
    assert!(first_head_like_line(&["$引入 a$".to_string()]));
    assert!(first_head_like_line(&["a:1".to_string()]));
    assert!(first_head_like_line(&["循环>i=3".to_string()]));
    assert!(!first_head_like_line(&["触发词".to_string()]));
}

// ----------------------------- 块结构 -----------------------------

#[test]
fn block_open_and_close_pair() {
    let opens = [
        ("如果>%a%==1", BlockKind::If),
        ("匹配>%a%", BlockKind::Match),
        ("循环>i=3", BlockKind::For),
        ("死循环>i", BlockKind::For),
        ("判断循环>%a%==1", BlockKind::For),
        ("遍历>%列表%", BlockKind::ForEach),
        ("JSON>a={}", BlockKind::Json),
        ("JSON>{", BlockKind::NewJson),
        ("a:{", BlockKind::VarNewJson),
        ("a:[", BlockKind::VarNewJson),
        ("变量:>>>", BlockKind::ValChain),
        ("#:>>>", BlockKind::ValChain),
        ("变量:\"\"\"", BlockKind::ValText),
        ("变量:'''", BlockKind::ValTextr),
        ("执行函数>触发", BlockKind::Func),
        ("变量:测试>触发", BlockKind::Try),
    ];
    for (open, kind) in opens {
        assert_eq!(block_open(open), Some(kind), "开启行：{}", open);
    }
    // `<JSON` 同时闭合 JSON 与新建 JSON 框（NewJson 在 AST 里由 `}` / `]` 另行配对）。
    let closes = [
        ("<如果", BlockKind::If),
        ("<匹配", BlockKind::Match),
        ("<循环", BlockKind::For),
        ("<遍历", BlockKind::ForEach),
        ("<JSON", BlockKind::Json),
        ("<函数", BlockKind::Func),
        ("<测试", BlockKind::Try),
    ];
    for (close, kind) in closes {
        assert_eq!(block_close(close), Some(kind), "闭合行：{}", close);
    }
}

#[test]
fn body_parses_nested_blocks() {
    let body: Vec<String> = ["如果>%a%==1", "循环>i=2", "%i%", "<循环", "<如果", "尾"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let nodes = parse_body(&body, &[]);
    assert_eq!(nodes.len(), 2, "块 + 尾行：{:?}", nodes);
    match &nodes[0] {
        Node::Block(b) => {
            assert_eq!(b.open_kind, BlockKind::If);
            assert_eq!(b.close_line, 5);
            assert!(b
                .children
                .iter()
                .any(|n| matches!(n, Node::Block(x) if x.open_kind == BlockKind::For)));
        }
        other => panic!("首节点应为 If 块：{:?}", other),
    }
}

// ----------------------------- 诊断 -----------------------------

fn warnings(lines: &[&str]) -> Vec<nebula_engine::model::BuildWarning> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    build_dic("t.n", &owned).warnings
}

#[test]
fn diagnostics_carry_codes_and_columns() {
    // NEB0001：头部词条定义
    let w = warnings(&["[函数]twice(参数1)", "x:1", "", "[f]main"]);
    let d = w
        .iter()
        .find(|w| w.code == nebula_engine::diagnostic::code::HEADER_ENTRY_DEF)
        .expect("应产生头部词条定义诊断");
    assert_eq!((d.line, d.column), (1, 1));

    // NEB0003：循环缺少 =
    let w = warnings(&["[f]main", "    循环>i", "<循环"]);
    let d = w
        .iter()
        .find(|w| w.code == nebula_engine::diagnostic::code::LOOP_COUNT_REQUIRED)
        .expect("应产生循环次数诊断");
    assert_eq!((d.line, d.column), (2, 5));

    // NEB0004：$ 未闭合
    let w = warnings(&["[f]main", "a:$取前字符 1 %x%"]);
    let d = w
        .iter()
        .find(|w| w.code == nebula_engine::diagnostic::code::UNCLOSED_DOLLAR)
        .expect("应产生未闭合 $ 诊断");
    assert_eq!((d.line, d.column), (2, 3));

    // `:$:` 赋值算子的 `$` 不是函数段边界，不应误报未闭合。
    let w = warnings(&["[f]main", "a:$:值", "b:$:$计算 1 + 1$"]);
    assert!(
        !w.iter()
            .any(|w| w.code == nebula_engine::diagnostic::code::UNCLOSED_DOLLAR),
        "`:$:` 不应报未闭合 $，warnings={w:?}"
    );

    // NEB0002：文本框 JSON
    let w = warnings(&["[f]main", "a:\"\"\"", "{\"x\":1}", "\"\"\""]);
    let d = w
        .iter()
        .find(|w| w.code == nebula_engine::diagnostic::code::TEXTBOX_JSON)
        .expect("应产生文本框 JSON 诊断");
    assert_eq!((d.line, d.column), (2, 1));
}

#[test]
fn reserved_nebula2_block_keys_are_errors() {
    // 旧语法（//@Nebula）：冒号块头会被当赋值，必须在编译前拦下。
    let w = warnings(&[
        "[f]main",
        "循环:i=3",
        "try:错",
        "JSON:obj={}",
        "问候:[函数=1]",
        "末尾",
        "//@Nebula",
    ]);
    let hits: Vec<_> = w
        .iter()
        .filter(|w| w.code == nebula_engine::diagnostic::code::RESERVED_BLOCK_KEY)
        .collect();
    assert_eq!(hits.len(), 4, "warnings: {w:?}");
    assert_eq!((hits[0].line, hits[0].column), (2, 1));

    // 默认 Nebula2（无需指令）下是合法块头，不再误报。
    let w = warnings(&[
        "[f]main",
        "循环:i=3",
        "    %i%",
        "try:错",
        "    $报错 x$",
        "末尾",
    ]);
    assert!(
        !w.iter()
            .any(|w| w.code == nebula_engine::diagnostic::code::RESERVED_BLOCK_KEY),
        "warnings: {w:?}"
    );
}

#[test]
fn column_counts_unicode_characters() {
    assert_eq!(nebula_engine::diagnostic::column_at("词库", 0), 1);
    assert_eq!(nebula_engine::diagnostic::column_at("词库", "词".len()), 2);
    assert_eq!(nebula_engine::diagnostic::indent_column("    循环>i"), 5);
}
