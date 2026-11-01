//! L5：整数受检算术与除零。
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("numeric_limits.n", src);
    dic_run(&d, "main")
}

#[test]
fn overflow_is_catchable_by_try() {
    let out = run(
        "\n[f]main\na:9223372036854775807\ntry 错:\n    a+:1\n结束\n捕获=%错%\n",
    );
    assert!(out.contains("算术溢出"), "输出={out:?}");
    assert!(!out.contains("9223372036854776000"), "不应静默转浮点：{out:?}");
}

#[test]
fn overflow_without_try_reports_error() {
    let out = run("\n[f]main\na:9223372036854775807\na+:1\n不应输出\n");
    assert!(out.contains("算术溢出"), "输出={out:?}");
    assert!(!out.contains("不应输出"), "出错后应停止：{out:?}");
}

#[test]
fn multiply_overflow_is_reported() {
    let out = run("\n[f]main\na:9223372036854775807\ntry 错:\n    a*:2\n结束\n%错%\n");
    assert!(out.contains("算术溢出"), "输出={out:?}");
}

#[test]
fn division_by_zero_is_reported() {
    let out = run("\n[f]main\na:10\ntry 错:\n    a/:0\n结束\n%错%\n");
    assert!(out.contains("除零"), "输出={out:?}");
}

#[test]
fn normal_large_integer_still_works() {
    let out = run("\n[f]main\na:9223372036854775806\na+:1\n%a%\n");
    assert_eq!(out.trim(), "9223372036854775807", "输出={out:?}");
}

#[test]
fn string_concatenation_is_not_treated_as_overflow() {
    let out = run("\n[f]main\na:abc\na+:1\n%a%\n");
    assert_eq!(out.trim(), "abc1", "输出={out:?}");
}
