use nebula::runtime::dict::runner::dic_run;
use nebula::NebulaDic;

fn build(src: &str) -> NebulaDic {
    nebula::init();
    NebulaDic::from_text("raw.n", src)
}

/// 原始字面量：赋值不参与三目 / 插值 / 算术，正则里的 ? : [ ] $ 都不需要转义。
#[test]
fn raw_assignment_keeps_regex_meta_chars() {
    let src = r#"
[f]main
模:r"\[CQ:image,summary=(.*?),url=(https?://.+)\]"
%模%
"#;
    assert_eq!(
        dic_run(&build(src), "main"),
        r#"\[CQ:image,summary=(.*?),url=(https?://.+)\]"#
    );
}

/// 原始字面量整体跳过三目拆分。
#[test]
fn raw_assignment_skips_ternary() {
    let src = r#"
[f]main
x:r"a?b:c"
%x%
"#;
    assert_eq!(dic_run(&build(src), "main"), "a?b:c");
}

/// 只还原定界符与反斜杠，正则 \d、Windows 路径 \t 都保持原样。
#[test]
fn raw_only_unescapes_quote_and_backslash() {
    let src = r#"
[f]main
x:r"a\"b\\c\d"
路径:r"C:\temp\new"
%x%|%路径%
"#;
    assert_eq!(dic_run(&build(src), "main"), r#"a"b\c\d|C:\temp\new"#);
}

/// 调用参数里的 $1、方括号、问号、冒号都不再触发外层调用边界。
#[test]
fn raw_call_argument_keeps_dollar_and_spaces() {
    let src = r#"
[函数]回显 参数1
%参数1%

[f]main
$回显 r"$1 \d+ [0-9] ?:"$
"#;
    assert_eq!(dic_run(&build(src), "main"), r#"$1 \d+ [0-9] ?:"#);
}

/// 具名实参也支持原始字面量。
#[test]
fn raw_named_argument() {
    let src = r#"
[函数]接 模式
%模式%

[f]main
$接 模式=r"[0-9]+$"$
"#;
    assert_eq!(dic_run(&build(src), "main"), "[0-9]+$");
}

/// @ 前缀 + 原始字面量（正则替换的 @$1 写法）。
#[test]
fn raw_argument_after_at_prefix() {
    let src = r#"
[函数]回显 参数1
%参数1%

[f]main
$回显 @r"$1"$
"#;
    assert_eq!(dic_run(&build(src), "main"), "@$1");
}

/// 输出行整行原始打印，不插值、不算术。
#[test]
fn raw_output_line_is_literal() {
    let src = r#"
[f]main
r"$foo%bar%[0-9]"
"#;
    assert_eq!(dic_run(&build(src), "main"), "$foo%bar%[0-9]");
}

/// 原始字面量里的 >>> / -> 不触发值链或路径赋值。
#[test]
fn raw_assignment_keeps_value_chain_markers() {
    let src = r#"
[f]main
x:r"a>>>b->c"
%x%
"#;
    assert_eq!(dic_run(&build(src), "main"), "a>>>b->c");
}

/// 单引号定界符同样可用。
#[test]
fn raw_single_quote() {
    let src = r#"
[f]main
x:r'$a:%b%'
%x%
"#;
    assert_eq!(dic_run(&build(src), "main"), "$a:%b%");
}
