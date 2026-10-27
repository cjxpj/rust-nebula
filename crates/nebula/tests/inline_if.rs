use nebula_engine::{dic_run, NebulaDic};

/// 以完整词库源码执行 main。
fn run_src(src: &str) -> String {
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn if_condition_true_branch() {
    let src = "\n[f]main\nx:1\n如果:%x%==1:\n    是\n否则:\n    否\n尾部\n";
    assert_eq!(run_src(src), "是尾部");
}

#[test]
fn if_condition_false_branch() {
    let src = "\n[f]main\nx:2\n如果:%x%==1:\n    是\n否则:\n    否\n尾部\n";
    assert_eq!(run_src(src), "否尾部");
}

#[test]
fn if_elif_else_chain() {
    let src = "[f]main\nx:2\n如果:%x%==1:\n    一\n否则如果:%x%==2:\n    二\n否则:\n    三\n尾部\n";
    assert_eq!(run_src(src), "二尾部");
}

#[test]
fn if_unconditional_block() {
    let src = "\n[f]main\n如果:\n    命中\n尾部\n";
    assert_eq!(run_src(src), "命中尾部");
}

#[test]
fn if_nested_blocks() {
    let src = "[f]main\na:1\n如果:%a%==1:\n    外真\n    如果:\n        内真\n    否则:\n        内否\n    尾内\n否则:\n    外否\n尾外\n";
    assert_eq!(run_src(src), "外真内真尾内尾外");
}

#[test]
fn if_inside_loop() {
    let src = "[f]main\n循环 i=4:\n    如果:%i%==2:\n        命中\n    %i%\n";
    assert_eq!(run_src(src), "1命中234");
}

#[test]
fn if_return_stops_entry() {
    let src = "\n[f]main\nx:1\n如果:%x%==1:\n    是\n    >返回\n尾部\n";
    assert_eq!(run_src(src), "是");
}

#[test]
fn nested_if_inside_else() {
    let src = "[f]main\nx:1\n如果:%x%==9:\n    A\n否则:\n    如果:\n        B\n    C\nD\n";
    assert_eq!(run_src(src), "BCD");
}

#[test]
fn indented_comments_are_not_output() {
    let src = "\n[f]main\n如果:\n    // 注释\n    命中\n尾部\n";
    assert_eq!(run_src(src), "命中尾部");
}

#[test]
fn try_block() {
    nebula_engine::init();
    let src = "[f]main\ntry 错:\n    $报错 出错了$\n    不应输出\n尾部\n捕获=%错%|尾\n";
    assert_eq!(run_src(src), "尾部捕获=出错了|尾");
}

#[test]
fn try_then_if_block() {
    nebula_engine::init();
    let src = "[f]main\ntry 错:\n    $报错 内层$\n后续\n如果:\n    命中\n尾部\n捕获=%错%|尾\n";
    assert_eq!(run_src(src), "后续命中尾部捕获=内层|尾");
}

#[test]
fn formatter_keeps_try_block() {
    nebula_engine::init();
    let src = "\n[f]main\ntry 错:\n    语句\n尾部\n";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(formatted.contains("    语句"), "formatted: {formatted:?}");
    assert_eq!(run_src(&formatted), "语句尾部");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

#[test]
fn loop_block() {
    let src = "\n[f]main\n结果:\n循环 i=3:\n    结果:%结果%%i%\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部123");
}

#[test]
fn nested_loop_block() {
    let src = "[f]main\n结果:\n循环 外=1~2:\n    循环 内=1~2:\n        结果:%结果%%外%%内%\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部11122122");
}

#[test]
fn formatter_keeps_loop_block() {
    let src = "\n[f]main\n结果:\n循环 i=2:\n    结果:%结果%%i%\n尾部\n%结果%\n";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(
        formatted.contains("    结果:%结果%%i%"),
        "formatted: {formatted:?}"
    );
    assert_eq!(run_src(&formatted), "尾部12");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

#[test]
fn foreach_block() {
    let src = "\n[f]main\n数据::[\"a\",\"b\"]\n遍历:k,v=%数据%:\n    %v%\n尾部\n";
    assert_eq!(run_src(src), "ab尾部");
}

#[test]
fn while_block() {
    let src = "[f]main\ni:0\n结果:\n条件循环:%i%<3:\n    i:$计算 %i% + 1$\n    结果:%结果%%i%\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部123");
}

