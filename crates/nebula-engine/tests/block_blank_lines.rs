//! 块内空行回归：所有框支持换行，不再依赖 `#{`…`}#` / `<?n`…`?>`。

use nebula_engine::diagnostic::code;
use nebula_engine::ir::{ir_to_nebula, nebula_to_ir};
use nebula_engine::parser::build_dic;
use nebula_engine::{dic_run, NebulaDic};

/// 本文件部分用例使用旧语法（显式 `如果>` 等）；只在确实含旧块标记时补 `//@Nebula`，
/// 以便 IR 往返产出的新语法源码按默认 Nebula2 执行。
fn legacy(src: &str) -> String {
    let needs_legacy = src.lines().any(|l| {
        let t = l.trim();
        t.starts_with("如果>")
            || t.starts_with("循环>")
            || t.starts_with("遍历>")
            || t.starts_with("匹配>")
            || t.starts_with("JSON>")
            || t.starts_with("判断循环>")
            || t.starts_with("死循环>")
            || t.ends_with(":测试>")
            || t.ends_with(":函数>")
            || t == "如果尾"
            || t.starts_with(">否则")
            || t.starts_with("<如果")
    });
    if !needs_legacy || src.lines().any(|l| l.trim() == "//@Nebula") {
        src.to_string()
    } else {
        format!("//@Nebula\n{src}")
    }
}

fn run(src: &str, trigger: &str) -> String {
    let d = NebulaDic::from_text("t.n", &legacy(src));
    dic_run(&d, trigger)
}

