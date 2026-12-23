use nebula::lang::diagnostic::code;
use nebula::lang::ir::{ir_to_nebula, nebula_to_ir};
use nebula::lang::parser::build_dic;
use nebula::{dic_run, NebulaDic};

fn run(src: &str, trigger: &str) -> String {
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, trigger)
}

#[test]
fn if_block_allows_blank_lines() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn nested_blocks_allow_blank_lines() {
    let src = "\n[f]main\n如果:\n    循环:i=2\n\n        第%i%次\n    结束\n结束\n";
    assert_eq!(run(src, "main"), "第0次第1次");
}

#[test]
fn text_block_keeps_blank_line() {
    let src = "\n[f]main\na:\"\"\"\n甲\n\n乙\n\"\"\"\n%a%\n";
    assert_eq!(run(src, "main"), "甲\n\n乙");
}

#[test]
fn json_block_allows_blank_line() {
    let src = "\n[f]main\na:{\n\"x\":1,\n\n\"y\":2\n}\n%a%\n";
    assert_eq!(run(src, "main"), "{\"x\":1,\"y\":2}");
}

#[test]
fn blank_after_closed_block_still_starts_new_entry() {
    let src = "\n[f]main\n如果:\n    甲\n\n结束\nSecond\n乙\n";
    assert_eq!(run(src, "main"), "甲");
    assert_eq!(run(src, "Second"), "乙");
}

#[test]
fn header_block_allows_blank_line() {
    let src = "如果:\n    a:甲\n\n    b:乙\n\n结束\n[f]main\n%a%%b%\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn formatter_preserves_blank_lines_inside_blocks() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n";
    let out = nebula::toolkit::format::format_dic(src);
    let lines: Vec<&str> = out.lines().collect();
    let ai = lines
        .iter()
        .position(|l| l.trim() == "甲")
        .unwrap_or_else(|| panic!("缺少甲：{:?}", out));
    assert_eq!(
        lines.get(ai + 1).map(|l| l.trim()),
        Some(""),
        "空行丢失：{:?}",
        out
    );
    assert_eq!(
        lines.get(ai + 2).map(|l| l.trim()),
        Some("乙"),
        "乙应紧跟空行：{:?}",
        out
    );
    assert_eq!(run(&out, "main"), "甲乙");
}

#[test]
fn ir_keeps_block_with_blank_lines_in_one_entry() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n";
    let ir = nebula::lang::ir::nebula_to_ir(src);
    assert_eq!(ir.entries.len(), 1, "entries: {:?}", ir.entries);
}

#[test]
fn multiple_consecutive_blank_lines_inside_block() {
    let src = "\n[f]main\n如果:\n    甲\n\n\n\n    乙\n结束\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn blank_lines_at_block_edges() {
    let src = "\n[f]main\n循环:i=2\n\n    第%i%次\n\n结束\n";
    assert_eq!(run(src, "main"), "第0次第1次");
}

#[test]
fn sibling_blocks_separated_by_blank_inside_outer() {
    let src = "\n[f]main\n如果:\n    如果:\n        A\n\n    结束\n    如果:\n        B\n    结束\n结束\n";
    assert_eq!(run(src, "main"), "AB");
}

#[test]
fn whitespace_only_line_inside_block_is_blank() {
    let src = "\n[f]main\n如果:\n    甲\n   \n    乙\n结束\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn crlf_blank_line_inside_block() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn match_block_allows_blank_lines() {
    let src = "\n[f]main\n匹配:2\n    如果是:1\n        一\n    如果是:2\n        二\n\n        二后\n    否则\n        其他\n结束\n";
    assert_eq!(run(src, "main"), "二二后");
}

#[test]
fn foreach_block_allows_blank_lines() {
    let src = "\n[f]main\n列表::[\"a\",\"b\"]\n遍历:k,v=%列表%\n\n    %k%:%v%\n结束\n";
    assert_eq!(run(src, "main"), "0:a1:b");
}

#[test]
fn text_block_with_separator_keeps_blank_line() {
    let src = "\n[f]main\na:\"\"\"-\n甲\n\n乙\n\"\"\"\n%a%\n";
    assert_eq!(run(src, "main"), "甲--乙");
}

