use nebula::{dic_run, NebulaDic};

/// 以完整词库源码执行 main。
fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn if_condition_true_branch() {
    let src = "\n[f]main\nx:1\n如果:%x%==1\n    是\n否则\n    否\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "是尾部");
}

#[test]
fn if_condition_false_branch() {
    let src = "\n[f]main\nx:2\n如果:%x%==1\n    是\n否则\n    否\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "否尾部");
}

#[test]
fn if_elif_else_chain() {
    let src = "[f]main\nx:2\n如果:%x%==1\n    一\n否则如果:%x%==2\n    二\n否则\n    三\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "二尾部");
}

#[test]
fn if_unconditional_block() {
    let src = "\n[f]main\n如果:\n    命中\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "命中尾部");
}

/// 旧版非缩进判断框：正文不缩进，用 `如果尾` 闭合。
#[test]
fn explicit_if_block_without_indent() {
    let src = "[f]main\nx:1\n如果:%x%==1\n是\n否则\n否\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "是尾部");
}

#[test]
fn explicit_if_block_without_indent_false_branch() {
    let src = "[f]main\nx:2\n如果:%x%==1\n是\n否则如果:%x%==2\n二\n否则\n否\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "二尾部");
}

#[test]
fn explicit_nested_if_without_indent() {
    let src = "[f]main\nx:1\n如果:%x%==1\n甲\n如果:%x%==1\n乙\n如果尾\n丙\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "甲乙丙尾部");
}

#[test]
fn explicit_match_block_without_indent() {
    let src = "[f]main\nx:2\n匹配:%x%\n如果是:1\n一\n如果是:2\n二\n否则\n其他\n结束\n尾部\n";
    assert_eq!(run_src(src), "二尾部");
}

/// `匹配:` 分支体里更深缩进的 `如果:` 是嵌套块，不是下一个分支。
#[test]
fn explicit_match_branch_nested_if() {
    let src = "[f]main\nx:1\ny:0\n匹配:%x%\n    如果是:1\n        如果:%y%==0\n            内\n        如果尾\n    否则\n        外\n结束\n尾部\n";
    assert_eq!(run_src(src), "内尾部");
}

/// 匹配分支体里嵌套 `如果/否则/如果尾`：`否则` 属于嵌套 if，不是匹配兜底；
/// 嵌套 if 之后的语句仍留在当前分支，不能被切进默认分支。
#[test]
fn match_branch_nested_if_else_keeps_following_statements() {
    // 命中分支、嵌套 if 为真：走真分支，if 之后的 `尾` 仍执行，匹配兜底不执行。
    let src = "[f]main\nx:1\ny:0\n匹配:%x%\n    如果是:1\n        如果:%y%==0\n            内\n        否则\n            错\n        如果尾\n        尾\n    否则\n        外\n结束\n";
    assert_eq!(run_src(src), "内尾");

    // 嵌套 if 为假：走嵌套 else，if 之后的 `尾` 仍执行。
    let src = "[f]main\nx:1\ny:1\n匹配:%x%\n    如果是:1\n        如果:%y%==0\n            内\n        否则\n            否\n        如果尾\n        尾\n    否则\n        外\n结束\n";
    assert_eq!(run_src(src), "否尾");

    // 匹配未命中：兜底分支照常执行，嵌套 if 不参与。
    let src = "[f]main\nx:2\ny:0\n匹配:%x%\n    如果是:1\n        如果:%y%==0\n            内\n        否则\n            否\n        如果尾\n        尾\n    否则\n        外\n结束\n";
    assert_eq!(run_src(src), "外");
}

