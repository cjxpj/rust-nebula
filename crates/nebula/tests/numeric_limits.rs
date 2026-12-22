//! 统一 number：f64 精度契约与除零报错。
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("numeric_limits.n", src);
    dic_run(&d, "main")
}

#[test]
fn large_integer_literals_round_to_binary64() {
    let out = run("\n[f]main\na:9223372036854775807\n%a%\n");
    assert_eq!(out.trim(), "9223372036854775808", "输出={out:?}");
}

#[test]
fn integer_overflow_no_longer_errors() {
    let out = run("\n[f]main\na:9223372036854775807\na+:1\n%a%\n");
    assert_eq!(out.trim(), "9223372036854775808", "输出={out:?}");
}

#[test]
fn multiply_overflow_is_not_reported() {
    let out = run("\n[f]main\na:9223372036854775807\ntry=错:\n    a*:2\n结束\n%a%|%错%\n");
    assert!(out.starts_with("18446744073709551616|"), "输出={out:?}");
}

#[test]
fn division_by_zero_is_reported() {
    let out = run("\n[f]main\na:10\ntry=错:\n    a/:0\n结束\n%错%\n");
    assert!(out.contains("除零"), "输出={out:?}");
}

#[test]
fn normal_large_integer_still_works() {
    let out = run("\n[f]main\na:9007199254740991\na+:0\n%a%\n");
    assert_eq!(out.trim(), "9007199254740991", "输出={out:?}");
}

#[test]
fn string_concatenation_is_not_treated_as_overflow() {
    let out = run("\n[f]main\na:abc\na+:1\n%a%\n");
    assert_eq!(out.trim(), "abc1", "输出={out:?}");
}
