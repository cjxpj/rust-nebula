use nebula::lang::diagnostic::code;
use nebula::lang::parser::build_dic;

/// 收集指定诊断码出现的行号；只关心「有没有报」，不绑定具体文案。
fn warn_lines(lines: &[&str], want: &str) -> Vec<i64> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let bv = build_dic("t.n", &owned);
    bv.warnings
        .iter()
        .filter(|w| w.code == want)
        .map(|w| w.line)
        .collect()
}

#[test]
fn function_definition_in_header_warns() {
    let lines = [
        "[函数]twice 参数1",
        "x:[%参数1%*2]",
        "%x%",
        "",
        "[f]main",
        "%x%",
    ];
    assert_eq!(
        warn_lines(&lines, code::HEADER_ENTRY_DEF),
        vec![1],
        "首行就是词条头时应告警"
    );
}

#[test]
fn leading_blank_line_avoids_warning() {
    let lines = [
        "",
        "[函数]twice 参数1",
        "x:[%参数1%*2]",
        "%x%",
        "",
        "[f]main",
        "%x%",
    ];
    assert!(
        warn_lines(&lines, code::HEADER_ENTRY_DEF).is_empty(),
        "前导空行后不应告警"
    );
}

#[test]
fn comment_in_header_is_ignored() {
    let lines = [
        "// [函数]x 参数1",
        "/* [函数]y */",
        "名字:t",
        "",
        "[f]main",
        "ok",
    ];
    assert!(
        warn_lines(&lines, code::HEADER_ENTRY_DEF).is_empty(),
        "注释内的定义样式不应告警"
    );
}