#[test]
fn if_block_allows_blank_lines() {
    let src = "\n[f]main\n如果>1==1\n甲\n\n乙\n<如果\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn nested_blocks_allow_blank_lines() {
    let src = "\n[f]main\n如果>1==1\n循环>i=2\n\n第%i%次\n<循环\n\n<如果\n";
    assert_eq!(run(src, "main"), "第1次第2次");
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
fn new_json_block_allows_blank_line() {
    let src = "\n[f]main\nJSON>{\n\"x\":1,\n\n\"y\":2\n}\n";
    assert_eq!(run(src, "main"), "{\"x\":1,\"y\":2}");
}

#[test]
fn blank_after_closed_block_still_starts_new_entry() {
    let src = "\n[f]main\n如果>1==1\n甲\n<如果\n\nSecond\n乙\n";
    assert_eq!(run(src, "main"), "甲");
    assert_eq!(run(src, "Second"), "乙");
}

#[test]
fn header_block_allows_blank_line() {
    let src = "如果>1==1\na:甲\n\nb:乙\n<如果\n\n[f]main\n%a%%b%\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn formatter_preserves_blank_lines_inside_blocks() {
    let src = legacy("\n[f]main\n如果>1==1\n甲\n\n乙\n<如果\n");
    let out = nebula_engine::format::format_dic(&src);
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
    // 格式化结果仍可执行。
    assert_eq!(run(&out, "main"), "甲乙");
}

#[test]
fn ir_keeps_block_with_blank_lines_in_one_entry() {
    let src = legacy("\n[f]main\n如果>1==1\n甲\n\n乙\n<如果\n");
    let ir = nebula_engine::ir::nebula_to_ir(&src);
    assert_eq!(ir.entries.len(), 1, "entries: {:?}", ir.entries);
}

// ===================== 边界：空行位置与连续空行 =====================

#[test]
fn multiple_consecutive_blank_lines_inside_block() {
    let src = "\n[f]main\n如果>1==1\n甲\n\n\n\n乙\n<如果\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn blank_lines_at_block_edges() {
    // 开启行之后、闭合行之前的空行都属于块内容。
    let src = "\n[f]main\n循环>i=2\n\n第%i%次\n\n<循环\n";
    assert_eq!(run(src, "main"), "第1次第2次");
}

#[test]
fn sibling_blocks_separated_by_blank_inside_outer() {
    // 两个内层块之间的空行位于外层块内，不能把词条切断。
    let src = "\n[f]main\n如果>1==1\n如果>1==1\nA\n<如果\n\n如果>1==1\nB\n<如果\n<如果\n";
    assert_eq!(run(src, "main"), "AB");
}

#[test]
fn whitespace_only_line_inside_block_is_blank() {
    let src = "\n[f]main\n如果>1==1\n甲\n   \n乙\n<如果\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn crlf_blank_line_inside_block() {
    let src = "\r\n[f]main\r\n如果>1==1\r\n甲\r\n\r\n乙\r\n<如果\r\n";
    assert_eq!(run(src, "main"), "甲乙");
}

// ===================== 边界：各类框 =====================

#[test]
fn match_block_allows_blank_lines() {
    let src = "\n[f]main\n匹配>2\n如果:1\n一\n如果:2\n二\n\n二后\n否则\n其他\n<匹配\n";
    assert_eq!(run(src, "main"), "二二后");
}

#[test]
fn foreach_block_allows_blank_lines() {
    let src = "\n[f]main\n列表::[\"a\",\"b\"]\n遍历>k,v=%列表%\n\n%k%:%v%\n<遍历\n";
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
fn old_style_json_block_allows_blank_line() {
    let src = "\n[f]main\nJSON>a={}\nx:=1\n\ny:=2\n<JSON\n%a%\n";
    assert_eq!(run(src, "main"), "{\"x\":1,\"y\":2}");
}

#[test]
fn try_block_allows_blank_line() {
    let src = "\n[f]main\na:测试>\n甲\n\n乙\n<测试\n%a%|成功\n";
    assert_eq!(run(src, "main"), "甲乙|成功");
}

#[test]
fn exec_func_block_allows_blank_line() {
    let src = "\n[f]main\n执行函数>X\n甲\n\n乙\n<函数\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn function_entry_allows_blank_line() {
    let src = "\n[函数]做事\n如果>1==1\n甲\n\n乙\n<如果\n\n[f]main\n$做事$\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn class_method_allows_blank_line() {
    let src = "\n[成员:演示]值\n空\n\n[函数:演示]new(参数1)\n.值:%参数1%\n\n[函数:演示]方法\n如果>1==1\n甲\n\n乙\n<如果\n\n[f]main\na:$new 演示 x$\n$a.方法$\n";
    assert_eq!(run(src, "main"), "甲乙");
}

// ===================== 边界：旧写法与未闭合框 =====================

#[test]
fn legacy_hashbrace_wrapper_still_allows_blank_lines() {
    let src = "\n[f]main #{\n甲\n\n乙\n}#\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn legacy_qmark_wrapper_still_allows_blank_lines() {
    let src = "\n[f]main\n<?n\n甲\n\n乙\n?>\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn unclosed_block_extends_to_eof_across_blank() {
    let src = "\n[f]main\n如果>1==1\n甲\n\n乙\n";
    assert_eq!(run(src, "main"), "甲乙");
}

// ===================== 边界：头部与诊断 =====================

#[test]
fn header_block_with_nested_blank_lines() {
    let src = "如果>1==1\n\n循环>i=2\na:第%i%次\n<循环\n<如果\n\n[f]main\n%a%\n";
    assert_eq!(run(src, "main"), "第2次");
}

#[test]
fn header_entry_warning_survives_block_internal_blank() {
    let lines: Vec<String> = ["//@Nebula", "如果>1==1", "a:1", "", "b:2", "<如果", "[函数]x"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        bv.warnings
            .iter()
            .any(|w| w.code == code::HEADER_ENTRY_DEF && w.line == 7),
        "应告警第 7 行头部定义：{:?}",
        bv.warnings
    );
}

#[test]
fn loop_diagnostic_survives_block_internal_blank() {
    let lines: Vec<String> = ["//@Nebula", "", "[f]main", "如果>1==1", "循环>i", "", "<循环", "<如果"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let bv = build_dic("t.n", &lines);
    assert!(
        bv.warnings
            .iter()
            .any(|w| w.code == code::LOOP_COUNT_REQUIRED && w.line == 5),
        "应告警第 5 行循环次数：{:?}",
        bv.warnings
    );
}

// ===================== 边界：格式化与 IR 往返 =====================

#[test]
fn formatter_is_idempotent_with_nested_blank_lines() {
    let src = legacy("\n[f]main\n如果>1==1\n循环>i=2\n\n第%i%次\n<循环\n\n<如果\n");
    let once = nebula_engine::format::format_dic(&src);
    let twice = nebula_engine::format::format_dic(&once);
    assert_eq!(once, twice, "格式化应幂等：\n{:?}\nvs\n{:?}", once, twice);
    assert_eq!(run(&once, "main"), "第1次第2次");
}

#[test]
fn ir_roundtrip_preserves_block_blank_lines() {
    let src = "\n[f]main\n如果>1==1\n循环>i=2\n\n第%i%次\n<循环\n<如果\n";
    let ir = nebula_to_ir(src);
    assert_eq!(ir.entries.len(), 1);
    let code = ir_to_nebula(&ir);
    assert_eq!(run(&code, "main"), "第1次第2次", "IR 往返代码：\n{:?}", code);
}

// ===================== Nebula2（默认缩进语法）块内空行 =====================

#[test]
fn indent_block_allows_blank_line() {
    let src = "\n[f]main\n如果:1==1\n    甲\n\n    乙\n尾部\n";
    assert_eq!(run(src, "main"), "甲乙尾部");
}

#[test]
fn indent_block_blank_before_dedent_still_ends_entry() {
    let src = "\n[f]main\n如果:1==1\n    甲\n\nSecond\n乙\n";
    assert_eq!(run(src, "main"), "甲");
    assert_eq!(run(src, "Second"), "乙");
}

#[test]
fn indent_block_blank_before_branch_stays_in_block() {
    let src = "\n[f]main\n如果:1==2\n    甲\n\n否则\n    乙\n尾部\n";
    assert_eq!(run(src, "main"), "乙尾部");
}

#[test]
fn indent_nested_blocks_allow_blank_lines() {
    let src = "\n[f]main\n循环:i=2\n    如果:1==1\n        第%i%次\n\n        完\n";
    assert_eq!(run(src, "main"), "第1次完第2次完");
}

#[test]
fn indent_header_block_allows_blank_line() {
    let src = "如果:1==1\n    a:甲\n\n    b:乙\n\n[f]main\n%a%%b%\n";
    assert_eq!(run(src, "main"), "甲乙");
}

#[test]
fn formatter_preserves_blank_lines_inside_indent_block() {
    let src = "\n[f]main\n如果:1==1\n    甲\n\n    乙\n尾部\n";
    let out = nebula_engine::format::format_dic(src);
    assert!(out.contains("    甲\n\n    乙"), "formatted: {out:?}");
    assert_eq!(run(&out, "main"), "甲乙尾部");
    assert_eq!(nebula_engine::format::format_dic(&out), out);
}

#[test]
fn ir_keeps_indent_block_with_blank_lines_in_one_entry() {
    let src = "\n[f]main\n如果:1==1\n    甲\n\n    乙\n尾部\n";
    let ir = nebula_to_ir(src);
    assert_eq!(ir.entries.len(), 1, "entries: {:?}", ir.entries);
}
