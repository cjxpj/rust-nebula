//! 统一 number：BigDecimal 精确运算与除零报错。
use std::sync::Mutex;

use nebula::{dic_run, init, NebulaDic};

static LOCK: Mutex<()> = Mutex::new(());

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("numeric_limits.n", src);
    dic_run(&d, "main")
}

#[test]
fn large_integer_literals_preserve_decimal() {
    let out = run("\n[f]main\na:9223372036854775807\n%a%\n");
    assert_eq!(out.trim(), "9223372036854775807", "输出={out:?}");
}

#[test]
fn integer_overflow_no_longer_errors() {
    let out = run("\n[f]main\na:9223372036854775807\na+:1\n%a%\n");
    assert_eq!(out.trim(), "9223372036854775808", "输出={out:?}");
}

#[test]
fn multiply_overflow_is_not_reported() {
    let out = run("\n[f]main\na:9223372036854775807\ntry=错:\n    a*:2\n结束\n%a%|%错%\n");
    assert!(out.starts_with("18446744073709551614|"), "输出={out:?}");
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
fn decimal_arithmetic_is_exact_and_huge_power_is_not_inf() {
    assert_eq!(run("\n[f]main\na:[0.1+0.2]\n%a%\n").trim(), "0.3");
    let out = run("\n[f]main\na:[2^4294967295]\n%a%\n");
    assert!(out.contains("幂运算结果超出范围"), "输出={out:?}");
    assert!(!out.contains("Inf"), "输出={out:?}");
}

#[test]
fn precision_context_controls_division() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(run("\n[f]main\n$设置数值精度 5 half_up$\n").is_empty());
    assert_eq!(run("\n[f]main\n$计算 1 除 3$\n").trim(), "0.33333");
    assert_eq!(
        run("\n[f]main\n$数值精度$\n").trim(),
        "{\"精度\":5,\"舍入\":\"half_up\"}"
    );
    let _ = run("\n[f]main\n$设置数值精度 100 half_even$\n");
}

#[test]
fn json_roundtrip_preserves_decimal_precision() {
    let src = "\n[f]main\nj:{\"小数\":12345678901234567890.12345678901234567891,\"大整数\":184467440737095516160000000000000000001}\n%j%\n";
    let out = run(src);
    assert!(
        out.contains("12345678901234567890.12345678901234567891"),
        "输出={out:?}"
    );
    assert!(
        out.contains("184467440737095516160000000000000000001"),
        "输出={out:?}"
    );
}

#[test]
fn string_concatenation_is_not_treated_as_overflow() {
    let out = run("\n[f]main\na:abc\na+:1\n%a%\n");
    assert_eq!(out.trim(), "abc1", "输出={out:?}");
}
