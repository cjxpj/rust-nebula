use nebula::lang::parser::build_dic;
use nebula::lang::syntax::{
    block_open, first_head_like_line, is_entry_definition_line, is_head_line, lex_assign,
    lex_dot_assign, lex_func_list_decl, lex_line, AssignOp, BlockKind, LineForm,
};
use nebula::runtime::dict::runner::dic_run_event;
use nebula::{dic_run, NebulaDic};

/// 首行就是词条头时会被并入「头部脚本」（NEB0001 提示）：机器人账号词库
/// `[系统]启动` 必须靠文件开头的空行才会注册成独立词条。
#[test]
fn entry_head_on_first_line_is_header_diagnostic() {
    let lines: Vec<String> = "[系统]启动\n上线\n\n你好\n你好啊\n"
        .lines()
        .map(str::to_string)
        .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        bv.warnings.iter().any(|w| w.code == "NEB0001"),
        "首行词条头应报 NEB0001：{:?}",
        bv.warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    nebula::init();
    let src = "\n[系统]启动\n上线\n\n你好\n你好啊\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run_event(&d, "系统", "启动"), "上线");
    assert_eq!(dic_run(&d, "你好"), "你好啊");
}

/// 机器人事件类别也是词条头：`[系统]` / `[群事件]` / `[按钮事件]` / `[菜单事件]`。
#[test]
fn robot_event_heads_are_entry_definitions() {
    for head in [
        "[系统]启动",
        "[群事件]群成员进群",
        "[按钮事件]同意",
        "[菜单事件]帮助",
    ] {
        assert!(is_entry_definition_line(head), "{head} 应识别为词条头");
    }
}

/// 第一行是任意 `[类别]名称` 词条头，且文件里存在块外空行时，必须给“首行词条头”警告。
#[test]
fn any_entry_head_on_first_line_is_warned() {
    use nebula::lang::syntax::is_any_entry_head_line;

    assert!(is_any_entry_head_line("[我的事件]上线"));
    assert!(is_any_entry_head_line("[系统]启动"));
    assert!(!is_any_entry_head_line("[1,2,3]"));
    assert!(!is_any_entry_head_line("[注]"));

    let w = warnings(&["[我的事件]上线", "正文", "", "[f]main"]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::HEADER_ENTRY_DEF)
        .expect("首行词条头应告警");
    assert_eq!((d.line, d.column), (1, 1), "warnings={:?}", w);
    assert!(
        d.text.contains("第一行") && d.text.contains("空行"),
        "首行提示文案应指明加空行：{}",
        d.text
    );

    // 没有任何块外空行：整份文件就是一个词条，按词条解析，不应告警。
    let w = warnings(&["[f]main", "返回 1"]);
    assert!(
        !w.iter()
            .any(|w| w.code == nebula::lang::diagnostic::code::HEADER_ENTRY_DEF),
        "单词条文件不应告警：{:?}",
        w
    );
}

#[test]
fn if_headers_reject_trailing_colon() {
    let cases = [
        "\n[f]main\n如果:1==1:\n    命中\n结尾\n",
        "\n[f]main\n如果:1==1\n    甲\n否则如果:1==2:\n    乙\n结尾\n",
    ];
    for src in cases {
        let lines: Vec<String> = src.lines().map(str::to_string).collect();
        let bv = build_dic("t.n", &lines);
        assert!(
            bv.warnings.iter().any(|w| w.level == "error"),
            "判断框结尾冒号不应被识别：{src:?} warnings={:?}",
            bv.warnings
        );
    }
}

#[test]
fn loop_headers_reject_trailing_colon() {
    let cases = [
        "\n[f]main\n循环:3:\n    甲\n结尾\n",
        "\n[f]main\n循环:i=3:\n    甲\n结尾\n",
        "\n[f]main\n遍历:键,值=%数据%:\n    甲\n结尾\n",
        "\n[f]main\n条件循环:1<2:\n    甲\n结尾\n",
        "\n[f]main\nlet 遍历:项=%数据%:\n    甲\n结尾\n",
    ];
    for src in cases {
        let lines: Vec<String> = src.lines().map(str::to_string).collect();
        let bv = build_dic("t.n", &lines);
        assert!(
            bv.warnings.iter().any(|w| w.level == "error"),
            "循环框结尾冒号不应被识别：{src:?} warnings={:?}",
            bv.warnings
        );
    }
}

