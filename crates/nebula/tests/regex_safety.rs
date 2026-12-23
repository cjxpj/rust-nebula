//! S10 正则安全回归：模式/输入上限、替换次数与输出上限、命名组。

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("regex_safety.n", src);
    dic_run(&d, "main")
}

#[test]
fn regex_all_returns_every_match() {
    let out = run("[f]main\n$正则全部 \\d+ \"a1b22c333\"$");
    let v: serde_json::Value = serde_json::from_str(out.trim()).expect("应返回 JSON 数组");
    assert_eq!(v, serde_json::json!(["1", "22", "333"]), "输出={out:?}");
    let empty = run("[f]main\n$正则全部 z+ abc$");
    assert_eq!(empty.trim(), "[]", "无匹配应返回空数组");
}

#[test]
fn regex_all_rejects_oversized_pattern_and_errors() {
    let out = run(&format!(
        "[f]main\n$正则全部 {} abc$",
        "a".repeat(nebula::base::regex_util::MAX_PATTERN_BYTES + 1)
    ));
    assert!(
        out.contains("上限") || out.contains("过长") || out.contains("正则"),
        "超长模式应报错：{out:?}"
    );
}

#[test]
fn named_captures_are_returned_as_object() {
    let out = run(
        "[f]main\n$正则命名 (?P<year>\\d{4})-(?P<month>\\d{2}) 2026-10$",
    );
    let v: serde_json::Value = serde_json::from_str(out.trim()).expect("命名组应返回 JSON 对象");
    assert_eq!(v["year"], "2026", "输出={out:?}");
    assert_eq!(v["month"], "10", "输出={out:?}");
}

#[test]
fn named_captures_report_error_when_no_match() {
    let out = run("[f]main\n$正则命名 (?P<x>a) b$");
    assert!(
        out.contains("正则命名：无匹配"),
        "无匹配应抛可捕获错误：{out:?}"
    );
}

#[test]
fn invalid_pattern_keeps_legacy_empty_result() {
    let out = run("[f]main\n$正则 ( a$");
    assert!(out.trim().is_empty(), "输出={out:?}");
}

#[test]
fn json_regex_pattern_is_size_bounded() {
    let pattern = "a".repeat(nebula::base::regex_util::MAX_PATTERN_BYTES + 1);
    let src = format!("[f]main\n$JSON正则查找文本 {{}} {} $", pattern);
    let out = run(&src);
    assert_eq!(out.trim(), "-1", "输出={out:?}");
}

#[test]
fn explicit_replacement_count_runs_when_unlimited() {
    // 默认 REGEX_MAX_REPLACEMENTS = 0 表示不限制；显式次数照常执行。
    let out = run("[f]main\n$正则替换 a a b 10001$");
    assert_eq!(out.trim(), "b", "输出={out:?}");
}

#[test]
fn replace_all_is_unlimited_by_default() {
    // 默认不限制替换次数：一万次替换应完整执行。
    let src = "a".repeat(10_001);
    let out = run(&format!("[f]main\n$正则替换 {src} a b$"));
    assert_eq!(out.trim().len(), 10_001, "输出长度={}", out.trim().len());
    assert!(out.trim().chars().all(|c| c == 'b'), "输出={out:?}");
}