/// 变量名恰好是 `匹配` 时，`匹配:值` 是普通赋值；后面的 `如果:` 仍用 `如果尾` 闭合。
#[test]
fn match_named_variable_assignment_is_not_match_block() {
    let src = "[f]main\n匹配:命中\n如果:%匹配%!=null\n是\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "是尾部");

    let src = "\n[f]main\n循环:i=2\n    匹配:命中\n    如果:%匹配%!=null\n        第%i%次\n    如果尾\n结束\n";
    assert_eq!(run_src(src), "第0次第1次");
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0011"),
        "不应误报块结构错误：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, w.line, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 非缩进匹配块在函数末尾省略 `结束`，后面注释夹着下一个函数；
/// 下一个函数里同缩进的 `如果尾` 不能被误判为这个匹配块的闭合（否则整段匹配被当成赋值）。
#[test]
fn unindented_match_tail_not_closed_by_later_if_tail() {
    let src = "\n[函数]路由 值\n匹配:%值%\n如果是:甲\n甲命中\n如果是:乙\n乙命中\n\n// 注释\n[函数]后续 开关\n如果:%开关%==true\n后续真\n如果尾\n\n[f]main\n$路由 乙$\n";
    assert_eq!(run_src(src), "乙命中");
}

#[test]
fn explicit_try_finally_without_indent() {
    let src = "[f]main\ntry=错:\n$报错 出错了$\n结束\nfinally:\n清理\n结束\n尾部\n";
    let out = run_src(src);
    assert!(out.contains("清理"), "out={out:?}");
    assert!(out.contains("尾部"), "out={out:?}");
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0038"),
        "end 风格的 try/finally 不应报 finally 配对：{:?}",
        warns.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
}

#[test]
fn explicit_func_block_without_indent() {
    let src = "[f]main\n问候:[函数]\n你好\n结束\n$问候$\n";
    assert_eq!(run_src(src), "你好");
}

#[test]
fn explicit_if_blank_line_stays_in_block() {
    let src = "\n[f]main\nx:1\n如果:%x%==1\n甲\n\n乙\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "甲乙尾部");
}

/// 旧版非缩进循环框：正文不缩进，用 `结束` / `结束` 闭合。
#[test]
fn explicit_loop_block_without_indent() {
    let src = "[f]main\n循环:i=3\n第%i%次\n结束\n尾部\n";
    assert_eq!(run_src(src), "第0次第1次第2次尾部");
}

#[test]
fn explicit_foreach_block_without_indent() {
    let src = "[f]main\n数据::[\"a\",\"b\"]\n遍历:k,v=%数据%\n%v%\n结束\n尾部\n";
    assert_eq!(run_src(src), "ab尾部");
}

#[test]
fn explicit_condition_loop_without_indent() {
    let src = "[f]main\nn:0\n条件循环:%n%<3\nn+:1\n结束\n%n%\n";
    assert_eq!(run_src(src), "3");
}

#[test]
fn if_go_style_init_statement() {
    let src = "\n[f]main\n如果:x:$计算 1+1$;%x%==2\n    命中\n否则\n    未中\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "命中尾部");
}

#[test]
fn if_go_style_comma_ok_json_assertion() {
    let src = "\n[函数]取原\n返回 {\"a\":1}\n\n[函数]取坏\n返回 不是JSON\n\n[f]main\n如果:原,ok=JSON:$取原$;%ok%\n    %原.a%\n否则\n    失败\n如果尾\n如果:原,ok=JSON:$取坏$;%ok%\n    不该\n否则\n    坏\n如果尾\n";
    assert_eq!(run_src(src), "1坏");
}

#[test]
fn if_go_style_example_db_read() {
    let src = "\n[函数]取面板原 库 键\n返回 {\"doc_public\":true}\n\n[f]main\n如果:原,ok=JSON:$取面板原 panel opui$;%ok%\n    %原.doc_public%\n否则\n    否\n如果尾\n";
    assert_eq!(run_src(src), "true");
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0015" || w.code == "NEB0019"),
        "不应报未定义 / 未使用变量：{:?}",
        warns.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
}

#[test]
fn if_go_style_parser_checks_ignore_init_part() {
    let clean = "\n[f]main\n如果:x:hello world;%x%==helloworld\n    尾\n如果尾\n";
    let w = nebula::runtime::dict::runner::check_dic("t.n", clean).unwrap();
    assert!(
        !w.iter().any(|w| w.code == "NEB0043"),
        "初始化部分的空格不应报条件空格：{:?}",
        w.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
    let bad = "\n[f]main\n如果:x:hello;%x% == hello\n    尾\n如果尾\n";
    let w = nebula::runtime::dict::runner::check_dic("t.n", bad).unwrap();
    assert!(
        w.iter().any(|w| w.code == "NEB0043"),
        "条件部分的空格仍应报 NEB0043：{:?}",
        w.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
}

#[test]
fn if_go_style_parser_fixes_keep_init_prefix() {
    nebula::init();
    let src = "\n[f]main\n如果:x:1;$检查$==true\n    尾\n如果尾\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    let w = warns
        .iter()
        .find(|w| w.code == "NEB0098")
        .unwrap_or_else(|| panic!("应报 NEB0098：{:?}", warns.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()));
    let fix = nebula::toolkit::precompile::fix::suggestion(w).expect("应可修正");
    assert_eq!(fix.old, "如果:x:1;$检查$==true");
    assert_eq!(fix.new, "如果:x:1;$检查$");

    let src = "\n[f]main\n如果:x:1;[%x%==1]\n    尾\n如果尾\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    let w = warns
        .iter()
        .find(|w| w.code == "NEB0099")
        .unwrap_or_else(|| panic!("应报 NEB0099：{:?}", warns.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()));
    let fix = nebula::toolkit::precompile::fix::suggestion(w).expect("应可修正");
    assert_eq!(fix.old, "如果:x:1;[%x%==1]");
    assert_eq!(fix.new, "如果:x:1;%x%==1");

    // 带初始化的判断不参与嵌套判断合并 / 条件算术内联提示。
    let nested = "\n[f]main\n如果:x:1;%x%==1\n    如果:y:2;%y%==2\n        尾\n    如果尾\n如果尾\n";
    let w = nebula::runtime::dict::runner::check_dic("t.n", nested).unwrap();
    assert!(!w.iter().any(|w| w.code == "NEB0110"), "{:?}", w.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>());
    let redundant = "\n[f]main\n差:[1+1]\n如果:差:2;%差%>0\n    尾\n如果尾\n";
    let w = nebula::runtime::dict::runner::check_dic("t.n", redundant).unwrap();
    assert!(!w.iter().any(|w| w.code == "NEB0120"), "{:?}", w.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>());
}

#[test]
fn strict_lint_knows_if_init_declarations() {
    let src = "\n[f]main\n如果:原,ok=JSON:123;[%ok%==true]\n    尾\n如果尾\n";
    let findings = nebula::toolkit::precompile::lint::lint_text_strict(src, false);
    assert!(
        !findings.iter().any(|f| f.code == "T3-018"),
        "初始化里的声明应视为已定义：{:?}",
        findings.iter().map(|f| (&f.code, &f.message)).collect::<Vec<_>>()
    );
}

#[test]
fn comma_ok_assertion_standalone() {
    let src = "\n[f]main\n原,ok=JSON:123\n%ok%\n";
    assert_eq!(run_src(src), "true");
    let src = "\n[f]main\n原,ok=JSON:不是\n%ok%|%原%|$是空文本 %原%$\n";
    assert_eq!(run_src(src), "false||true");
}

#[test]
fn comma_ok_assertion_struct() {
    let src = "\n[JSON]面板设置\nopen?=\npath?=\n\n[JSON]项\n名=文本:无\n数=数值:0\n\n[f]main\n如果:原,ok=@面板设置:{\"open\":false,\"path\":\"/nebula\"};%ok%\n    A%原.open%\n否则\n    A否\n如果尾\n原,ok=@面板设置:{\"open\":false,\"多余\":1}\nB%ok%|%原%|\n原,ok=@面板设置:不是JSON\nC%ok%|%原%|\n原,ok=@项:{\"名\":\"a\",\"数\":\"abc\"}\nD%ok%|\n原,ok=@项:{\"名\":\"a\",\"数\":1}\nE%ok%\n";
    assert_eq!(run_src(src), "AfalseBfalse||Cfalse||Dfalse|Etrue");
}

#[test]
fn if_nested_blocks() {
    let src = "[f]main\na:1\n如果:%a%==1\n    外真\n    如果:\n        内真\n    否则\n        内否\n    如果尾\n    尾内\n否则\n    外否\n如果尾\n尾外\n";
    assert_eq!(run_src(src), "外真内真尾内尾外");
}

#[test]
fn if_inside_loop() {
    let src = "[f]main\n循环:i=4\n    如果:%i%==2\n        命中\n    如果尾\n    %i%\n结束\n";
    assert_eq!(run_src(src), "01命中23");
}

#[test]
fn if_return_stops_entry() {
    let src = "\n[f]main\nx:1\n如果:%x%==1\n    是\n    返回\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "是");
}

#[test]
fn return_at_branch_end_halts_instead_of_continuing_loop() {
    let src = "\n[f]main\n循环:i=5\n    第%i%\n    如果:%i%==2\n        返回\n    如果尾\n结束\n尾部\n";
    assert_eq!(run_src(src), "第0第1第2");
}

#[test]
fn nested_if_inside_else() {
    let src = "[f]main\nx:1\n如果:%x%==9\n    A\n否则\n    如果:\n        B\n    如果尾\n    C\n如果尾\nD\n";
    assert_eq!(run_src(src), "BCD");
}

#[test]
fn indented_comments_are_not_output() {
    let src = "\n[f]main\n如果:\n    // 注释\n    命中\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "命中尾部");
}

#[test]
fn try_block() {
    nebula::init();
    let src = "[f]main\ntry=错:\n    $报错 出错了$\n    不应输出\n结束\n尾部\n捕获=%错%|尾\n";
    assert_eq!(run_src(src), "尾部捕获=出错了|尾");
}

#[test]
fn try_then_if_block() {
    nebula::init();
    let src = "[f]main\ntry=错:\n    $报错 内层$\n结束\n后续\n如果:\n    命中\n如果尾\n尾部\n捕获=%错%|尾\n";
    assert_eq!(run_src(src), "后续命中尾部捕获=内层|尾");
}

#[test]
fn formatter_keeps_try_block() {
    nebula::init();
    let src = "\n[f]main\ntry=错:\n    语句\n结束\n尾部\n";
    let formatted = nebula::toolkit::format::format_dic(src);
    assert!(formatted.contains("    语句"), "formatted: {formatted:?}");
    assert_eq!(run_src(&formatted), "语句尾部");
    assert_eq!(nebula::toolkit::format::format_dic(&formatted), formatted);
}

#[test]
fn loop_block() {
    let src = "\n[f]main\n结果:\n循环:i=3\n    结果:%结果%%i%\n结束\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部012");
}

#[test]
fn nested_loop_block() {
    let src = "[f]main\n结果:\n循环:外=1~3\n    循环:内=1~3\n        结果:%结果%%外%%内%\n    结束\n结束\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部11122122");
}

#[test]
fn formatter_keeps_loop_block() {
    let src = "\n[f]main\n结果:\n循环:i=2\n    结果:%结果%%i%\n结束\n尾部\n%结果%\n";
    let formatted = nebula::toolkit::format::format_dic(src);
    assert!(
        formatted.contains("    结果:%结果%%i%"),
        "formatted: {formatted:?}"
    );
    assert_eq!(run_src(&formatted), "尾部01");
    assert_eq!(nebula::toolkit::format::format_dic(&formatted), formatted);
}

#[test]
fn foreach_block() {
    let src = "\n[f]main\n数据::[\"a\",\"b\"]\n遍历:k,v=%数据%\n    %v%\n结束\n尾部\n";
    assert_eq!(run_src(src), "ab尾部");
}

#[test]
fn while_block() {
    let src = "[f]main\ni:0\n结果:\n条件循环:%i%<3\n    i:$计算 %i% + 1$\n    结果:%结果%%i%\n结束\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部123");
}

