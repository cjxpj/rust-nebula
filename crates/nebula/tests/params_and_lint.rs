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

/// 函数框反复调用使用同一份编译缓存，结果互不串味；`%触发词%` 与普通函数一致（函数名 + 实参）。
#[test]
fn func_box_reused_after_compile_cache() {
    let src = "\n[f]main\n框:[函数]\n    你好%触发词%\n结束\n$框 甲$\n$框 乙$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "你好框 甲你好框 乙", "got {:?}", out);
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

/// 赋值右值整段是 `[...]` 时，内部调用先展开再做方括号算术（`a:[$fn$+1]`）属于支持写法。
#[test]
fn bracket_call_arith_assignment_is_allowed() {
    let src = "\n[f]main\na:[$计算 1+1$+1]\n%a%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0030")
        .collect();
    assert!(hits.is_empty(), "不应报嵌套调用：{:?}", hits);
    assert_eq!(dic_run(&d, "main"), "3");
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

/// 函数框头与函数头一样做参数语法 / 返回类型 / 实参个数检查。
#[test]
fn func_box_header_diagnostics() {
    let invalid = build("\n[f]main\n框:[函数]2\n    %参数1%\n结束\n$框 1$\n");
    let codes: Vec<_> = invalid.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0018"), "{codes:?}");
    // 非法参数写法不参与实参个数检查。
    assert!(!codes.contains(&"NEB0021"), "{codes:?}");

    let too_many = build("\n[f]main\n框:[函数]甲 乙\n    %甲%\n结束\n$框 1 2 3$\n");
    let codes: Vec<_> = too_many.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0021"), "{codes:?}");

    let unknown_ret = build("\n[f]main\n框:[函数] => 未知类型\n    好\n结束\n$框$\n");
    assert!(
        unknown_ret.data.warnings.iter().any(|w| w.code == "NEB0052"),
        "{:?}",
        unknown_ret
            .data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let missing_ret = build("\n[f]main\n框:[函数] =>\n    好\n结束\n$框$\n");
    assert!(
        missing_ret.data.warnings.iter().any(|w| w.code == "NEB0056"),
        "{:?}",
        missing_ret
            .data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    // `[函数]` 后不能加空格；空参数与行尾空白不报。
    let spaced = build("\n[f]main\n框:[函数] 甲\n    %甲%\n结束\n$框 1$\n");
    assert!(
        spaced.data.warnings.iter().any(|w| {
            w.code == "NEB0018" && w.text.contains("[函数]` 后不要加空格")
        }),
        "{:?}",
        spaced
            .data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );
    let tight = build("\n[f]main\n框:[函数]甲\n    %甲%\n结束\n$框 1$\n");
    assert!(!tight
        .data
        .warnings
        .iter()
        .any(|w| w.text.contains("不要加空格")));
    let empty = build("\n[f]main\n框:[函数]\n    好\n结束\n$框$\n");
    assert!(!empty
        .data
        .warnings
        .iter()
        .any(|w| w.text.contains("不要加空格")));
    // 无参数、只写 `=>` 返回类型允许留空格。
    let only_ret = build("\n[f]main\n框:[函数] => 整数\n    1\n结束\n$框$\n");
    assert!(!only_ret
        .data
        .warnings
        .iter()
        .any(|w| w.text.contains("不要加空格")));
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

/// 实参里的嵌套调用已移除：一行只调用一个函数，内层结果先用中间变量取好。
#[test]
fn nested_call_requires_intermediate_variable() {
    let src = "\n[函数]内 参数1\n内%参数1%\n\n[函数]外 参数1\n<%参数1%>\n\n[f]main\n内层:$内 7$\n$外 %内层%$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "<内7>", "got {:?}", out);
}

/// 括号不再分组：`(a b)` 按空格切成两个实参；含空格请用双引号。
#[test]
fn parentheses_are_not_grouped() {
    let src = "\n[函数]接 甲 乙\n[%甲%][%乙%]\n\n[f]main\n$接 (a b)$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[(a][b)]", "got {:?}", out);
}

/// 具名实参 `名=值`：按声明参数名落到对应位置，支持默认值与引号。
#[test]
fn named_arguments_bind_by_declared_name() {
    let src = "\n[函数]问候 名字=客人 次数=1\n%名字%x%次数%\n\n[f]main\n$问候 次数=2 名字=小明$\n$问候 次数=2$\n$问候 名字=\"小 明\"$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "小明x2客人x2小 明x1", "got {:?}", out);
}

/// 具名实参同样作用于类方法与构造器。
#[test]
fn named_arguments_on_class_method_and_constructor() {
    let src = "\n[成员:人]名字\n无名\n\n[函数:人]new 名字=无名 年龄=18\n.名字:%名字%\n.年龄:%年龄%\n\n[函数:人]介绍 称呼=同学\n%称呼%:%自己.名字%\n\n[f]main\np:new $人 年龄=20$\n$p.介绍 称呼=老师$\n%p.名字%|%p.年龄%\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "老师:无名无名|20", "got {:?}", out);
}

/// 相邻调用 `$f a$$f b$` 仍是两个独立调用。
#[test]
fn adjacent_calls_stay_two_calls() {
    let src = "\n[函数]接 参数1\n[%参数1%]\n\n[f]main\n$接 a$$接 b$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[a][b]", "got {:?}", out);
}

/// 引号实参里的 `$` 不参与调用配对。
#[test]
fn quoted_argument_keeps_dollar() {
    let src = "\n[函数]接 参数1\n<%参数1%>\n\n[f]main\n$接 \"a$b\"$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "<a$b>", "got {:?}", out);
}

/// 函数头下一行是空行：函数体为空，构建期告警 NEB0088。
#[test]
fn empty_function_body_warns() {
    let src = "\n[函数]空\n\n[f]main\nok\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0088")
        .collect();
    assert_eq!(hits.len(), 1, "应报告空函数：{:?}", hits);
    assert!(hits[0].text.contains("空"), "{}", hits[0].text);
}

/// 文件末尾没有正文的函数头同样告警；函数体以注释开头或正常内容时不告警。
#[test]
fn empty_function_only_warns_on_blank_next_line() {
    let eof = build("\n[函数]空");
    assert!(eof.data.warnings.iter().any(|w| w.code == "NEB0088"));

    let ok = build("\n[函数]有\n// 空实现\n\n[f]main\n$有$\n");
    assert!(!ok.data.warnings.iter().any(|w| w.code == "NEB0088"));
}

/// 函数正文顶层最后一行是无值 `返回`：与多余的 `如果尾` 同属冗余收尾，告警 NEB0090。
#[test]
fn tail_empty_return_warns() {
    let src = "\n[函数]子\nA\n返回\n\n[f]main\n$子$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0090")
        .collect();
    assert_eq!(hits.len(), 1, "结尾空返回应报且只报一次：{:?}", hits);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 4, "应指向 `返回` 所在行：{:?}", hits[0]);
    assert!(hits[0].text.contains("多余"), "{}", hits[0].text);
}