#[test]
fn raw_text_block_keeps_blank_line() {
    let src = "\n[f]main\n'''\n甲\n\n乙\n'''\n";
    assert_eq!(run(src, "main"), "甲\n\n乙");
}

#[test]
fn try_block_allows_blank_line() {
    let src = "\n[f]main\ntry=错:\n    甲\n\n    乙\n结束\n%错%|成功\n";
    assert_eq!(run(src, "main"), "甲乙|成功");
}

#[test]
fn exec_func_block_allows_blank_line() {
    let src = "\n[f]main\n函数框:[函数]\n    甲\n\n    乙\n结束\n$函数框$\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn function_entry_allows_blank_line() {
    let src = "\n[函数]做事\n如果:\n    甲\n\n    乙\n\n结束\n[f]main\n$做事$\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn class_method_allows_blank_line() {
    let src = "\n[函数:演示]new 参数1\n演示.值:%参数1%\n\n[函数:演示]方法\n如果:\n    甲\n\n    乙\n\n结束\n[f]main\na:new $演示 x$\n$a.方法$\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn unclosed_block_extends_to_eof_across_blank() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn header_block_with_nested_blank_lines() {
    let src = "如果:\n\n    循环:i=2\n        a:第%i%次\n\n    结束\n结束\n[f]main\n%a%\n";
    assert_eq!(run(src, "main"), "第1次");
}

#[test]
fn header_entry_warning_survives_block_internal_blank() {
    let lines: Vec<String> = ["如果:", "    a:1", "", "    b:2", "[函数]x"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        bv.warnings
            .iter()
            .any(|w| w.code == code::HEADER_ENTRY_DEF && w.line == 5),
        "应告警第 5 行头部定义：{:?}",
        bv.warnings
    );
}

#[test]
fn loop_diagnostic_survives_block_internal_blank() {
    let lines: Vec<String> = ["[f]main", "如果:", "    循环:i", "", "        正文"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        bv.warnings
            .iter()
            .any(|w| w.code == code::LOOP_COUNT_REQUIRED && w.line == 3),
        "应告警第 3 行循环次数：{:?}",
        bv.warnings
    );
}

#[test]
fn formatter_is_idempotent_with_nested_blank_lines() {
    let src = "\n[f]main\n如果:\n    循环:i=2\n\n        第%i%次\n    结束\n结束\n";
    let once = nebula::toolkit::format::format_dic(src);
    let twice = nebula::toolkit::format::format_dic(&once);
    assert_eq!(once, twice, "格式化应幂等：\n{:?}\nvs\n{:?}", once, twice);
    assert_eq!(run(&once, "main"), "第0次第1次");
}

#[test]
fn ir_roundtrip_preserves_block_blank_lines() {
    let src = "\n[f]main\n循环:i=2\n\n    第%i%次\n结束\n";
    let ir = nebula_to_ir(src);
    assert_eq!(ir.entries.len(), 1);
    let code = ir_to_nebula(&ir);
    assert_eq!(
        run(&code, "main"),
        "第0次第1次",
        "IR 往返代码：\n{:?}",
        code
    );
}

#[test]
fn indent_block_allows_blank_line() {
    let src = "\n[f]main\n如果:1==1\n    甲\n\n    乙\n结束\n尾部\n";
    assert_eq!(run(src, "main"), "甲乙尾部");
}

#[test]
fn indent_block_blank_before_dedent_still_ends_entry() {
    let src = "\n[f]main\n如果:1==1\n    甲\n\n结束\nSecond\n乙\n";
    assert_eq!(run(src, "main"), "甲");
    assert_eq!(run(src, "Second"), "乙");
}

#[test]
fn indent_block_blank_before_branch_stays_in_block() {
    let src = "\n[f]main\n如果:1==2\n    甲\n\n否则\n    乙\n结束\n尾部\n";
    assert_eq!(run(src, "main"), "乙尾部");
}

#[test]
fn indent_nested_blocks_allow_blank_lines() {
    let src = "\n[f]main\n循环:i=2\n    如果:\n        第%i%次\n\n        完\n    结束\n结束\n";
    assert_eq!(run(src, "main"), "第0次完第1次完");
}