#[test]
fn dead_loop_block() {
    let src = "[f]main\ni:0\n结果:\n条件循环:\n    i:$计算 %i% + 1$\n    结果:%结果%%i%\n    如果:%i%>=3\n        >终止循环\n    如果尾\n结束\n尾部\n%结果%\n";
    assert_eq!(run_src(src), "尾部123");
}

#[test]
fn func_block() {
    let src = "\n[f]main\n问候:[函数]\n    你好%触发词%\n结束\n$问候 世界$\n";
    assert_eq!(run_src(src), "你好问候 世界");
}

#[test]
fn async_func_call() {
    let src = "\n[f]main\n问候:[函数]\n    你好\n结束\n#:$问候$\n尾部\n";
    assert_eq!(run_src(src), "尾部");
}

#[test]
fn formatter_keeps_json_and_func_blocks() {
    let src = "[f]main\nobj:{\n    \"x\": 1\n}\n结果:[函数]\n    甲\n结束\n%obj%|$结果$\n";
    let formatted = nebula::toolkit::format::format_dic(src);
    assert!(formatted.contains("    \"x\": 1"), "formatted: {formatted:?}");
    assert!(formatted.contains("    甲"), "formatted: {formatted:?}");
    assert_eq!(run_src(&formatted), "{\"x\":1}|甲");
    assert_eq!(nebula::toolkit::format::format_dic(&formatted), formatted);
}

