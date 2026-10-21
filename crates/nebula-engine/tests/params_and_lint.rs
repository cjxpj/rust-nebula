//! 命名参数 / 默认值、函数框编译缓存与静态诊断的端到端测试。

use nebula_engine::{dic_run, NebulaDic};

fn build(src: &str) -> NebulaDic {
    nebula_engine::init();
    NebulaDic::from_lines("t.n", &src.lines().map(|s| s.to_string()).collect::<Vec<_>>())
}

/// `[函数=甲,乙=默认乙]`：按位置取实参，缺失位置用默认值；`%参数N%` 继续可用。
#[test]
fn named_params_with_defaults() {
    let src = "
[函数=甲,乙=默认乙]演示
甲=%甲% 乙=%乙% 参1=%参数1%

[f]main
$演示 一$
$演示 一 二$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "甲=一 乙=默认乙 参1=一甲=一 乙=二 参1=一", "got {:?}", out);
}

/// 数字规则不受影响。
#[test]
fn legacy_numeric_rule_still_works() {
    let src = "
[函数=1]单参
值=%参数1%

[f]main
$单参 一$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "值=一", "got {:?}", out);
}

/// 函数框反复调用使用同一份编译缓存，结果互不串味。
#[test]
fn func_box_reused_after_compile_cache() {
    let src = "
[f]main
框:[函数=名]
    你好%触发词%
$框 甲$
$框 乙$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "你好甲你好乙", "got {:?}", out);
}

/// 不存在函数 / 变量只产生 warning，运行期行为不变（原样输出）。
#[test]
fn undefined_names_only_warn() {
    let src = "
[f]main
%从未定义%
$从未定义函数 1$
";
    let d = build(src);
    let codes: Vec<&str> = d.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0015"), "应报告未定义变量：{:?}", codes);
    assert!(codes.contains(&"NEB0016"), "应报告未定义函数：{:?}", codes);
    let out = dic_run(&d, "main");
    assert_eq!(out, "%从未定义%$从未定义函数 1$", "got {:?}", out);
}

/// `$函数 ...$` 的参数支持双引号包裹与反斜杠转义：引号内的空格不切分。
#[test]
fn quoted_and_escaped_args() {
    let src = "
[函数=2]接
a=[%参数1%] b=[%参数2%]

[f]main
$接 \"含 空格\" 普通$
$接 甲\\乙 丙$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "a=[含 空格] b=[普通]a=[甲\\乙] b=[丙]", "got {:?}", out);
}

/// `$[...]$` 嵌套调用：内层结果整体作为一个参数（含空格也不切分）。
#[test]
fn nested_call_in_args() {
    let src = "
[函数=1]加括号
[%参数1%]

[f]main
$加括号 [$加括号 内层$]$
$加括号 [$加括号 \"a b\"$]$
[$加括号 整行$]
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[[内层]][[a b]][整行]", "got {:?}", out);
}

/// 输出行：纯算术 `[...]` 按正常计算逻辑求值；逗号 / 字母内容原样。
#[test]
fn output_bracket_arithmetic() {
    let src = "
[函数]给
a::[1+2]
%a%

[f]main
[1+2]
[0-9]
[1,2]
v:$给$
%v%
x:[1+2]
%x%
";
    let out = dic_run(&build(src), "main");
    // `[1+2]` → 3，`[0-9]` → -9；`[1,2]` 原样；`$给$` / `%v%` 的返回值不被二次求值。
    assert_eq!(out, "3-9[1,2][1+2]3", "got {:?}", out);
}

/// 纯方括号（内部没有 `$...$`、也不是安全算术）不当函数调用，原样输出。
#[test]
fn bare_brackets_are_not_called() {
    let src = "
[f]main
[加括号 [加括号 内层]]
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[加括号 [加括号 内层]]", "got {:?}", out);
}

/// 方括号内先执行 `$...$`，再做算术：`[$计算 1+1$+$计算 1+1$]` → 4。
#[test]
fn bracket_expression_with_dollar_calls() {
    let src = "
[f]main
[$计算 1 + 1$+$计算 1 + 1$]
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "4", "got {:?}", out);
}

/// 嵌套段可以出现在文本中间，也可以继续嵌套。
#[test]
fn nested_call_inline_and_deep() {
    let src = "
[函数=1]加括号
[%参数1%]

[f]main
结果:前[$加括号 中$]后
%结果%
$加括号 [$加括号 [$加括号 深$]$]$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "前[中]后[[[深]]]", "got {:?}", out);
}