/// 最小例：`[f]a` 正文先输出 `a`，末尾裸 `返回` 是多余收尾，且不会吞掉上方输出。
#[test]
fn tail_empty_return_after_output_warns() {
    let src = "\n[f]a\na\n返回\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0090")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", hits);
    assert_eq!(hits[0].line, 4, "应指向 `返回` 所在行：{:?}", hits[0]);
    assert_eq!(dic_run(&d, "a"), "a", "空返回不应吞掉上方的输出");
}

/// 正文只有一条裸 `返回` 也报 NEB0090：它等价于空函数 / 无用函数，规则不收窄。
/// `返回 值` 与「`返回` 后还有语句」都不算结尾收尾，不报。
#[test]
fn single_line_empty_return_body_still_warns() {
    let d = build("\n[f]a\n返回\n");
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0090")
        .collect();
    assert_eq!(hits.len(), 1, "空函数式的单条 `返回` 仍应告警：{:?}", hits);
    assert!(hits[0].text.contains("空函数"), "{}", hits[0].text);

    for src in [
        "\n[f]a\n返回 A\n",
        "\n[f]a\n返回\n不该执行\n",
    ] {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0090"),
            "不应告警：{src:?}"
        );
    }
}

/// `return` 是 `返回` 的别名；末尾的注释 / 空行不算收尾语句。
#[test]
fn tail_empty_return_alias_and_trailing_comment() {
    let d = build("\n[函数]子\nA\nreturn\n// 收尾说明\n\n[f]main\n$子$\n");
    assert!(d.data.warnings.iter().any(|w| w.code == "NEB0090"));
}

/// 带值返回、块内提前返回、后面还有语句的返回都不能报 NEB0090。
#[test]
fn tail_empty_return_does_not_warn_on_real_returns() {
    for src in [
        "\n[函数]子\n返回 A\n\n[f]main\n$子$\n",
        "\n[f]main\n如果:1==1\n    返回\n如果尾\n尾\n",
        "\n[f]main\n循环:i=3\n    如果:%i%==2\n        返回\n    如果尾\n结束\n尾\n",
        "\n[函数]子\n返回\n不该执行\n\n[f]main\n$子$\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0090")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0090：{src:?} => {hits:?}");
    }
}

/// `a:$函数$` 紧跟 `%a%`：赋值只用于输出，告警 NEB0092；运行结果与合并写法一致。
#[test]
fn redundant_assign_output_warns() {
    let src = "\n[函数]子\n值\n\n[f]main\na:$子$\n%a%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 6, "应指向赋值行：{:?}", hits[0]);
    assert!(hits[0].text.contains("$子$"), "{}", hits[0].text);
    assert_eq!(dic_run(&d, "main"), "值", "简化前后输出应一致");
}