#[test]
fn false_skips_block() {
    let src = "\n[f]main\nx:2\n如果:%x%==1\n    甲\n    乙\n如果尾\n尾部\n";
    assert_eq!(run_src(src), "尾部");
}

#[test]
fn dead_loop_with_counter() {
    let src = "[f]main\ni:0\n条件循环:\n    i:$计算 %i% + 1$\n    第%i%轮\n    如果:%i% >= 3\n        >终止循环\n    如果尾\n结束\n";
    assert_eq!(run_src(src), "第1轮第2轮第3轮");

    let src = "\n[f]main\n开关:false\n条件循环:%开关%\n    不应输出\n结束\n";
    assert_eq!(run_src(src), "");
}

/// 缩进诊断（NEB0011）。
fn indent_issues(lines: &[&str]) -> Vec<String> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let bv = nebula::lang::parser::build_dic("t.n", &owned);
    bv.warnings
        .iter()
        .filter(|w| w.code == "NEB0011")
        .map(|w| w.text.clone())
        .collect()
}

/// 文件末尾的块按隐式收尾：判断块不写 `如果尾` 也不报块结构错误。
#[test]
fn trailing_if_block_closes_at_file_end() {
    let w = indent_issues(&["[f]main", "如果:1==1", "尾部"]);
    assert!(w.is_empty(), "文件末尾的判断块应按隐式收尾，实际：{:?}", w);
}

