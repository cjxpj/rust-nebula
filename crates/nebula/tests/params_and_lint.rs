use nebula::{dic_run, NebulaDic};

fn build(src: &str) -> NebulaDic {
    nebula::init();
    NebulaDic::from_lines(
        "t.n",
        &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
}

/// [函数]演示 甲 乙=默认乙：按位置取实参，缺失位置用默认值；%参数N% 继续可用。
#[test]
fn named_params_with_defaults() {
    let src = "\n[函数]演示 甲 乙=默认乙\n甲=%甲% 乙=%乙% 参1=%参数1%\n\n[f]main\n$演示 一$\n$演示 一 二$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(
        out, "甲=一 乙=默认乙 参1=一甲=一 乙=二 参1=一",
        "got {:?}",
        out
    );
}

/// 命名参数同样占位：%参数1% 与 %参数名% 都可用。
#[test]
fn named_param_keeps_positional_placeholder() {
    let src = "\n[函数]单参 参数1\n值=%参数1%\n\n[f]main\n$单参 一$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "值=一", "got {:?}", out);
}

/// 函数框反复调用使用同一份编译缓存，结果互不串味。
#[test]
fn func_box_reused_after_compile_cache() {
    let src = "\n[f]main\n框:[函数=名]\n    你好%触发词%\n结束\n$框 甲$\n$框 乙$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "你好甲你好乙", "got {:?}", out);
}

/// 不存在函数 / 变量只产生 warning，运行期行为不变（原样输出）。
#[test]
fn undefined_names_only_warn() {
    let src = "\n[f]main\n%从未定义%\n$从未定义函数 1$\n";
    let d = build(src);
    let codes: Vec<&str> = d.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0015"), "应报告未定义变量：{:?}", codes);
    assert!(codes.contains(&"NEB0016"), "应报告未定义函数：{:?}", codes);
    let out = dic_run(&d, "main");
    assert_eq!(out, "%从未定义%$从未定义函数 1$", "got {:?}", out);
}

/// $函数 ...$ 的参数支持双引号包裹与反斜杠转义：引号内的空格不切分。
#[test]
fn quoted_and_escaped_args() {
    let src = "\n[函数]接 参数1 参数2\na=[%参数1%] b=[%参数2%]\n\n[f]main\n$接 \"含 空格\" 普通$\n$接 甲\\乙 丙$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(
        out, "a=[含 空格] b=[普通]a=[甲\\乙] b=[丙]",
        "got {:?}",
        out
    );
}

/// `[...]` 里嵌 `$...$` 已移除：编译期报 NEB0030，先取中间变量。
#[test]
fn nested_call_in_args_is_rejected() {
    let src = "\n[函数]加括号 参数1\n[%参数1%]\n\n[f]main\n$加括号 [$加括号 内层$]$\n$加括号 [$加括号 \"a b\"$]$\n[$加括号 整行$]\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0030")
        .collect();
    assert_eq!(hits.len(), 3, "应逐行报嵌套调用：{:?}", hits);
}

/// 输出行：纯算术 [...] 按正常计算逻辑求值；逗号 / 字母内容原样。
#[test]
fn output_bracket_arithmetic() {
    let src =
        "\n[函数]给\na::[1+2]\n%a%\n\n[f]main\n[1+2]\n[0-9]\n[1,2]\nv:$给$\n%v%\nx:[1+2]\n%x%\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "3-9[1,2][1+2]3", "got {:?}", out);
}

/// 纯方括号（内部没有 $...$、也不是安全算术）不当函数调用，原样输出。
#[test]
fn bare_brackets_are_not_called() {
    let src = "\n[f]main\n[加括号 [加括号 内层]]\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[加括号 [加括号 内层]]", "got {:?}", out);
}

