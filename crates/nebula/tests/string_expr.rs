//! [...] 字符串字面量与转义。
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str, trigger: &str) -> String {
    init();
    let d = NebulaDic::from_text("string_expr.n", src);
    dic_run(&d, trigger)
}

#[test]
fn quoted_string_is_assigned_verbatim() {
    let out = run("\n[f]main\na:[\"hello world\"]\n%a%\n", "main");
    assert_eq!(out.trim(), "hello world", "输出={out:?}");
}

#[test]
fn escapes_are_decoded() {
    let out = run(
        "\n[f]main\na:[\"a\\tb\"]\nb:[\"他说：\\\"你好\\\"\"]\n%a%|%b%\n",
        "main",
    );
    assert_eq!(out.trim(), "a\tb|他说：\"你好\"", "输出={out:?}");
}

#[test]
fn plus_concatenates_text() {
    let out = run(
        "\n[f]main\na:[\"a\" + \"b\"]\nb:[\"中文\" + \"拼接\"]\n%a%|%b%\n",
        "main",
    );
    assert_eq!(out.trim(), "ab|中文拼接", "输出={out:?}");
}

#[test]
fn string_as_function_argument_keeps_spaces() {
    let src = "\n[函数]回声 文本\n%文本%\n\n[f]main\n$回声 [\"x y\"]$\n";
    let out = run(src, "main");
    assert_eq!(out.trim(), "x y", "输出={out:?}");
}

#[test]
fn mixing_text_and_number_reports_arithmetic_error() {
    let out = run("\n[f]main\na:[\"a\" + 1]\n%a%\n", "main");
    assert!(
        out.contains("文本只能使用 + 拼接") || out.contains("文本只能与文本相加"),
        "输出={out:?}"
    );
}

#[test]
fn variable_can_be_concatenated() {
    let out = run("\n[f]main\nname:世界\na:[\"前缀\" + %name%]\n%a%\n", "main");
    assert_eq!(out.trim(), "前缀世界", "输出={out:?}");
}

#[test]
fn json_array_strings_are_not_evaluated() {
    let src = "\n[f]main\n画:[{\"参数\":[\"信息\"]}]\n%画%\n";
    let out = run(src, "main");
    assert!(out.contains("[\"信息\"]"), "输出={out:?}");
}

#[test]
fn comparison_yields_boolean_text() {
    let src = "\n[f]main\na:[1 + 2 * 3 == 7]\nb:[2 > 1 & 3 < 2]\nc:[\"abc\" == \"abc\"]\nd:[\"b\" in \"abc\"]\ne:[\"abc\" ~= \"^a\"]\n%a%|%b%|%c%|%d%|%e%\n";
    let out = run(src, "main");
    assert_eq!(out.trim(), "1|0|1|1|1", "输出={out:?}");
}

#[test]
fn comparison_works_in_if_block() {
    let src = "\n[f]main\n如果:[1 < 2]\n    对\n否则\n    错\n结束\n";
    let out = run(src, "main");
    assert!(out.contains("对") && !out.contains("错"), "输出={out:?}");
}

#[test]
fn unterminated_string_reports_error() {
    let out = run("\n[f]main\na:[\"abc]\n%a%\n", "main");
    assert!(out.contains("字符串未闭合"), "输出={out:?}");
}