/// 文件末尾判断块写全 `如果尾` 后正常执行；省略 `如果尾` 也按隐式收尾正常执行。
#[test]
fn trailing_if_block_with_endif_runs_body() {
    let src = "\n[f]main\nx:1\n如果:%x%==1\n    是\n如果尾\n";
    assert_eq!(run_src(src), "是");

    let src = "\n[f]main\nx:2\n如果:%x%==1\n    甲\n否则\n    乙\n如果尾\n";
    assert_eq!(run_src(src), "乙");

    let open = indent_issues(&["[f]main", "x:1", "如果:%x%==1", "    是"]);
    assert!(
        open.is_empty(),
        "文件末尾省略 `如果尾` 不应报错，实际：{:?}",
        open
    );
}

#[test]
fn valid_code_has_no_indent_issues() {
    let w = indent_issues(&[
        "[f]main",
        "如果:",
        "甲",
        "如果:1==1",
        "乙",
        "否则",
        "丙",
        "如果尾",
        "如果尾",
        "尾部",
    ]);
    assert!(w.is_empty(), "有效代码不应报错，实际：{:?}", w);
}

#[test]
fn ignores_leaf_block_indent() {
    let w = indent_issues(&[
        "[f]main",
        "如果:",
        "a:{",
        "    \"k\": 1",
        "}",
        "如果尾",
        "尾部",
    ]);
    assert!(w.is_empty(), "JSON 框内部缩进应自由，实际：{:?}", w);
}

/// 折叠闭合：`如果尾xN` 等于连写 N 个 `如果尾`。
#[test]
fn folded_if_close() {
    let src = "\n[f]main\nx:1\n如果:%x%==1\n    一\n    如果:%x%==1\n        二\n        如果:%x%==1\n            三\n        如果尾x3\n尾部\n";
    assert_eq!(run_src(src), "一二三尾部");
}

/// 折叠闭合：全角 `×` 与半角 `x` 等价。
#[test]
fn folded_if_close_fullwidth() {
    let src = "\n[f]main\n如果:1==1\n    甲\n    如果:1==1\n        乙\n    如果尾×2\n尾部\n";
    assert_eq!(run_src(src), "甲乙尾部");
}

/// 折叠闭合：`结束xN` 等于连写 N 个 `结束`。
#[test]
fn folded_end_close() {
    let src = "\n[f]main\n循环:i=2\n    循环:j=2\n        循环:k=2\n            %i%%j%%k%\n        结束x3\n尾部\n";
    assert_eq!(run_src(src), "000001010011100101110111尾部");
}

