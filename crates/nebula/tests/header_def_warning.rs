use nebula::parser::build_dic;

fn warn_texts(lines: &[&str]) -> Vec<String> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let bv = build_dic("t.n", &owned);
    bv.warnings.iter().map(|w| w.text.clone()).collect()
}

#[test]
fn function_definition_in_header_warns() {
    let w = warn_texts(&[
        "[函数]twice(参数1)",
        "x:[%参数1%*2]",
        "%x%",
        "",
        "[f]main",
        "%x%",
    ]);
    assert!(
        w.iter().any(|t| t.contains("词条定义位于文件头部")),
        "应告警头部词条定义，实际：{:?}",
        w
    );
}

#[test]
fn leading_blank_line_avoids_warning() {
    let w = warn_texts(&[
        "",
        "[函数]twice(参数1)",
        "x:[%参数1%*2]",
        "%x%",
        "",
        "[f]main",
        "%x%",
    ]);
    assert!(
        !w.iter().any(|t| t.contains("词条定义位于文件头部")),
        "前导空行后不应告警，实际：{:?}",
        w
    );
}

#[test]
fn comment_in_header_is_ignored() {
    let w = warn_texts(&[
        "// [函数]x(参数1)",
        "/* [函数]y */",
        "名字:t",
        "",
        "[f]main",
        "ok",
    ]);
    assert!(
        !w.iter().any(|t| t.contains("词条定义位于文件头部")),
        "注释内的定义样式不应告警，实际：{:?}",
        w
    );
}