#[test]
fn if_condition_spaces_are_warned() {
    let w = warnings(&["[f]main", "如果:%a% == 1", "    命中", "如果尾", ""]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE)
        .expect("条件里的空格应告警");
    assert_eq!((d.line, d.column), (2, 7), "warnings={:?}", w);

    let w = warnings(&[
        "[f]main",
        "如果:%a%==1",
        "    甲",
        "否则如果:%a% > 2",
        "    乙",
        "如果尾",
        "",
    ]);
    assert_eq!(
        w.iter()
            .filter(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE)
            .count(),
        1,
        "只有带空格的 否则如果 分支应告警：{:?}",
        w
    );

    let w = warnings(&["[f]main", "条件循环:%轮% < %上限%", "    轮+:1", "结尾", ""]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE)
        .expect("条件循环 里的空格应告警");
    assert_eq!((d.line, d.column), (2, 9), "warnings={:?}", w);

    // 匹配 / 循环 / 遍历 的块头同样不能写空格：空格会进入待匹配值、循环变量名或键值变量名。
    let match_block =
        |head: &str| warnings(&["[f]main", head, "    如果是:5", "        甲", "结尾", ""]);
    let w = match_block("匹配: 5");
    assert!(
        w.iter()
            .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
        "`匹配: 5` 的块头空格应告警：{:?}",
        w
    );
    let w = match_block("匹配:%值%");
    assert!(
        !w.iter()
            .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
        "`匹配:%值%` 不应告警：{:?}",
        w
    );
    for line in ["循环:i = 2", "遍历:i, 项=%数据%"] {
        let w = warnings(&["[f]main", line, "    甲", "结尾", ""]);
        assert!(
            w.iter()
                .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
            "`{line}` 的块头空格应告警：{:?}",
            w
        );
    }
    for line in ["循环:i=$计算 1 + 2$", "遍历:项=$分割 , %文%$"] {
        let w = warnings(&["[f]main", line, "    甲", "结尾", ""]);
        assert!(
            !w.iter()
                .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
            "`{line}` 的 `$...$` 内空格不应告警：{:?}",
            w
        );
    }
}

#[test]
fn if_condition_spaces_inside_dollar_are_ignored() {
    for line in [
        "如果:$判断 %a% == 1$",
        "如果:%a%==1",
        "如果:$存在文件 %路径%$==true",
    ] {
        let w = warnings(&["[f]main", line, "    命中", "如果尾", ""]);
        assert!(
            !w.iter()
                .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
            "`{line}` 不应因空格告警：{:?}",
            w
        );
    }
}

/// `in` 运算符必须带空格；这两处空格是语法的一部分，不该按「条件含空格」告警。
#[test]
fn in_operator_spaces_are_not_warned() {
    for line in ["如果:%键% in %体%", "如果:[%键% in %体%]"] {
        let w = warnings(&["[f]main", line, "    命中", "如果尾", ""]);
        assert!(
            !w.iter()
                .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
            "`{line}` 的 in 空格不应告警：{:?}",
            w
        );
        assert!(
            !w.iter()
                .any(|w| w.code == nebula::lang::diagnostic::code::BRACKET_SPACE),
            "`{line}` 的 in 空格不应报方括号空格：{:?}",
            w
        );
    }
}

#[test]
fn if_condition_spaces_skip_text_blocks() {
    let w = warnings(&["[f]main", "a:\"\"\"", "如果:1 2", "\"\"\"", ""]);
    assert!(
        !w.iter()
            .any(|w| w.code == nebula::lang::diagnostic::code::IF_CONDITION_SPACE),
        "文本框内容不应告警：{:?}",
        w
    );
}

#[test]
fn bracket_expression_spaces_are_warned() {
    let w = warnings(&["[f]main", "a:[1 + 2]", ""]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::BRACKET_SPACE)
        .expect("方括号表达式里的空格应告警");
    assert_eq!((d.line, d.column), (2, 5), "warnings={:?}", w);
}

#[test]
fn bracket_expression_spaces_skip_literals_and_raw_text() {
    for line in [
        "a:[\"含 空格\"]",
        "a:[1+2]",
        "a::[ 1 + 2 ]",
        "a:[x, y]",
        "a:[0-9 ]",
        "a:r\"[1 + 2]\"",
        "// 注释 [1 + 2]",
        "[函数]算 甲",
    ] {
        let w = warnings(&["[f]main", line, ""]);
        assert!(
            !w.iter()
                .any(|w| w.code == nebula::lang::diagnostic::code::BRACKET_SPACE),
            "`{line}` 不应告警：{:?}",
            w
        );
    }
}