#[test]
fn dead_loop_block() {
    let src = "[f]main\ni:0\n结果:\n条件循环:\n    i:$计算 %i% + 1$\n    结果:%结果%%i%\n    如果:%i%>=3:\n        >终止循环\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部123");
}

#[test]
fn json_block() {
    let src = "\n[f]main\nJSON:obj={}\n    x:=1\n    y:=2\n尾部\n%obj%\n";
    assert_eq!(run_src(src), "尾部{\"x\":1,\"y\":2}");
}

#[test]
fn func_block() {
    let src = "\n[f]main\n问候:[函数=1]\n    你好%触发词%\n$问候 世界$\n";
    assert_eq!(run_src(src), "你好世界");
}

#[test]
fn async_func_call() {
    let src = "\n[f]main\n问候:[函数=1]\n    你好\n#:$问候$\n尾部\n";
    assert_eq!(run_src(src), "尾部");
}

#[test]
fn formatter_keeps_json_and_func_blocks() {
    let src = "[f]main\nJSON:obj={}\n    x:=1\n结果:[函数=0]\n    甲\n%obj%|$结果$\n";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(formatted.contains("    x:=1"), "formatted: {formatted:?}");
    assert!(
        formatted.contains("    甲"),
        "formatted: {formatted:?}"
    );
    assert_eq!(run_src(&formatted), "{\"x\":1}|甲");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

#[test]
fn false_skips_block() {
    let src = "\n[f]main\nx:2\n如果:%x%==1:\n    甲\n    乙\n尾部\n";
    assert_eq!(run_src(src), "尾部");
}

#[test]
fn dead_loop_with_counter() {
    let src = "[f]main\ni:0\n条件循环:i:\n    第%i%轮\n    如果:%i% >= 3:\n        >终止循环\n";
    assert_eq!(run_src(src), "第1轮第2轮第3轮");

    let src = "\n[f]main\n开关:false\n条件循环:%开关%:\n    不应输出\n";
    assert_eq!(run_src(src), "");
}

/// 缩进诊断（NEB0011）。
fn indent_issues(lines: &[&str]) -> Vec<String> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let bv = nebula_engine::parser::build_dic("t.n", &owned);
    bv.warnings
        .iter()
        .filter(|w| w.code == "NEB0011")
        .map(|w| w.text.clone())
        .collect()
}

#[test]
fn rejects_unexpected_indent() {
    let w = indent_issues(&["[f]main", "如果:", "    甲", "        乙"]);
    assert!(w.iter().any(|t| t.contains("意外的缩进")), "实际：{:?}", w);
}

#[test]
fn rejects_bad_dedent() {
    let w = indent_issues(&["[f]main", "如果:", "    甲", "  乙"]);
    assert!(
        w.iter()
            .any(|t| t.contains("反缩进没有匹配任何外层缩进层级")),
        "实际：{:?}",
        w
    );
}

#[test]
fn requires_indented_body() {
    let w = indent_issues(&["[f]main", "如果:1==1:", "尾部"]);
    assert!(
        w.iter().any(|t| t.contains("后面需要缩进的正文")),
        "实际：{:?}",
        w
    );
}

#[test]
fn rejects_misaligned_else() {
    let w = indent_issues(&["[f]main", "如果:1==1:", "    甲", "  否则:", "    乙"]);
    assert!(
        w.iter().any(|t| t.contains("必须与其 `如果:` 同缩进")),
        "实际：{:?}",
        w
    );
}

#[test]
fn rejects_top_level_indent_and_mixed_ws() {
    let w = indent_issues(&["[f]main", "    甲", " \t乙"]);
    assert!(
        w.iter().any(|t| t.contains("顶层语句不能有前导缩进")),
        "实际：{:?}",
        w
    );
    assert!(
        w.iter().any(|t| t.contains("不能混用空格和制表符")),
        "实际：{:?}",
        w
    );
}

#[test]
fn valid_code_has_no_indent_issues() {
    let w = indent_issues(&[
        "[f]main",
        "如果:",
        "    甲",
        "    如果:1==1:",
        "        乙",
        "    否则:",
        "        丙",
        "尾部",
    ]);
    assert!(w.is_empty(), "有效缩进不应报错，实际：{:?}", w);
}

#[test]
fn ignores_leaf_block_indent() {
    let w = indent_issues(&[
        "[f]main",
        "如果:",
        "    a:{",
        "        \"k\": 1",
        "    }",
        "尾部",
    ]);
    assert!(w.is_empty(), "JSON 框内部缩进应自由，实际：{:?}", w);
}
