//! 命名参数 / 默认值、函数框编译缓存与静态诊断的端到端测试。

use nebula_engine::{dic_run, NebulaDic};

fn build(src: &str) -> NebulaDic {
    nebula_engine::init();
    NebulaDic::from_lines("t.n", &src.lines().map(|s| s.to_string()).collect::<Vec<_>>())
}

/// `[函数]演示(甲,乙=默认乙)`：按位置取实参，缺失位置用默认值；`%参数N%` 继续可用。
#[test]
fn named_params_with_defaults() {
    let src = "
[函数]演示(甲,乙=默认乙)
甲=%甲% 乙=%乙% 参1=%参数1%

[f]main
$演示 一$
$演示 一 二$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "甲=一 乙=默认乙 参1=一甲=一 乙=二 参1=一", "got {:?}", out);
}

/// 命名参数同样占位：`%参数1%` 与 `%参数名%` 都可用。
#[test]
fn named_param_keeps_positional_placeholder() {
    let src = "
[函数]单参(参数1)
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
[函数]接(参数1,参数2)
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
[函数]加括号(参数1)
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
[函数]加括号(参数1)
[%参数1%]

[f]main
结果:前[$加括号 中$]后
%结果%
$加括号 [$加括号 [$加括号 深$]$]$
";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "前[中]后[[[深]]]", "got {:?}", out);
}

/// 函数头参数语法诊断：旧写法 `[函数=2]名` 报 NEB0017，括号内数字规则报 NEB0018。
#[test]
fn func_header_param_syntax_diagnostics() {
    let legacy = build("\n[函数=2]旧\n值\n");
    assert!(
        legacy.data.warnings.iter().any(|w| w.code == "NEB0017"),
        "{:?}",
        legacy
            .data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let numeric = build("\n[函数]新(2)\n值\n");
    assert!(
        numeric.data.warnings.iter().any(|w| w.code == "NEB0018"),
        "{:?}",
        numeric
            .data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let ok = build("\n[函数]新(甲,乙=默认)\n值\n");
    assert!(!ok.data.warnings.iter().any(|w| w.code == "NEB0017"));
    assert!(!ok.data.warnings.iter().any(|w| w.code == "NEB0018"));
}

/// 未定义变量 / 函数：提示里带最接近的正确名字（拼写纠错）。
#[test]
fn undefined_names_carry_spelling_suggestion() {
    let src = "
[函数]入口
名字:甲
%名字%
%名子%
$记算 1$
";
    let d = build(src);
    let var_w = d
        .data
        .warnings
        .iter()
        .find(|w| w.code == "NEB0015")
        .expect("应报告未定义变量");
    assert!(var_w.text.contains("名子"), "{}", var_w.text);
    assert!(var_w.text.contains("名字"), "应提示最接近的变量：{}", var_w.text);

    let func_w = d
        .data
        .warnings
        .iter()
        .find(|w| w.code == "NEB0016")
        .expect("应报告未定义函数");
    assert!(func_w.text.contains("记算"), "{}", func_w.text);
    assert!(func_w.text.contains("计算"), "应提示最接近的内置函数：{}", func_w.text);
}

/// 实参超过声明上限：编译期告警（运行期会报参数数量错误）；`..` 不告警。
#[test]
fn too_many_args_warns_like_runtime() {
    let src = "
[函数]接(甲,乙)
%甲%%乙%

[函数]接多(甲,..)
%甲%

[f]main
$接 1 2 3$
$接多 1 2 3$
";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0021")
        .collect();
    assert_eq!(hits.len(), 1, "只应报告 `接`：{:?}", hits);
    assert!(hits[0].text.contains("最多 2"), "{}", hits[0].text);
}

/// `[0-9]` 这类会被算术求值的正则字符类：编译期告警；`::` 原样赋值不告警。
#[test]
fn regex_char_class_in_brackets_warns() {
    let src = "
[f]main
[0-9]
模式::[0-9]
";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0020")
        .collect();
    assert_eq!(hits.len(), 1, "只应报告输出行里的 [0-9]：{:?}", hits);
    assert!(hits[0].text.contains("[0-9]"), "{}", hits[0].text);
}

/// 算术用法（`[1+2]`）与多值（`[1,2]`）不误报。
#[test]
fn arithmetic_brackets_are_not_regex_warnings() {
    let d = build("\n[f]main\n[1+2]\n[1,2]\n");
    assert!(!d.data.warnings.iter().any(|w| w.code == "NEB0020"));
}