#[test]
fn if_blocks_only_accept_endif_closer() {
    let w = warnings(&["[f]main", "如果:1==1", "    命中", "结尾", ""]);
    assert!(
        w.iter()
            .any(|w| w.level == "error" && w.text.contains("判断块只能用 `如果尾` 闭合")),
        "`结尾` 不应闭合判断块：{:?}",
        w.iter().map(|w| (&w.level, &w.text)).collect::<Vec<_>>()
    );

    let w = warnings(&["[f]main", "如果:1==1", "    命中", "如果尾", ""]);
    assert!(
        !w.iter()
            .any(|w| w.level == "error" && w.text.contains("判断块只能用")),
        "`如果尾` 应能闭合判断块：{:?}",
        w.iter().map(|w| (&w.level, &w.text)).collect::<Vec<_>>()
    );

    let w = warnings(&["[f]main", "循环:i=2", "    第%i%", "结尾", ""]);
    assert!(
        !w.iter()
            .any(|w| w.level == "error" && w.text.contains("判断块只能用")),
        "`结尾` 仍应闭合循环块：{:?}",
        w.iter().map(|w| (&w.level, &w.text)).collect::<Vec<_>>()
    );
}

#[test]
fn assignment_operators_match_grammar() {
    let cases = [
        ("a-:1", AssignOp::Dec),
        ("a+:1", AssignOp::Inc),
        ("a+::1", AssignOp::IncRawText),
        ("a*:2", AssignOp::Mul),
        ("a/:2", AssignOp::Div),
        ("a::%b%", AssignOp::RawText),
        ("a:%b%", AssignOp::Value),
    ];
    for (src, op) in cases {
        let t = lex_assign(src).unwrap_or_else(|| panic!("未识别赋值：{}", src));
        assert_eq!(t.op, op, "{}", src);
    }
}

#[test]
fn assignment_key_is_limited_to_64_bytes() {
    let ok = "a".repeat(64);
    let too_long = "a".repeat(65);
    // 普通赋值 / 带类型声明 / 逗号断言 / 库作用域声明都按单个变量名限制 64 字节。
    assert!(lex_assign(&format!("{}:v", ok)).is_some());
    assert!(lex_assign(&format!("{}:v", too_long)).is_none());
    assert!(lex_assign(&format!("let {}=数值:1", ok)).is_some());
    assert!(lex_assign(&format!("let {}=数值:1", too_long)).is_none());
    assert!(lex_assign(&format!("{}=数值:1", too_long)).is_none());
    assert!(lex_assign(&format!("{},ok=数值:1", ok)).is_some());
    assert!(lex_assign(&format!("{},ok=数值:1", too_long)).is_none());
    assert!(lex_dot_assign(&format!(".{}:v", ok)).is_some());
    assert!(lex_dot_assign(&format!(".{}:v", too_long)).is_none());
    assert!(lex_func_list_decl(&format!(".{}=JSON{{函数}}", ok)).is_some());
    assert!(lex_func_list_decl(&format!(".{}=JSON{{函数}}", too_long)).is_none());
    assert!(lex_func_list_decl(&format!("pub .{}=JSON{{函数}}", ok)).is_some());
    assert!(lex_func_list_decl(&format!("pub .{}=JSON{{函数}}", too_long)).is_none());
    // `JSON{函数}` 的 `f` / `F` 缩写与 `[f]` / `[F]` 一致。
    assert!(lex_func_list_decl(&format!(".{}=JSON{{f}}", ok)).is_some());
    assert!(lex_func_list_decl(&format!("pub .{}=JSON{{F}}", ok)).is_some());
}

#[test]
fn plain_text_and_calls_are_not_assignments() {
    assert!(lex_assign("普通文本").is_none());
    assert!(lex_assign("$函数 参数$").is_none());
}

#[test]
fn line_forms_cover_grammar_productions() {
    assert_eq!(lex_line(""), LineForm::Blank);
    assert_eq!(lex_line("// 注释"), LineForm::Comment);
    assert_eq!(lex_line("*:$引入 工具$"), LineForm::Import);
    assert_eq!(lex_line("#引入=工具"), LineForm::Text);
    assert_eq!(lex_line("$执行词库 a.n main$"), LineForm::Call);
    assert_eq!(
        lex_line("a:1"),
        LineForm::Assign(lex_assign("a:1").unwrap())
    );
    assert!(matches!(lex_line("[函数]名"), LineForm::EntryHead(_)));
    assert!(matches!(
        lex_line("匹配:%a%"),
        LineForm::BlockOpen(BlockKind::Match)
    ));
    assert!(matches!(lex_line("普通正文"), LineForm::Text));
}