#[test]
fn indent_header_block_allows_blank_line() {
    let src = "如果:\n    a:甲\n\n    b:乙\n\n结束\n[f]main\n%a%%b%\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn formatter_preserves_blank_lines_inside_indent_block() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n尾部\n";
    let out = nebula::toolkit::format::format_dic(src);
    assert!(out.contains("    甲\n\n    乙"), "formatted: {out:?}");
    assert_eq!(run(&out, "main"), "甲乙尾部");
    assert_eq!(nebula::toolkit::format::format_dic(&out), out);
}

#[test]
fn ir_keeps_indent_block_with_blank_lines_in_one_entry() {
    let src = "\n[f]main\n如果:\n    甲\n\n    乙\n结束\n尾部\n";
    let ir = nebula_to_ir(src);
    assert_eq!(ir.entries.len(), 1, "entries: {:?}", ir.entries);
}

/// `$引入` 只在头部生效。删掉某个引入后留下的空行会把头部截断，
/// 后面的 `$引入` 全部掉进正文里静默失效——必须能被诊断出来。
#[test]
fn import_after_header_blank_line_is_reported() {
    let lines: Vec<String> = [
        "*:$引入 配置$",
        "",
        "*:$引入 机器人$",
        "*:$引入 WS$",
        "[f]main",
        "ok",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let bv = build_dic("t.n", &lines);
    let hits: Vec<i64> = bv
        .warnings
        .iter()
        .filter(|w| w.code == code::IMPORT_OUTSIDE_HEADER)
        .map(|w| w.line)
        .collect();
    assert_eq!(hits, vec![3, 4], "应告警第 3、4 行的引入：{:?}", bv.warnings);
}

#[test]
fn import_in_header_is_not_reported() {
    let lines: Vec<String> = ["*:$引入 配置$", "*:$引入 WS$", "", "[f]main", "ok"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        !bv.warnings
            .iter()
            .any(|w| w.code == code::IMPORT_OUTSIDE_HEADER),
        "头部里的引入不应告警：{:?}",
        bv.warnings
    );
}

/// 注释块与文本块里的 `$引入` 是文档内容，不该误报。
#[test]
fn import_in_comment_or_text_block_is_not_reported() {
    let lines: Vec<String> = [
        "[f]main",
        "",
        "/*",
        "*:$引入 示例库$",
        "*/",
        "\"\"\"",
        "*:$引入 也是示例$",
        "\"\"\"",
        "ok",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        !bv.warnings
            .iter()
            .any(|w| w.code == code::IMPORT_OUTSIDE_HEADER),
        "注释/文本块里的引入不应告警：{:?}",
        bv.warnings
    );
}

/// 函数 / 词条正文里的 `$引入` 是运行期引入（如库管理的自启库预热），不是头部漏写，不该报 NEB0025。
#[test]
fn runtime_import_in_entry_body_is_not_reported() {
    let lines: Vec<String> = [
        "*:$引入 配置$",
        "",
        "[函数]启动自启库",
        "    $引入 %库名%$",
        "    异步=任务:$引入 %库名%$",
        "    如果:1==1",
        "        异步=任务2:$引入 %库名%$",
        "    如果尾",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        !bv.warnings
            .iter()
            .any(|w| w.code == code::IMPORT_OUTSIDE_HEADER),
        "正文里的运行期引入不应告警：{:?}",
        bv.warnings
    );
}

/// 头部之外顶层 `$引入` 的告警行号必须按原始源码行号报，不能受块展开丢行影响。
#[test]
fn import_outside_header_reports_original_line_number() {
    let lines: Vec<String> = [
        "*:$引入 配置$",
        "",
        "[f]main",
        "如果:1==1",
        "    ok",
        "如果尾",
        "// 注释",
        "",
        "*:$引入 示例库$",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let bv = build_dic("t.n", &lines);
    let hits: Vec<i64> = bv
        .warnings
        .iter()
        .filter(|w| w.code == code::IMPORT_OUTSIDE_HEADER)
        .map(|w| w.line)
        .collect();
    assert_eq!(hits, vec![9], "告警应落在原始第 9 行：{:?}", bv.warnings);
}