/// 方括号里再嵌 `$...$` 已移除：报 NEB0030，不再执行内层调用。
#[test]
fn bracket_expression_with_dollar_calls_is_rejected() {
    let src = "\n[f]main\n[$计算 1 + 1$+$计算 1 + 1$]\n";
    let d = build(src);
    assert!(
        d.data.warnings.iter().any(|w| w.code == "NEB0030"),
        "应报嵌套调用：{:?}",
        d.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 嵌套段可以出现在文本中间，也可以继续嵌套。
#[test]
fn nested_call_inline_and_deep_is_rejected() {
    let src = "\n[函数]加括号 参数1\n[%参数1%]\n\n[f]main\n结果:前[$加括号 中$]后\n%结果%\n$加括号 [$加括号 [$加括号 深$]$]$\n";
    let d = build(src);
    assert!(
        d.data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0030")
            .count()
            >= 2,
        "应逐处报嵌套调用：{:?}",
        d.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 函数头参数语法诊断：括号内数字规则报 NEB0018。
#[test]
fn func_header_param_syntax_diagnostics() {
    let numeric = build("\n[函数]新 2\n值\n");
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

    let ok = build("\n[函数]新 甲 乙=默认\n值\n");
    assert!(!ok.data.warnings.iter().any(|w| w.code == "NEB0018"));
}

/// 未定义变量 / 函数：提示里带最接近的正确名字（拼写纠错）。
#[test]
fn undefined_names_carry_spelling_suggestion() {
    let src = "\n[函数]入口\n名字:甲\n%名字%\n%名子%\n$记算 1$\n";
    let d = build(src);
    let var_w = d
        .data
        .warnings
        .iter()
        .find(|w| w.code == "NEB0015")
        .expect("应报告未定义变量");
    assert!(var_w.text.contains("名子"), "{}", var_w.text);
    assert!(
        var_w.text.contains("名字"),
        "应提示最接近的变量：{}",
        var_w.text
    );

    let func_w = d
        .data
        .warnings
        .iter()
        .find(|w| w.code == "NEB0016")
        .expect("应报告未定义函数");
    assert!(func_w.text.contains("记算"), "{}", func_w.text);
    assert!(
        func_w.text.contains("计算"),
        "应提示最接近的内置函数：{}",
        func_w.text
    );
}

/// 实参超过声明上限：编译期告警（运行期会报参数数量错误）；.. 不告警。
#[test]
fn too_many_args_warns_like_runtime() {
    let src = "\n[函数]接 甲 乙\n%甲%%乙%\n\n[函数]接多 甲 ..\n%甲%\n\n[f]main\n$接 1 2 3$\n$接多 1 2 3$\n";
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

/// [0-9] 这类会被算术求值的正则字符类：编译期告警；:: 原样赋值不告警。
#[test]
fn regex_char_class_in_brackets_warns() {
    let src = "\n[f]main\n[0-9]\n模式::[0-9]\n";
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

/// 算术用法（[1+2]）与多值（[1,2]）不误报。
#[test]
fn arithmetic_brackets_are_not_regex_warnings() {
    let d = build("\n[f]main\n[1+2]\n[1,2]\n");
    assert!(!d.data.warnings.iter().any(|w| w.code == "NEB0020"));
}

/// 实参里的嵌套调用：内层结果作为外层实参参与求值。
#[test]
fn nested_call_as_argument() {
    let src = "\n[函数]内 参数1\n内%参数1%\n\n[函数]外 参数1\n<%参数1%>\n\n[f]main\n$外 $内 7$$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "<内7>", "got {:?}", out);
}

/// 嵌套调用可用于内置函数实参：先算内层，再交给外层。
#[test]
fn nested_call_in_builtin_argument() {
    let src = "\n[函数]原\nAB\n\n[f]main\n$小写字母 $原$$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "ab", "got {:?}", out);
}

/// 括号分组：含空白的组成为一个实参；单 token 括号保持原样。
#[test]
fn parenthesized_group_as_single_argument() {
    let src = "\n[函数]回显 参数1\n[%参数1%]\n\n[f]main\n$回显 (笑)$\n$回显 (a b)$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[(笑)][a b]", "got {:?}", out);
}

/// 括号组里的嵌套调用按原文拼接，空格保留为一个实参。
#[test]
fn parenthesized_group_contains_nested_call() {
    let src = "\n[函数]内 参数1\n内\n\n[函数]外 参数1\n<%参数1%>\n\n[f]main\n$外 ($内 7$ 后缀)$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "<内 后缀>", "got {:?}", out);
}

/// 具名实参 `名=值`：按声明参数名落到对应位置，支持默认值、引号与括号组。
#[test]
fn named_arguments_bind_by_declared_name() {
    let src = "\n[函数]问候 名字=客人 次数=1\n%名字%x%次数%\n\n[f]main\n$问候 次数=2 名字=小明$\n$问候 次数=2$\n$问候 名字=\"小 明\"$\n$问候 名字=(小 明)$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "小明x2客人x2小 明x1小 明x1", "got {:?}", out);
}

/// 具名实参同样作用于类方法与构造器。
#[test]
fn named_arguments_on_class_method_and_constructor() {
    let src = "\n[成员:人]名字\n无名\n\n[函数:人]new 名字=无名 年龄=18\n.名字:%名字%\n.年龄:%年龄%\n\n[函数:人]介绍 称呼=同学\n%称呼%:%自己.名字%\n\n[f]main\np:$new 人 年龄=20$\n$p.介绍 称呼=老师$\n%p.名字%|%p.年龄%\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "老师:无名无名|20", "got {:?}", out);
}

/// 嵌套调用自身的实参也可以是具名实参。
#[test]
fn named_arguments_inside_nested_call() {
    let src = "\n[函数]甲 值=1\n甲%值%\n\n[函数]乙 参数1\n<%参数1%>\n\n[f]main\n$乙 $甲 值=3$$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "<甲3>", "got {:?}", out);
}

/// 相邻调用 `$f a$$f b$` 仍是两个独立调用，不会被当成嵌套。
#[test]
fn adjacent_calls_stay_two_calls() {
    let src = "\n[函数]接 参数1\n[%参数1%]\n\n[f]main\n$接 a$$接 b$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[a][b]", "got {:?}", out);
}

/// 嵌套调用里的引号实参可以包含 `$`，不参与外层配对。
#[test]
fn nested_call_quoted_argument_keeps_dollar() {
    let src = "\n[函数]内 参数1\n%参数1%\n\n[函数]外 参数1\n<%参数1%>\n\n[f]main\n$外 $内 \"a$b\"$$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "<a$b>", "got {:?}", out);
}
