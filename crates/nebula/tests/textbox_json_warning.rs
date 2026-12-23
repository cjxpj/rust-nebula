use nebula::lang::parser::build_dic;

fn warn_texts(lines: &[&str]) -> Vec<String> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    build_dic("t.n", &owned)
        .warnings
        .iter()
        .map(|w| w.text.clone())
        .collect()
}

#[test]
fn json_array_in_text_box_warns() {
    let w = warn_texts(&[
        "[f]main",
        "a:\"\"\"",
        "[{\"x\":1},{\"y\":2}]",
        "\"\"\"",
        "%a%",
    ]);
    assert!(
        w.iter()
            .any(|t| t.contains("合法 JSON") && t.contains("`a:[`")),
        "应告警并建议 a:[，实际：{:?}",
        w
    );
}

#[test]
fn json_object_in_text_box_warns() {
    let w = warn_texts(&["[f]main", "a:\"\"\"", "{\"x\":1}", "\"\"\"", "%a%"]);
    assert!(
        w.iter()
            .any(|t| t.contains("合法 JSON") && t.contains("`a:{`")),
        "应告警并建议 a:{{，实际：{:?}",
        w
    );
}

#[test]
fn sql_in_text_box_does_not_warn() {
    let w = warn_texts(&[
        "[f]main",
        "c:\"\"\"",
        "SELECT name FROM users",
        "\"\"\"",
        "%c%",
    ]);
    assert!(
        !w.iter().any(|t| t.contains("合法 JSON")),
        "SQL 不应告警，实际：{:?}",
        w
    );
}

#[test]
fn text_box_with_interpolation_does_not_warn() {
    let w = warn_texts(&["[f]main", "a:\"\"\"", "{\"x\":\"%变量%\"}", "\"\"\"", "%a%"]);
    assert!(
        !w.iter().any(|t| t.contains("合法 JSON")),
        "含插值不应告警，实际：{:?}",
        w
    );
}

#[test]
fn bare_output_json_text_box_does_not_warn() {
    let w = warn_texts(&["[f]main", "\"\"\"", "{\"x\":1}", "\"\"\"", "ok"]);
    assert!(
        !w.iter().any(|t| t.contains("合法 JSON")),
        "输出框不应告警，实际：{:?}",
        w
    );
}

#[test]
fn json_text_box_in_block_comment_does_not_warn() {
    let w = warn_texts(&[
        "[f]main",
        "/*",
        "a:\"\"\"",
        "{\"x\":1}",
        "\"\"\"",
        "*/",
        "ok",
    ]);
    assert!(
        !w.iter().any(|t| t.contains("合法 JSON")),
        "块注释内不应告警，实际：{:?}",
        w
    );
}