#[test]
fn head_line_rule_matches_grammar() {
    for line in [
        "//@资源",
        "*:$引入 a$",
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
fn blank_free_file_head_mode() {
    assert!(first_head_like_line(&["*:$引入 a$".to_string()]));
    assert!(first_head_like_line(&["a:1".to_string()]));
    assert!(first_head_like_line(&["循环:i=3".to_string()]));
    assert!(!first_head_like_line(&["触发词".to_string()]));
}

#[test]
fn block_open_recognizes_canonical_heads() {
    let opens = [
        ("匹配:%a%", BlockKind::Match),
        ("循环:i=3", BlockKind::For),
        ("循环:i=1~3", BlockKind::For),
        ("循环:10", BlockKind::For),
        ("条件循环:", BlockKind::For),
        ("条件循环:%a%==1", BlockKind::For),
        ("遍历:%列表%", BlockKind::ForEach),
        ("a:{", BlockKind::VarNewJson),
        ("a:[", BlockKind::VarNewJson),
        ("变量:>>>", BlockKind::ValChain),
        ("#:>>>", BlockKind::ValChain),
        ("变量:\"\"\"", BlockKind::ValText),
        ("变量:'''", BlockKind::ValTextr),
        ("变量:[函数]", BlockKind::Func),
        ("try=变量:", BlockKind::Try),
    ];
    for (open, kind) in opens {
        assert_eq!(block_open(open), Some(kind), "开启行：{}", open);
    }
}

fn warnings(lines: &[&str]) -> Vec<nebula::runtime::core::model::BuildWarning> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    build_dic("t.n", &owned).warnings
}

#[test]
fn diagnostics_carry_codes_and_columns() {
    let w = warnings(&["[函数]twice 参数1", "x:1", "", "[f]main"]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::HEADER_ENTRY_DEF)
        .expect("应产生头部词条定义诊断");
    assert_eq!((d.line, d.column), (1, 1));

    let w = warnings(&["[f]main", "循环:i", ""]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::LOOP_COUNT_REQUIRED)
        .expect("应产生循环次数诊断");
    assert_eq!((d.line, d.column), (2, 1));

    let w = warnings(&["[f]main", "a:$取前字符 1 %x%"]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::UNCLOSED_DOLLAR)
        .expect("应产生未闭合 $ 诊断");
    assert_eq!((d.line, d.column), (2, 3));

    let w = warnings(&["[f]main", "a:\"\"\"", "{\"x\":1}", "\"\"\""]);
    let d = w
        .iter()
        .find(|w| w.code == nebula::lang::diagnostic::code::TEXTBOX_JSON)
        .expect("应产生文本框 JSON 诊断");
    assert_eq!((d.line, d.column), (2, 1));
}

/// 触发词词条 / 机器人事件词条的变量与函数由执行器注入：不做静态告警；
/// 函数词条仍然检查。
#[test]
fn injected_vars_skip_trigger_and_event_entries() {
    let w = warnings(&[
        "",
        "[系统]启动",
        "$打印 QQBot 已上线 %robot% %robot_appid%$",
        "",
        "你好",
        "%昵称% 你好",
        "",
        "[群事件]群成员进群",
        "$发送文本 欢迎 %成员%$",
        "",
        "[函数]辅助",
        "$未定义函数 %本地%$",
        "",
    ]);
    let undefined: Vec<&str> = w
        .iter()
        .filter(|w| w.text.contains("在本词库内没有声明或赋值"))
        .map(|w| w.text.as_str())
        .collect();
    assert!(
        undefined.iter().any(|t| t.contains("本地")),
        "函数词条里的未定义变量仍应告警：{undefined:?}"
    );
    assert!(
        undefined.iter().all(|t| t.contains("本地")),
        "触发词 / 事件词条不应告警：{undefined:?}"
    );

    let funcs: Vec<&str> = w
        .iter()
        .filter(|w| w.text.contains("既不是本词库函数"))
        .map(|w| w.text.as_str())
        .collect();
    assert!(
        funcs.iter().any(|t| t.contains("未定义函数")),
        "函数词条里的未定义函数仍应告警：{funcs:?}"
    );
    assert!(
        funcs.iter().all(|t| t.contains("未定义函数")),
        "事件词条里的注入函数不应告警：{funcs:?}"
    );
}

#[test]
fn column_counts_unicode_characters() {
    assert_eq!(nebula::lang::diagnostic::column_at("词库", 0), 1);
    assert_eq!(nebula::lang::diagnostic::column_at("词库", "词".len()), 2);
    assert_eq!(nebula::lang::diagnostic::indent_column("    循环:i"), 5);
}
