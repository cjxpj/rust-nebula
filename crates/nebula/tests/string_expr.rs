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

#[test]
fn escaped_brackets_are_literal() {
    // 输出行：`\[` / `\]` 还原成字面方括号，且不参与算术求值。
    let out = run("\n[f]main\n文本\\[\\]\n和\\[1+2\\]\n", "main");
    assert_eq!(out, "文本[]和[1+2]", "输出={out:?}");

    // 赋值：右值里的转义方括号存成纯文本。
    let out = run("\n[f]main\n甲:a\\[1+2\\]\n%甲%\n", "main");
    assert_eq!(out.trim(), "a[1+2]", "输出={out:?}");

    // 未转义的方括号仍按算术求值。
    let out = run("\n[f]main\n[1+2]\n", "main");
    assert_eq!(out.trim(), "3", "输出={out:?}");

    // 只有 `\]`（没有 `[`）的插值行同样还原。
    let out = run("\n[f]main\n名:值\n%名%\\]\n", "main");
    assert_eq!(out.trim(), "值]", "输出={out:?}");
}

#[test]
fn runtime_backslash_brackets_are_preserved() {
    // 变量值里的 `\[` / `\]`（如 JSON 文本里的 `\\[`）不能被当源码转义还原。
    let src = "\n[f]main\n源::{\"c\":\"a\\\\[b\\\\]\"}\n甲:%源%\n%甲%\n";
    let out = run(src, "main");
    assert_eq!(out.trim(), r#"{"c":"a\\[b\\]"}"#, "输出={out:?}");
}

#[test]
fn regex_args_keep_backslash_brackets() {
    // 实参里的 `\[` / `\]` 是正则转义，不能被还原成字符类：`\[abc\]` 只匹配字面 `[abc]`。
    let out = run(
        "\n[f]main\n果:$正则 \\[abc\\] [abc]$\n%果%\n",
        "main",
    );
    assert_eq!(out.trim(), "[\"[abc]\"]", "输出={out:?}");

    // 正则字符类 `[^=]` 也不会被当算术求值。
    let out = run(
        "\n[f]main\n果:$正则 \\s*([^=]*)\\s*=\\s*([^=]*) \"a = b\"$\n%果%\n",
        "main",
    );
    assert_eq!(
        out.trim(),
        "[\"a = b\",\"a \",\"b\"]",
        "输出={out:?}"
    );

    // `::` 存下的正则原样保留，传参后可正常匹配。
    let out = run(
        "\n[f]main\n模::\\[abc\\]\n果:$正则 %模% [abc]$\n%果%\n",
        "main",
    );
    assert_eq!(out.trim(), "[\"[abc]\"]", "输出={out:?}");
}
