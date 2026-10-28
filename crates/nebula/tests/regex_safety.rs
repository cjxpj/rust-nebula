//! S10 正则安全回归：模式/输入上限、替换次数与输出上限、命名组。

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("regex_safety.n", src);
    dic_run(&d, "main")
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
fn named_captures_return_null_when_no_match() {
    let out = run("[f]main\n$正则命名 (?P<x>a) b$");
    assert_eq!(out.trim(), "null", "输出={out:?}");
}

#[test]
fn invalid_pattern_keeps_legacy_empty_result() {
    let out = run("[f]main\n$正则 ( a$");
    assert!(out.trim().is_empty(), "输出={out:?}");
}

#[test]
fn json_regex_pattern_is_size_bounded() {
    let pattern = "a".repeat(nebula::regex_util::MAX_PATTERN_BYTES + 1);
    let src = format!("[f]main\n$JSON正则查找文本 {{}} {} $", pattern);
    let out = run(&src);
    assert_eq!(out.trim(), "-1", "输出={out:?}");
}

#[test]
fn explicit_replacement_count_is_capped() {
    let out = run("[f]main\n$正则替换 a a b 10001$");
    assert!(out.contains("替换次数过多"), "输出={out:?}");
}

#[test]
fn replace_all_is_capped() {
    let src = "a".repeat(10_001);
    let out = run(&format!("[f]main\n$正则替换 {src} a b$"));
    assert!(out.contains("替换次数过多"), "输出={out:?}");
}
