use nebula::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

fn run_lines(lines: &[&str]) -> String {
    run(&format!("{}\n", lines.join("\n")))
}

/// 默认行为不变：三引号块仍逐行去首尾空白并插值。
#[test]
fn default_text_block_is_unchanged() {
    let out = run_lines(&[
        "x:世界",
        "",
        "[f]main",
        "a:\"\"\"",
        "  第一行",
        "  %x%",
        "\"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "第一行\n世界", "got {:?}", out);
}

/// 默认原文块（单引号）不变：仍去首尾空白、不插值。
#[test]
fn default_raw_block_is_unchanged() {
    let out = run_lines(&["x:世界", "", "[f]main", "a:'''", "  %x%", "  '''", "%a%"]);
    assert_eq!(out, "%x%", "got {:?}", out);
}

/// 三引号加感叹号：按正文与结束定界符的公共缩进去缩进。
#[test]
fn dedent_multiline_content() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!",
        "    第一行",
        "    第二行",
        "    \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "第一行\n第二行", "got {:?}", out);
}

/// 去缩进保留相对缩进；空行仍为空行。
#[test]
fn dedent_keeps_relative_indent_and_blank_lines() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!",
        "    甲",
        "      乙",
        "",
        "    丙",
        "    \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "甲\n  乙\n\n丙", "got {:?}", out);
}

/// 先去缩进，再做逐行插值。
#[test]
fn dedent_then_interpolates() {
    let out = run_lines(&[
        "名字:小明",
        "",
        "[f]main",
        "a:\"\"\"!",
        "    你好，%名字%！",
        "    \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "你好，小明！", "got {:?}", out);
}

/// 单引号原文块 + 去缩进：去缩进生效，但不插值。
#[test]
fn raw_and_dedent_combined() {
    let out = run_lines(&[
        "名字:小明",
        "",
        "[f]main",
        "a:'''!",
        "    %名字%",
        "    '''",
        "%a%",
    ]);
    assert_eq!(out, "%名字%", "got {:?}", out);
}

/// 制表符缩进按字面去公共前缀；空格与制表符混用时公共前缀为空，则不去缩进。
#[test]
fn dedent_tabs_and_mixed_indent() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!",
        "\t甲",
        "\t\t乙",
        "\t\"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "甲\n\t乙", "got {:?}", out);

    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!",
        "\t甲",
        "    乙",
        "\t\"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "\t甲\n    乙", "got {:?}", out);
}

/// r 显式原文开关：等价于单引号块，不插值。
#[test]
fn explicit_raw_modifier_disables_interpolation() {
    let out = run_lines(&[
        "x:世界",
        "",
        "[f]main",
        "a:\"\"\"r",
        "  %x%",
        "  \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "%x%", "got {:?}", out);
}

/// 修饰符可组合：感叹号加 r = 去缩进 + 原文。
#[test]
fn raw_and_dedent_modifiers_combined() {
    let out = run_lines(&["", "[f]main", "a:\"\"\"!r", "    %x%", "    \"\"\"", "%a%"]);
    assert_eq!(out, "%x%", "got {:?}", out);
}

/// 行间分隔符可与去缩进组合。
#[test]
fn dedent_with_line_separator() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!-",
        "    甲",
        "    乙",
        "    \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "甲-乙", "got {:?}", out);
}

/// 结束定界符有缩进时参与公共前缀；顶格结束定界符不约束正文。
#[test]
fn close_delimiter_indent_participates() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!",
        "      甲",
        "    乙",
        "      \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "  甲\n乙", "got {:?}", out);
}

/// 顶格结束定界符不参与公共前缀，正文仍可去缩进。
#[test]
fn column_zero_close_does_not_block_dedent() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"!",
        "    甲",
        "    乙",
        "\"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "甲\n乙", "got {:?}", out);
}

/// 转义的分隔符首字符：\\! / \\r 取出字面量，不当作修饰符。
#[test]
fn escaped_separator_first_char_is_literal() {
    let out = run_lines(&[
        "",
        "[f]main",
        "a:\"\"\"\\!",
        "    甲",
        "    乙",
        "    \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "甲!乙", "got {:?}", out);

    let out = run_lines(&[
        "x:世界",
        "",
        "[f]main",
        "a:\"\"\"\\r",
        "    %x%",
        "    乙",
        "    \"\"\"",
        "%a%",
    ]);
    assert_eq!(out, "世界r乙", "got {:?}", out);
}

/// 裸文本块同样支持修饰符。
#[test]
fn bare_text_block_dedent() {
    let out = run_lines(&["", "[f]main", "\"\"\"!", "    甲", "    乙", "    \"\"\""]);
    assert_eq!(out, "甲\n乙", "got {:?}", out);
}