/// 后面先被重新赋值、再读取别的值时，前面那份赋值仍只用于输出，照报。
#[test]
fn redundant_assign_output_allows_later_reassign() {
    let src = "\n[函数]子\n值\n\n[f]main\na:$子$\n%a%\n用:1\na:$子$\n用:%a%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报告第一处赋值：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 6, "{:?}", hits[0]);
}

/// 结构块 `回:@名{ … }` 紧跟 `%回%`：省略变量名的结构块在 `}` 处直接输出，告警 NEB0092。
#[test]
fn redundant_assign_output_on_struct_block() {
    let named = "\n[JSON]状态\nstatus=ok\nopen:=false\n\n[f]main\n回:@状态{\nstatus::ok\n}\n%回%\n";
    let d = build(named);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 7, "应指向块头：{:?}", hits[0]);
    assert!(hits[0].text.contains("@状态"), "{}", hits[0].text);

    // 直接输出写法与「赋值 + %回%」输出一致。
    let anon = "\n[JSON]状态\nstatus=ok\nopen:=false\n\n[f]main\n@状态{\nstatus::ok\n}\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(anon), "main"),
        "结构块赋值前后输出应一致"
    );

    // 嵌套结构块按层级配平，仍只报一次。
    let nested =
        "\n[JSON]状态\nstatus=ok\n\n[f]main\n回:@状态{\nstatus::ok\n子:@{\n值::1\n}\n}\n%回%\n";
    let d2 = build(nested);
    let hits2: Vec<_> = d2
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits2.len(), 1, "嵌套块应只报一次：{:?}", d2.data.warnings);

    // 后面还要读这个值时不报。
    let reused =
        "\n[JSON]状态\nstatus=ok\nopen:=false\n\n[f]main\n回:@状态{\nstatus::ok\n}\n%回%\n用:%回%\n";
    let d3 = build(reused);
    assert!(!d3.data.warnings.iter().any(|w| w.code == "NEB0092"));
}

/// 变量在重新赋值前还会被读、右值带前后缀、下一行不是裸 `%a%`、或多值解构时都不报 NEB0092。
#[test]
fn redundant_assign_output_requires_bare_single_use() {
    for src in [
        // 后面还要读这个值
        "\n[函数]子\n值\n\n[f]main\na:$子$\n%a%\n用:%a%\n",
        // 后面复合赋值先读旧值
        "\n[函数]子\n值\n\n[f]main\na:$子$\n%a%\na+:1\n",
        // 本词条前面已经读过这个变量
        "\n[函数]子\n值\n\n[f]main\n用:%a%\na:$子$\n%a%\n",
        // 右值带前后缀
        "\n[函数]子\n值\n\n[f]main\na:前缀$子$\n%a%\n",
        // 下一行不是裸 `%a%`
        "\n[函数]子\n值\n\n[f]main\na:$子$\n%a%后缀\n",
        // 多值解构
        "\n[函数]子\n值\n\n[f]main\na,b:$子$\n%a%\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0092")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0092：{src:?} => {hits:?}");
    }
}

/// 显式私有函数已移除：顶层 `[私有函数]` 与类私有方法 `[私有函数:类]` 都报「已移除」错误。
#[test]
fn explicit_private_function_is_removed() {
    let top = build("\n[私有函数]旧\n值\n");
    let hit = top
        .data
        .warnings
        .iter()
        .find(|w| w.level == "error" && w.text.contains("已移除"))
        .expect("顶层 [私有函数] 应报已移除");
    assert!(hit.text.contains("[函数]"), "{}", hit.text);

    let class = build("\n[私有函数:人]旧\n值\n");
    let hit = class
        .data
        .warnings
        .iter()
        .find(|w| w.level == "error" && w.text.contains("已移除"))
        .expect("类私有方法应报已移除");
    assert!(hit.text.contains("[函数:人]"), "{}", hit.text);
}

/// `[静态函数]` 已移除：提示改用顶层函数 + `//@注册`。
#[test]
fn static_function_syntax_is_removed() {
    let d = build("\n[静态函数:人]旧\n值\n");
    let hit = d
        .data
        .warnings
        .iter()
        .find(|w| w.level == "error" && w.text.contains("静态函数") && w.text.contains("已移除"))
        .expect("[静态函数:人] 应报已移除");
    assert!(hit.text.contains("//@注册"), "{}", hit.text);
}

/// 函数框默认参数写法 `变量:[函数=默认参数]` 已移除：提示改写成 `变量:[函数]`。
#[test]
fn function_box_default_param_is_removed() {
    let d = build("\n[f]main\n框:[函数=触发]\n    正文\n结束\n");
    let hit = d
        .data
        .warnings
        .iter()
        .find(|w| w.level == "error" && w.text.contains("[函数=") && w.text.contains("已移除"))
        .expect("[函数=触发] 应报已移除");
    assert!(hit.text.contains("变量:[函数]"), "{}", hit.text);
}