/// 折叠闭合：次数超过已打开块数时报错，而不是静默吞掉。
#[test]
fn folded_close_overflow_reports_error() {
    let src = "[f]main\n如果:1==1\n    甲\n如果尾x2\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        warns
            .iter()
            .any(|w| w.level == "error" && w.text.contains("折叠次数过多")),
        "应报折叠次数过多，实际：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, &w.level, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 判断块没闭合、中间也没有空行就写下一个词条头：词条会被并进块里，运行期不存在（NEB0089）。
#[test]
fn entry_head_inside_unclosed_block_is_reported() {
    let src = "\n[f]甲\n如果:1==2\n    内\n[函数]乙\n乙内\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0089" && w.line == 5),
        "应在第 5 行报 NEB0089，实际：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, w.line, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 未闭合的块遇到空行后紧跟下一个词条头：空行处词条结束，块隐式收尾，后续词条正常注册。
#[test]
fn blank_line_before_entry_head_closes_unclosed_block() {
    let src = "\n[f]甲\n如果:1==2\n    内\n\n[函数]乙\n乙内\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns
            .iter()
            .any(|w| w.code == "NEB0089" || w.code == "NEB0114"),
        "空行后接词条头应按隐式收尾处理，实际：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, w.line, &w.text))
            .collect::<Vec<_>>()
    );
    let d = nebula::NebulaDic::from_text("t.n", src);
    assert_eq!(nebula::dic_run(&d, "甲"), "");
    assert_eq!(nebula::dic_run(&d, "乙"), "乙内");
}

/// 块正常闭合时不应误报 NEB0089。
#[test]
fn closed_block_before_entry_head_is_clean() {
    let src = "\n[f]甲\n如果:1==2\n    内\n如果尾\n\n[函数]乙\n乙内\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0089"),
        "正常闭合不应报 NEB0089，实际：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, w.line, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 文件末尾的块（判断 / 循环）省略闭合行按隐式收尾：不报诊断，正文照常执行。
#[test]
fn trailing_block_without_closer_is_implicitly_closed() {
    let src = "\n[f]main\n如果:1==1\n    内\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0011"),
        "文件末尾省略 `如果尾` 不应报块结构错误，实际：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, &w.level, &w.text))
            .collect::<Vec<_>>()
    );
    assert_eq!(run_src(src), "内");

    let src = "\n[f]main\n循环:i=2\n    %i%\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0011"),
        "文件末尾省略 `结束` 不应报块结构错误，实际：{:?}",
        warns
            .iter()
            .map(|w| (&w.code, &w.level, &w.text))
            .collect::<Vec<_>>()
    );
    assert_eq!(run_src(src), "01");
}

/// 创建对象赋值之后的调用按对象层次缩进；格式化幂等。
#[test]
fn formatter_indents_calls_under_object_assign() {
    let src = "[f]main\n页面:$创建窗口 主页$\n$页面.设置标题 标题$\n页头:$页面.创建布局 nebula-header$\n$页头.设置动画 淡入$\n$页面.获取$\n尾部\n";
    let formatted = nebula::toolkit::format::format_dic(src);
    assert!(
        formatted.contains("\n    $页面.设置标题 标题$"),
        "formatted: {formatted:?}"
    );
    assert!(
        formatted.contains("\n        $页头.设置动画 淡入$"),
        "formatted: {formatted:?}"
    );
    // 页头回退到页面这一层，页面获取再回到顶层。
    assert!(
        formatted.contains("\n    $页面.获取$\n尾部"),
        "formatted: {formatted:?}"
    );
    assert_eq!(nebula::toolkit::format::format_dic(&formatted), formatted);
}

/// 创建对象赋值下的缩进只影响排版，不报块结构错误。
#[test]
fn object_assign_indent_is_not_block_error() {
    let src = "[f]main\n卡片:$创建窗口 主页$\n    $卡片.设置标题 标题$\n    $卡片.设置文本 说明 弱化$\n尾部\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0011"),
        "对象缩进不应报块结构错误：{:?}",
        warns.iter().map(|w| (&w.code, w.line, &w.text)).collect::<Vec<_>>()
    );
}

/// 缩进只影响排版：任意缩进都不告警，也不影响实际运行。
#[test]
fn stray_indent_is_allowed_and_still_runs() {
    let src = "[f]main\na:1\n    b:2\n%a%%b%\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).unwrap();
    assert!(
        !warns.iter().any(|w| w.code == "NEB0011"),
        "缩进不应产生诊断：{:?}",
        warns.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
    assert_eq!(run_src(src), "12");
}

