use nebula::{dic_run, NebulaDic};

fn build(src: &str) -> NebulaDic {
    nebula::init();
    NebulaDic::from_lines(
        "t.n",
        &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
}

/// [函数]演示 甲 乙:默认乙：按位置取实参，缺失位置用默认值；%参数N% 继续可用。
#[test]
fn named_params_with_defaults() {
    let src = "\n[函数]演示 甲 乙:默认乙\n甲=%甲% 乙=%乙% 参1=%参数1%\n\n[f]main\n$演示 一$\n$演示 一 二$\n";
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
    let src = "\n[f]main\n框:[函数]\n    你好%触发词%\n结尾\n$框 甲$\n$框 乙$\n";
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
/// 输出行：纯算术 [...] 按正常计算逻辑求值；逗号 / 字母内容原样。
#[test]
fn output_bracket_arithmetic() {
    let src =
        "\n[函数]给\na::[1+2]\n%a%\n\n[f]main\n[1+2]\n[0-9]\n[1,2]\nv:$给$\n%v%\nx:[1+2]\n%x%\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "3-9[1,2][1+2]3", "got {:?}", out);
}

/// 赋值右值整段是 `[...]` 时，内部调用先展开再做方括号算术（`a:[$fn$+1]`）。
#[test]
fn bracket_call_arith_assignment_is_allowed() {
    let src = "\n[f]main\na:[$计算 1+1$+1]\n%a%\n";
    let d = build(src);
    assert_eq!(dic_run(&d, "main"), "3");
}

/// 纯方括号（内部没有 $...$、也不是安全算术）不当函数调用，原样输出。
#[test]
fn bare_brackets_are_not_called() {
    let src = "\n[f]main\n[加括号 [加括号 内层]]\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[加括号 [加括号 内层]]", "got {:?}", out);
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

    let ok = build("\n[函数]新 甲 乙:默认\n值\n");
    assert!(!ok.data.warnings.iter().any(|w| w.code == "NEB0018"));
}

/// 函数框头与函数头一样做参数语法 / 返回类型 / 实参个数检查。
#[test]
fn func_box_header_diagnostics() {
    let invalid = build("\n[f]main\n框:[函数]2\n    %参数1%\n结尾\n$框 1$\n");
    let codes: Vec<_> = invalid.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0018"), "{codes:?}");
    // 非法参数写法不参与实参个数检查。
    assert!(!codes.contains(&"NEB0021"), "{codes:?}");

    let too_many = build("\n[f]main\n框:[函数]甲 乙\n    %甲%\n结尾\n$框 1 2 3$\n");
    let codes: Vec<_> = too_many.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0021"), "{codes:?}");

    let unknown_ret = build("\n[f]main\n框:[函数] => 未知类型\n    好\n结尾\n$框$\n");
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

    let missing_ret = build("\n[f]main\n框:[函数] =>\n    好\n结尾\n$框$\n");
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
    let spaced = build("\n[f]main\n框:[函数] 甲\n    %甲%\n结尾\n$框 1$\n");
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
    let tight = build("\n[f]main\n框:[函数]甲\n    %甲%\n结尾\n$框 1$\n");
    assert!(!tight
        .data
        .warnings
        .iter()
        .any(|w| w.text.contains("不要加空格")));
    let empty = build("\n[f]main\n框:[函数]\n    好\n结尾\n$框$\n");
    assert!(!empty
        .data
        .warnings
        .iter()
        .any(|w| w.text.contains("不要加空格")));
    // 无参数、只写 `=>` 返回类型允许留空格。
    let only_ret = build("\n[f]main\n框:[函数] => 数值\n    1\n结尾\n$框$\n");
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

/// 实参超过声明上限：编译期告警（运行期会报参数数量错误）；末尾 `...名称` 不告警。
#[test]
fn too_many_args_warns_like_runtime() {
    let src = "\n[函数]接 甲 乙\n%甲%%乙%\n\n[函数]接多 甲 ...余\n%甲%\n\n[f]main\n$接 1 2 3$\n$接多 1 2 3$\n";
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

/// 正则触发词 `[1-6]` 与回调名 `[内部][1-6]` 是匹配规则，不触发算术方括号告警。
#[test]
fn regex_trigger_words_are_not_regex_warnings() {
    let src = "\n[1-6]\n欢迎\n\n抽[1-6]\n中奖\n\n[内部][1-6]\n回调\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0020")
        .collect();
    assert!(hits.is_empty(), "触发词不应告警：{:?}", hits);
}

/// 算术用法（[1+2]）与多值（[1,2]）不误报。
#[test]
fn arithmetic_brackets_are_not_regex_warnings() {
    let d = build("\n[f]main\n[1+2]\n[1,2]\n");
    assert!(!d.data.warnings.iter().any(|w| w.code == "NEB0020"));
}

/// 实参不套同一行调用：内层结果先用中间变量取好。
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

/// 具名实参 `名:值`：按声明参数名落到对应位置，支持默认值与引号。
#[test]
fn named_arguments_bind_by_declared_name() {
    let src = "\n[函数]问候 名字:客人 次数:1\n%名字%x%次数%\n\n[f]main\n$问候 次数:2 名字:小明$\n$问候 次数:2$\n$问候 名字:\"小 明\"$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "小明x2客人x2小 明x1", "got {:?}", out);
}

/// 具名实参同样作用于类方法与构造器。
#[test]
fn named_arguments_on_class_method_and_constructor() {
    let src = "\n[函数:人]new 名字:无名 年龄:18\n人.名字:%名字%\n人.年龄:%年龄%\n\n[函数:人]介绍 称呼:同学\n%称呼%:%人.名字%\n\n[f]main\np:new $人 年龄:20$\n$p.介绍 称呼:老师$\n%p.名字%|%p.年龄%\n";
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
/// 「`返回` 后还有语句」不算结尾收尾，不报。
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

    {
        let src = "\n[f]a\n返回\n不该执行\n";
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0090"),
            "不应告警：{src:?}"
        );
    }
}

/// 函数正文顶层最后一行带值 `返回 值` 同样多余：直接写 `值` 输出即可，输出一致。
#[test]
fn tail_value_return_warns() {
    let src = "\n[函数]子\nx:1\n返回 %x%\n\n[f]main\n$子$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0090")
        .collect();
    assert_eq!(hits.len(), 1, "结尾带值返回应报且只报一次：{:?}", hits);
    assert_eq!(hits[0].line, 4, "应指向返回行：{:?}", hits[0]);
    assert!(hits[0].text.contains("直接写 `%x%`"), "{}", hits[0].text);

    let direct = "\n[函数]子\nx:1\n%x%\n\n[f]main\n$子$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(direct), "main"),
        "直接输出与原返回结果应一致"
    );

    // `return` 别名同样适用。
    let d = build("\n[函数]子\nreturn 甲\n");
    assert!(d.data.warnings.iter().any(|w| w.code == "NEB0090"));
}

/// `return` 是 `返回` 的别名；末尾的注释 / 空行不算收尾语句。
#[test]
fn tail_empty_return_alias_and_trailing_comment() {
    let d = build("\n[函数]子\nA\nreturn\n// 收尾说明\n\n[f]main\n$子$\n");
    assert!(d.data.warnings.iter().any(|w| w.code == "NEB0090"));
}

/// 正文只有 `{}` / `[]` 加一条裸 `返回`：`返回` 仍然多余，删掉即可，输出一致。
#[test]
fn tail_empty_return_after_literal_is_redundant() {
    for lit in ["{}", "[]"] {
        let src = format!("\n[函数]子\n{lit}\n返回\n\n[f]main\n$子$\n");
        let d = build(&src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0090")
            .collect();
        assert_eq!(hits.len(), 1, "{src:?} => {hits:?}");
        assert!(hits[0].text.contains("多余"), "{}", hits[0].text);

        let direct = format!("\n[函数]子\n{lit}\n\n[f]main\n$子$\n");
        assert_eq!(dic_run(&d, "main"), lit, "{lit} 的输出应保持");
        assert_eq!(
            dic_run(&build(&direct), "main"),
            lit,
            "删除末尾裸返回后输出应一致"
        );
    }
}

/// 块展开自动生成的 `返回 %_对象N%`（来自 `返回 @{ … }`）不是手写收尾，不报 NEB0090。
#[test]
fn tail_value_return_skips_generated_block_return() {
    let src = "\n[函数]失败\n返回 @{\n    status:error\n}\n\n[f]main\n$失败$\n";
    let d = build(src);
    assert!(
        !d.data.warnings.iter().any(|w| w.code == "NEB0090"),
        "块展开生成的返回不应报 NEB0090：{:?}",
        d.data.warnings
    );
}

/// 带值返回、块内提前返回、后面还有语句的返回都不能报 NEB0090。
#[test]
fn tail_empty_return_does_not_warn_on_real_returns() {
    for src in [
        "\n[f]main\n如果:1==1\n    返回\n如果尾\n尾\n",
        "\n[f]main\n如果:1==1\n    返回 甲\n如果尾\n尾\n",
        "\n[f]main\n循环:i=3\n    如果:%i%==2\n        返回\n    如果尾\n结尾\n尾\n",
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

/// 块展开会丢掉注释与 `如果尾` 闭合行，诊断行号仍必须指向原始源码行。
#[test]
fn tail_return_line_points_to_source_line() {
    let src = "\n// 顶部注释\n[函数]子\n// 正文注释\n如果:1==1\n    甲\n如果尾\n返回\n\n[f]main\n$子$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0090")
        .collect();
    assert_eq!(hits.len(), 1, "应报一次 NEB0090：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 8, "应指向原始源码的 `返回` 行：{:?}", hits[0]);
}

/// 末尾分支内的 `返回`（后面只剩 `如果尾` / `结尾` 闭合行）同样是多余收尾：空返回与带值返回都报 NEB0090。
#[test]
fn tail_return_inside_trailing_block_warns() {
    for (src, needle) in [
        ("\n[f]a\n如果:1==1\n    返回\n如果尾\n", "多余"),
        ("\n[f]a\n如果:1==1\n    返回 甲\n如果尾\n", "直接写 `甲`"),
        (
            "\n[f]a\n如果:1==1\n    如果:1==1\n        返回\n    如果尾\n如果尾\n",
            "多余",
        ),
        ("\n[f]a\n匹配:1\n    如果是:1\n        返回\n结尾\n", "多余"),
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0090")
            .collect();
        assert_eq!(hits.len(), 1, "末尾分支内的返回应报且只报一次：{src:?} => {hits:?}");
        assert!(hits[0].text.contains(needle), "{}", hits[0].text);
    }
}

/// 循环 / 事务内的 `返回` 会改变控制流，即使后面只剩闭合行也不报 NEB0090；后面还有语句的分支返回同样不报。
#[test]
fn tail_return_inside_loop_or_tx_does_not_warn() {
    for src in [
        "\n[f]a\n循环:i=3\n    返回\n结尾\n",
        "\n[f]a\n循环:i=3\n    返回 甲\n结尾\n",
        "\n[f]a\n循环:i=3\n    如果:1==1\n        返回\n    如果尾\n结尾\n",
        "\n[f]a\n事务: 连接\n    返回\n结尾\n",
        "\n[f]a\n如果:1==1\n    返回\n如果尾\n尾\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0090")
            .collect();
        assert!(hits.is_empty(), "不应报 NEB0090：{src:?} => {hits:?}");
    }
}

/// 文件末尾连续的 `如果尾` / `结尾` 多余：文件末尾开着的块会自动收尾（NEB0114），删除后结果一致。
#[test]
fn tail_block_close_warns() {
    let src = "\n[f]main\nx:1\n如果:%x%==1\n    文\n如果尾\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0114")
        .collect();
    assert_eq!(hits.len(), 1, "末尾 `如果尾` 应报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 6, "应指向 `如果尾` 行：{:?}", hits[0]);
    assert!(hits[0].text.contains("如果尾"), "{}", hits[0].text);

    let no_close = "\n[f]main\nx:1\n如果:%x%==1\n    文\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(no_close), "main"),
        "省略末尾 `如果尾` 输出应一致"
    );

    let src = "\n[f]main\n循环:i=2\n    %i%\n结尾\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0114")
        .collect();
    assert_eq!(hits.len(), 1, "末尾 `结尾` 应报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 5, "应指向 `结尾` 行：{:?}", hits[0]);
    assert!(hits[0].text.contains("结尾"), "{}", hits[0].text);

    let no_close = "\n[f]main\n循环:i=2\n    %i%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(no_close), "main"),
        "省略末尾 `结尾` 输出应一致"
    );
}

/// 词条末尾、空行前的闭合行同样多余：空行后接下一个词条头时块会隐式收尾（NEB0114）。
#[test]
fn tail_block_close_warns_before_entry_boundary() {
    let src = "\n[f]甲\n如果:1==1\n    内\n如果尾\n\n[f]乙\n乙内\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0114")
        .collect();
    assert_eq!(hits.len(), 1, "词条末尾空行前的 `如果尾` 应报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 5, "应指向 `如果尾` 行：{:?}", hits[0]);

    let no_close = "\n[f]甲\n如果:1==1\n    内\n\n[f]乙\n乙内\n";
    assert_eq!(
        dic_run(&d, "甲"),
        dic_run(&build(no_close), "甲"),
        "省略词条末尾 `如果尾` 输出应一致"
    );
    assert_eq!(
        dic_run(&d, "乙"),
        dic_run(&build(no_close), "乙"),
        "后续词条应正常注册"
    );
}

/// 闭合行后紧跟本词条正文语句时不能省略，不报 NEB0114。
#[test]
fn tail_block_close_skips_non_tail() {
    let src = "\n[f]甲\n如果:1==1\n    内\n如果尾\n尾\n\n[f]乙\n乙内\n";
    let d = build(src);
    assert!(
        !d.data.warnings.iter().any(|w| w.code == "NEB0114"),
        "闭合行后还有正文时不应报 NEB0114：{:?}",
        d.data.warnings
    );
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
    let named = "\n[JSON]状态\nstatus=文本:ok\nopen:false\n\n[f]main\n回:@状态{\nstatus::ok\n}\n%回%\n";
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
    let anon = "\n[JSON]状态\nstatus=文本:ok\nopen:false\n\n[f]main\n@状态{\nstatus::ok\n}\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(anon), "main"),
        "结构块赋值前后输出应一致"
    );

    // 嵌套结构块按层级配平，仍只报一次。
    let nested =
        "\n[JSON]状态\nstatus=文本:ok\n\n[f]main\n回:@状态{\nstatus::ok\n子:@{\n值::1\n}\n}\n%回%\n";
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
        "\n[JSON]状态\nstatus=文本:ok\nopen:false\n\n[f]main\n回:@状态{\nstatus::ok\n}\n%回%\n用:%回%\n";
    let d3 = build(reused);
    assert!(!d3.data.warnings.iter().any(|w| w.code == "NEB0092"));
}

/// 单行结构体复制 `let x:@名` 紧跟 `%x%` 与 `返回`：合并成 `返回 @名{}`，告警 NEB0092。
#[test]
fn redundant_assign_output_on_single_line_struct_ref() {
    let src = "\n[JSON]拒绝访问\nstatus=文本:error\nerror=文本:拒绝访问\n\n[f]main\nlet _体:@拒绝访问\n%_体%\n返回\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 7, "应指向赋值行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("返回 @拒绝访问{}"),
        "{}",
        hits[0].text
    );

    // 合并写法 `返回 @名{}` 与赋值写法返回值应一致；单行 `@名{}` 赋值同样等价 `@名`。
    let merged = "\n[JSON]拒绝访问\nstatus=文本:error\nerror=文本:拒绝访问\n\n[f]main\n返回 @拒绝访问{}\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "合并前后返回值应一致"
    );
    let braced = "\n[JSON]拒绝访问\nstatus=文本:error\nerror=文本:拒绝访问\n\n[f]main\nlet _体:@拒绝访问{}\n%_体%\n";
    assert_eq!(dic_run(&d, "main"), dic_run(&build(braced), "main"));

    // 后面还要读这个值、或输出行后不是 `返回` 时不报。
    for src in [
        "\n[JSON]状态\nstatus=文本:ok\n\n[f]main\nlet a:@状态\n%a%\n用:%a%\n",
        "\n[JSON]状态\nstatus=文本:ok\n\n[f]main\nlet a:@状态\n%a%\n用:1\n",
    ] {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0092"),
            "误报 NEB0092：{src:?}"
        );
    }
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

/// 别名在模块状态里已经定义（顶层或 `[f]初始化`）时，函数里赋值是在改模块状态，不能按纯别名提示 NEB0104。
#[test]
fn redundant_alias_assign_skips_module_state() {
    for src in [
        "\n线宽:1\n\n[函数]设置 宽度\n线宽:%宽度%\n结果:[%线宽%]\n\n[f]main\n$设置 3$\n",
        "\n[f]初始化\n线宽:1\n\n[函数]设置 宽度\n线宽:%宽度%\n结果:[%线宽%]\n\n[f]main\n$设置 3$\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0104")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0104：{src:?} => {:?}", d.data.warnings);
    }
}

/// `文:%路径%` 把函数参数复制成别名、后面只读 `%文%`：告警 NEB0104，改用参数后输出一致。
#[test]
fn redundant_alias_assign_warns() {
    let src = "\n[函数]取 路径\n文:%路径%\n结果:[%文%]\n\n[f]main\n$取 甲$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0104")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 3, "应指向赋值行：{:?}", hits[0]);
    assert!(hits[0].text.contains("%路径%"), "{}", hits[0].text);

    let inlined = "\n[函数]取 路径\n结果:[%路径%]\n\n[f]main\n$取 甲$\n";
    assert_eq!(dic_run(&d, "main"), dic_run(&build(inlined), "main"));
}

/// 右值不是参数、参数被重新赋值、别名还要再改、下一行裸输出、别名未读取时都不报 NEB0104。
#[test]
fn redundant_alias_assign_skips_unsafe_cases() {
    for src in [
        // 右值不是词条参数
        "\n[函数]取 路径\n临时:1\n文:%临时%\n结果:[%文%]\n\n[f]main\n$取 甲$\n",
        // 参数后面被重新赋值
        "\n[函数]取 路径\n文:%路径%\n路径:改\n结果:[%文%]\n\n[f]main\n$取 甲$\n",
        // 别名后面还要继续修改
        "\n[函数]取 路径\n文:%路径%\n%文%\n文:别的\n结果:[%文%]\n\n[f]main\n$取 甲$\n",
        // 别名还有字段写入
        "\n[函数]取 路径\n文:%路径%\n文.键:1\n结果:[%文%]\n\n[f]main\n$取 甲$\n",
        // 下一行就是裸 `%文%` 输出：交给 NEB0092
        "\n[函数]取 路径\n文:%路径%\n%文%\n\n[f]main\n$取 甲$\n",
        // 别名赋值后从未读取
        "\n[函数]取 路径\n文:%路径%\n结果:1\n\n[f]main\n$取 甲$\n",
        // 别名在嵌套块里赋值，可能不执行
        "\n[函数]取 路径\n如果:%路径%!=\n    文:%路径%\n如果尾\n结果:[%文%]\n\n[f]main\n$取 甲$\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0104")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0104：{src:?} => {hits:?}");
    }
}

/// 结构块 `消:@{ … }` 紧接 `消.content::%容%`：块内直接子行展开后逐字等价，告警 NEB0094。
#[test]
fn member_after_struct_block_warns() {
    let src = "\n[f]main\n角:user\n容:你好\n消:@{\nrole:%角%\n}\n消.content::%容%\n%消%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0094")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 8, "应指向块外那行字段写入：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("content::%容%"),
        "建议应给出块内写法：{}",
        hits[0].text
    );

    // 并入块内后输出应与块外写法一致。
    let merged = "\n[f]main\n角:user\n容:你好\n消:@{\nrole:%角%\ncontent::%容%\n}\n%消%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "块内 / 块外写法输出应一致"
    );
}

/// 块后连续多行字段写入只报一条并列出键名；换变量、追加块、内联 JSON 块、写在块前都不报。
#[test]
fn member_after_struct_block_groups_and_skips() {
    let multi = "\n[f]main\n消:@{\nrole::user\n}\n消.content::你好\n消.温度:0.7\n";
    let d = build(multi);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0094")
        .collect();
    assert_eq!(hits.len(), 1, "连续写入应合成一条：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 6, "应指向第一处：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("content") && hits[0].text.contains("温度"),
        "应列出全部键名：{}",
        hits[0].text
    );

    for src in [
        // 块后不是字段写入
        "\n[f]main\n消:@{\nrole::user\n}\n%消%\n",
        // 写的是别的变量
        "\n[f]main\n消:@{\nrole::user\n}\n别.content::你好\n",
        // 追加块：目标是数组，块内对象追加进去
        "\n[f]main\n列:[]\n列+:@{\nrole::user\n}\n",
        // 内联 JSON 块：块内是原样 JSON 文本
        "\n[f]main\n消:{\n\"role\":\"user\"\n}\n",
        // 字段写入写在块之前：块的 `变量:{}` 会把之前那份对象整个覆盖，不等价
        "\n[f]main\n消.content::你好\n消:@{\nrole::user\n}\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0094")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0094：{src:?} => {hits:?}");
    }
}

/// 建对象后连续写字段（含 `.成员:` 简写里的 `$JSON设置[$]`）：告警 NEB0111，并进块后输出一致。
#[test]
fn struct_block_field_merge_warns() {
    // 结构体复制后直接写字段：可改成 `体:@记录{ … }`。
    let src = "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{}\n体.甲::1\n体.乙::2\n%体.甲%|%体.乙%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0111")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 8, "应指向第一处字段写入：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("体:@记录{ … }"),
        "应给出结构块写法：{}",
        hits[0].text
    );
    let merged =
        "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{\n甲::1\n乙::2\n}\n%体.甲%|%体.乙%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "并进块前后输出应一致"
    );

    // 空实例 `体:@记录{}` 只写一个字段：块内那行直接顶掉原两行，也要提示。
    let src = "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{}\n体.甲::1\n%体.甲%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0111")
        .collect();
    assert_eq!(hits.len(), 1, "空实例写一处字段应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 8, "应指向那处字段写入：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("体:@记录{ … }") && hits[0].text.contains("甲::1"),
        "应给出结构块写法和块内那行：{}",
        hits[0].text
    );
    let merged = "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{\n甲::1\n}\n%体.甲%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "并进块前后输出应一致"
    );

    // 裸复制 `体:@记录` 只写一处字段：并进块里，少一次 JSON 读写。
    let src = "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录\n体.甲::1\n%体.甲%|%体.乙%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0111")
        .collect();
    assert_eq!(hits.len(), 1, "裸复制写一处字段应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 8, "应指向那处字段写入：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("体:@记录{ … }") && hits[0].text.contains("甲::1"),
        "应给出结构块写法和块内那行：{}",
        hits[0].text
    );
    let merged = "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{\n甲::1\n}\n%体.甲%|%体.乙%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "并进块前后输出应一致"
    );

    // 结构体只在运行期存在（这里没声明）：NEB0109 不报，按追加对象块提示。
    let src = "\n[f]main\n列:[]\n项:@未声明结构\n项.名::甲\n项.量:1\n列+:%项%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0111")
        .collect();
    assert_eq!(hits.len(), 1, "追加块写法应报 NEB0111：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains("列+:@未声明结构{"),
        "应给出追加块写法：{}",
        hits[0].text
    );

    // 结构体复制 + 成员简写：副本上的字段写入和赋给成员后的字段写入能一起并进块里。
    let src = "\n[JSON]上下文\n来源=文本:无\nrobot=文本:无\nappid=文本:无\n\n[函数:人]new 参数1 参数2\n上下文值:@上下文{}\n上下文值.来源::%参数1%\n人.上下文:%上下文值%\n人.上下文:$JSON设置文本 %人.上下文% robot %参数2%$\n人.上下文:$JSON设置文本 %人.上下文% appid %参数1%$\n\n[函数:人]看\n%人.上下文.来源%|%人.上下文.robot%|%人.上下文.appid%\n\n[f]main\np:new $人 甲 乙$\n$p.看$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0111")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains("上下文值:@上下文{ … }") && hits[0].text.contains("上下文:%上下文值%"),
        "应给出结构块写法并点名成员：{}",
        hits[0].text
    );
    let merged = "\n[JSON]上下文\n来源=文本:无\nrobot=文本:无\nappid=文本:无\n\n[函数:人]new 参数1 参数2\n上下文值:@上下文{\n来源::%参数1%\nrobot::%参数2%\nappid::%参数1%\n}\n人.上下文:%上下文值%\n\n[函数:人]看\n%人.上下文.来源%|%人.上下文.robot%|%人.上下文.appid%\n\n[f]main\np:new $人 甲 乙$\n$p.看$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "并进块前后输出应一致"
    );
}

/// 字段值读到对象本身、换缩进、整体追加、成员写入对不上目标时都不报 NEB0111。
#[test]
fn struct_block_field_merge_skips() {
    for src in [
        // 字段值读到对象本身：块内还没有这个变量
        "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{}\n体.甲:1\n体.乙:%体.甲%\n%体.乙%\n",
        // 字段写入在分支里，缩进不同
        "\n[JSON]记录\n甲=文本:无\n乙=文本:无\n\n[f]main\n体:@记录{}\n如果:1\n    体.甲::1\n    体.乙::2\n如果尾\n",
        // 整体追加交给 NEB0109
        "\n[JSON]项\n名=文本:无\n\n[f]main\n列:[]\n项:@项\n项.名::甲\n项.量:1\n列+:%项%\n",
        // 成员写入的实参不是 `%类名.成员%`
        "\n[JSON]记录\n甲=文本:无\n\n[f]main\n体:@记录{}\n上下文.上下文:%体%\n上下文.上下文:$JSON设置文本 %上下文.别的% 乙 2$\n",
        // 空声明后的字段写入运行期不是对象写入，不并进块
        "\n[f]main\n体:\n体.甲::1\n体.乙::2\n%体.甲%\n",
        // 结构块正文里的 `键:值` 不是赋值
        "\n[f]main\n消:@{\nrole::user\n温度:0.7\n}\n%消%\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0111")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0111：{src:?} => {hits:?}");
    }
}

/// 裸输出行（带参数结构体实例 / 单独 `$函数$`）后紧跟无值 `返回`：告警 NEB0113，合并后输出一致。
#[test]
fn output_before_return_warns() {
    let src = "\n[JSON]响应\nid=文本:无\ndata=文本:无\n\n[函数]处理 编号\n    如果:%编号%==7\n        @响应 \"%编号%\" 数据\n        返回\n    如果尾\n    完成\n\n[f]main\n$处理 7$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0113")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 9, "应指向无值返回：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("返回 @响应 \"%编号%\" 数据"),
        "应给出并入返回后的写法：{}",
        hits[0].text
    );
    let merged = "\n[JSON]响应\nid=文本:无\ndata=文本:无\n\n[函数]处理 编号\n    如果:%编号%==7\n        返回 @响应 \"%编号%\" 数据\n    如果尾\n    完成\n\n[f]main\n$处理 7$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "并入返回前后输出应一致"
    );

    // 单独一行的 `$函数$` 后紧跟无值 `返回`，同样可并入返回。
    let src = "\n[函数]子\n    甲\n\n[函数]取\n    如果:1\n        $子$\n        返回\n    如果尾\n    乙\n\n[f]main\n$取$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0113")
        .collect();
    assert_eq!(hits.len(), 1, "函数调用后紧跟返回应报一次：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains("返回 $子$"),
        "应给出并入返回后的写法：{}",
        hits[0].text
    );
}

/// 函数正文末尾的无值返回归 NEB0090、带值返回、`%变量%` 裸输出与匿名结构块都不报 NEB0113。
#[test]
fn output_before_return_skips() {
    for src in [
        // 函数正文末尾：归 NEB0090（建议整行删掉）
        "\n[函数]子\n    甲\n\n[函数]取\n    $子$\n    返回\n\n[f]main\n$取$\n",
        // 带值返回本来就不合并
        "\n[函数]取\n    如果:1\n        $子$\n        返回 甲\n    如果尾\n    乙\n",
        // `%变量%` 裸输出：合并场景交给 NEB0092
        "\n[函数]取\n    甲:1\n    如果:1\n        %甲%\n        返回\n    如果尾\n    乙\n",
        // 匿名结构块：归 NEB0097
        "\n[函数]取\n    如果:1\n        @{\n            甲:1\n        }\n        返回\n    如果尾\n    乙\n",
        // 同一词条上方已有别的裸输出行：`返回` 本来就在带出上方输出，不提示合并最后一行
        "\n[函数]甲\n    甲\n\n[函数]乙\n    乙\n\n[函数]取\n    如果:1\n        $甲$\n        $乙$\n        返回\n    如果尾\n    丙\n",
        // 外层上方已有裸输出行同样不提示
        "\n[函数]甲\n    甲\n\n[函数]乙\n    乙\n\n[函数]取\n    $甲$\n    如果:1\n        $乙$\n        返回\n    如果尾\n    丙\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0113")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0113：{src:?} => {hits:?}");
    }
}

/// `上2:[%图数%]` + `循环:j=0~%上2%`：方括号不算算术，中间变量只当上界，告警 NEB0095 并给出内联写法。
#[test]
fn bare_bracket_assign_warns_when_only_loop_bound() {
    let src = "\n[f]main\n图数:3\n上2:[%图数%]\n循环:j=0~%上2%\n次+:%j%\n结尾\n%次%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0095")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 4, "应指向赋值行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("循环:j=%图数%"),
        "应给出内联后的循环写法：{}",
        hits[0].text
    );

    // 删掉中间变量后输出应一致（起点是 0，顺手写成次数写法）。
    let merged = "\n[f]main\n图数:3\n循环:j=%图数%\n次+:%j%\n结尾\n%次%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "内联前后输出应一致"
    );
}

/// 方括号里只有一个变量但还另有读取：只提示「去掉方括号」，不提示删中间变量；带运算的写法不报。
#[test]
fn bare_bracket_assign_general_and_negatives() {
    let src = "\n[f]main\n数:3\n上2:[%数%]\n用=%上2%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0095")
        .collect();
    assert_eq!(hits.len(), 1, "应报一条：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 4, "{:?}", hits[0]);
    assert!(
        hits[0].text.contains("去掉方括号"),
        "应给出裸变量写法：{}",
        hits[0].text
    );
    assert!(
        !hits[0].text.contains("循环"),
        "不是循环上界时不应提循环：{}",
        hits[0].text
    );

    for src in [
        // 真的算术：两条路径都会求值
        "\n[f]main\n数:3\n上2:[%数%+0]\n循环:j=0~%上2%\n结尾\n",
        // 裸变量，没方括号
        "\n[f]main\n数:3\n上2:%数%\n循环:j=0~%上2%\n结尾\n",
        // `::` 原样文本：方括号是有意保留的
        "\n[f]main\n数:3\n上2::[%数%]\n%上2%\n",
        // 常量方括号，没有变量引用
        "\n[f]main\n上2:[1]\n%上2%\n",
        // 方括号只是值的一部分
        "\n[f]main\n数:3\n上2:[%数%] 后缀\n%上2%\n",
        // 方括号是模板标记（`[img=键]`），不是给变量加括号
        "\n[f]main\n键:abc\n文:[img=%键%]\n%文%\n",
        // 方括号里混了文字，不是纯变量引用
        "\n[f]main\n数:3\n上2:[x=%数%]\n%上2%\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0095")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0095：{src:?} => {hits:?}");
    }
}

/// `循环:j=0~%图数%` 起点写死 0：与次数写法等价，告警 NEB0096 并给出次数写法。
#[test]
fn loop_zero_start_warns() {
    let src = "\n[f]main\n图数:3\n循环:j=0~%图数%\n次+:%j%\n结尾\n%次%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0096")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 4, "应指向循环头：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("循环:j=%图数%"),
        "应给出次数写法：{}",
        hits[0].text
    );

    // 次数写法与原范围写法输出一致。
    let count = "\n[f]main\n图数:3\n循环:j=%图数%\n次+:%j%\n结尾\n%次%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(count), "main"),
        "两种写法输出应一致"
    );
}

/// 起点不为 0、缺端点、倒序、终点为 0 各有专属诊断，不重复报 NEB0096。
#[test]
fn loop_zero_start_skips() {
    for src in [
        // 起点不是 0：范围写法才是必需的
        "\n[f]main\n上:3\n循环:j=2~%上%\n结尾\n",
        // 缺终点：NEB0091
        "\n[f]main\n循环:j=0~\n结尾\n",
        // 倒序：NEB0041
        "\n[f]main\n循环:j=0~-1\n结尾\n",
        // 终点 0：NEB0041 / NEB0046 的地盘
        "\n[f]main\n循环:j=0~0\n结尾\n",
        // 本来就是次数写法
        "\n[f]main\n循环:j=3\n结尾\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0096")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0096：{src:?} => {hits:?}");
    }
}

/// `如果:$函数$==true`：函数结果本身就是布尔，`==true` 多余，告警 NEB0098。
#[test]
fn redundant_true_compare_warns() {
    let src = "\n[函数]检查 路\n如果:$存在文件 %路%$==true\n    有\n如果尾\n无\n\n[f]main\n$检查 不存在.txt$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0098")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向条件行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("如果:$存在文件 %路%$"),
        "建议应给出不带 ==true 的写法：{}",
        hits[0].text
    );

    // 去掉 `==true` 后输出应一致。
    let simple = "\n[函数]检查 路\n如果:$存在文件 %路%$\n    有\n如果尾\n无\n\n[f]main\n$检查 不存在.txt$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(simple), "main"),
        "`==true` 与省略写法输出应一致"
    );

    // `条件循环:` / `否则如果:` 同样认。
    let c = build("\n[函数]等 旗\n如果:%旗%==false\n    空转\n否则如果:$存在文件 无.txt$==true\n    有\n如果尾\n无\n\n[f]main\n$等 true$\n");
    let hits: Vec<_> = c
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0098")
        .collect();
    assert_eq!(hits.len(), 1, "否则如果 也要报：{:?}", hits);
}

/// `%变量%==true`、`!=true`、本来就省略、比较式之外的写法都不报 NEB0098。
#[test]
fn redundant_true_compare_skips() {
    for src in [
        // 变量可能是文本 / 数字，真值判断与 ==true 不等价
        "\n[函数]检查 旗\n如果:%旗%==true\n    有\n如果尾\n无\n",
        // `!=true` 归 NEB0102
        "\n[函数]检查 旗\n如果:%旗%!=true\n    无\n如果尾\n有\n",
        // 已经省略
        "\n[函数]检查 路\n如果:$存在文件 %路%$\n    有\n如果尾\n无\n",
        // 比的是字面量
        "\n[f]main\n如果:true==true\n    恒真\n如果尾\n",
        // 尾部不是 `$…$`
        "\n[f]main\n如果:%值%>3==true\n    大\n如果尾\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0098")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0098：{src:?} => {hits:?}");
    }
}

/// `如果:$函数$!=true`：等价写法是单目 `!`，告警 NEB0102。
#[test]
fn negated_true_compare_warns() {
    let src = "\n[函数]检查 路\n如果:$存在文件 %路%$!=true\n    无\n如果尾\n有\n\n[f]main\n$检查 不存在.txt$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0102")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向条件行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("如果:!$存在文件 %路%$"),
        "建议应给出单目 ! 的写法：{}",
        hits[0].text
    );

    // 改成 `!` 前缀后输出应一致。
    let simple = "\n[函数]检查 路\n如果:!$存在文件 %路%$\n    无\n如果尾\n有\n\n[f]main\n$检查 不存在.txt$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(simple), "main"),
        "`!=true` 与 `!` 前缀写法输出应一致"
    );

    // `否则如果:` / `条件循环:` 同样认。
    let c = build("\n[函数]等 旗\n如果:%旗%==false\n    空转\n否则如果:$存在文件 无.txt$!=true\n    无\n如果尾\n有\n\n[f]main\n$等 true$\n");
    let hits: Vec<_> = c
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0102")
        .collect();
    assert_eq!(hits.len(), 1, "否则如果 也要报：{:?}", hits);
}

/// `%变量%!=true`、比字面量、尾部不是 `$…$`、非 `!=` 的写法都不报 NEB0102。
#[test]
fn negated_true_compare_skips() {
    for src in [
        // 变量可能是文本 / 数字，`!` 的真值判断与 `!=true` 不等价
        "\n[函数]检查 旗\n如果:%旗%!=true\n    无\n如果尾\n有\n",
        // 比的是字面量
        "\n[f]main\n如果:true!=true\n    无\n如果尾\n有\n",
        // 尾部不是 `$…$`
        "\n[f]main\n如果:%值%>3!=true\n    无\n如果尾\n有\n",
        // 已经是单目 `!`
        "\n[函数]检查 路\n如果:!$存在文件 %路%$\n    无\n如果尾\n有\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0102")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0102：{src:?} => {hits:?}");
    }
}

/// `如果:[%甲%==1]`：整对 `[]` 会被剥掉再按普通条件求值，方括号不是逻辑分组，告警 NEB0099。
#[test]
fn cond_bracket_group_warns() {
    let src = "\n[f]main\n甲:1\n如果:[%甲%==1]\n有\n如果尾\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0099")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 4, "应指向条件行：{:?}", hits[0]);
    assert_eq!(hits[0].column, 4, "应指向方括号：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("如果:%甲%==1"),
        "建议应给出不带方括号的写法：{}",
        hits[0].text
    );

    // 去掉方括号后输出应一致。
    let plain = "\n[f]main\n甲:1\n如果:%甲%==1\n有\n如果尾\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(plain), "main"),
        "去方括号前后输出应一致"
    );

    // 用户示例原文：字面量比较同样走剥离逻辑。
    let lit = build("\n[f]main\n如果:[a==a]\n有\n如果尾\n");
    let hits: Vec<_> = lit
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0099")
        .collect();
    assert_eq!(hits.len(), 1, "`如果:[a==a]` 也要报：{:?}", hits);
    assert_eq!(hits[0].line, 3, "{:?}", hits[0]);
    assert!(
        hits[0].text.contains("如果:a==a"),
        "建议应写成 `如果:a==a`：{}",
        hits[0].text
    );

    // `否则如果:` 同样认。
    let else_if = "\n[f]main\n甲:1\n如果:%甲%==2\n无\n否则如果:[%甲%==1]\n有\n如果尾\n";
    let d = build(else_if);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0099")
        .collect();
    assert_eq!(hits.len(), 1, "否则如果 也要报：{:?}", hits);
    assert_eq!(hits[0].line, 6, "{:?}", hits[0]);

    // `条件循环:` 同样认，去掉方括号后输出一致。
    let looped = "\n[f]main\nn:0\n条件循环:[%n%<2]\nn:[%n%+1]\n次+:%n%\n结尾\n%次%\n";
    let d = build(looped);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0099")
        .collect();
    assert_eq!(hits.len(), 1, "条件循环 也要报：{:?}", hits);
    assert_eq!(hits[0].line, 4, "{:?}", hits[0]);
    let plain_loop = "\n[f]main\nn:0\n条件循环:%n%<2\nn:[%n%+1]\n次+:%n%\n结尾\n%次%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(plain_loop), "main"),
        "条件循环去掉方括号前后输出应一致"
    );
}

/// 方括号只包一个操作数、按位 / 三目 / 逻辑写法、括号不包到条件末尾都不报 NEB0099。
#[test]
fn cond_bracket_group_skips() {
    for src in [
        // 方括号只包住一个操作数：括号确实参与算术求值
        "\n[f]main\n甲:1\n如果:[%甲%]>0\n有\n如果尾\n",
        // 按位与：方括号这一路按位运算，去掉括号会变成逻辑与
        "\n[f]main\n甲:1\n如果:[%甲%&1]\n有\n如果尾\n",
        // 三目：算术求值器支持，条件解析器不认
        "\n[f]main\n甲:1\n如果:[%甲%>1?1:0]\n有\n如果尾\n",
        // 逻辑非在方括号里：走表达式求值器，真值规则与条件解析不同
        "\n[f]main\n甲:true\n如果:[!%甲%]\n无\n如果尾\n",
        // `&&` 写在方括号里：走表达式求值器，与条件解析不完全等价
        "\n[f]main\n甲:true\n乙:true\n如果:[%甲%&&%乙%]\n有\n如果尾\n",
        // 已经不用方括号
        "\n[f]main\n甲:1\n如果:%甲%==1\n有\n如果尾\n",
        // 空方括号
        "\n[f]main\n如果:[]\n有\n如果尾\n",
        // 方括号后面还有文本：括号没包到条件末尾
        "\n[f]main\n甲:1\n如果:[%甲%] 后缀\n有\n如果尾\n",
        // 嵌套方括号
        "\n[f]main\n甲:1\n如果:[[%甲%]==1]\n有\n如果尾\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0099")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0099：{src:?} => {hits:?}");
    }
}

/// `@{ … }` 紧跟无值 `返回`：可合并成 `返回 @{ … }`，告警 NEB0097。
#[test]
fn block_before_return_warns() {
    let src = "\n[函数]失败 错\n如果:%错%!=\n    @{\n        status:error\n        error::%错%\n    }\n    返回\n如果尾\nok\n\n[f]main\n$失败 出错了$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0097")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 8, "应指向那条 `返回`：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("返回 @{"),
        "建议应给出合并写法：{}",
        hits[0].text
    );

    // 合并后调用结果应完全一致（块直接把实例当返回值）。
    let merged = "\n[函数]失败 错\n如果:%错%!=\n    返回 @{\n        status:error\n        error::%错%\n    }\n如果尾\nok\n\n[f]main\n$失败 出错了$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "块 + 返回 与 返回 + 块 的输出应一致"
    );
}

/// 带变量名的块、带值返回、末尾返回（归 NEB0090）、已经合并、中间夹别的语句都不报 NEB0097。
#[test]
fn block_before_return_skips() {
    for src in [
        // 带变量名的块：闭合不输出实例，两种写法不等价
        "\n[函数]失败 错\n如果:%错%!=\n    出:@{\n        status:error\n    }\n    返回\n如果尾\nok\n",
        // 返回带值
        "\n[函数]失败 错\n如果:%错%!=\n    @{\n        status:error\n    }\n    返回 兜底\n如果尾\nok\n",
        // 函数正文末尾：NEB0090 的地盘（建议整行删掉）
        "\n[函数]失败\n@{\n    status:error\n}\n返回\n",
        // 已经是 `返回 @{`
        "\n[函数]失败\n返回 @{\n    status:error\n}\n",
        // 块与返回之间还夹着别的语句
        "\n[函数]失败 错\n如果:%错%!=\n    @{\n        status:error\n    }\n    文:留一手\n    返回\n如果尾\nok\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0097")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0097：{src:?} => {hits:?}");
    }
}

/// 触发词手写 `^` 开头 / `$` 结尾：匹配以整条消息为准，锚点冗余，告警 NEB0100。
#[test]
fn trigger_anchor_warns() {
    let src = "\n^开猜 (\\S+)$\n开局 %括号1%\n\n^状态$\n无\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0100")
        .collect();
    assert_eq!(hits.len(), 2, "两个触发词都应报：{:?}", d.data.warnings);
    assert_eq!(hits[0].level, "warning");
    assert_eq!(hits[0].line, 2, "应指向触发词行：{:?}", hits[0]);
    assert_eq!(hits[0].column, 1);
    assert!(
        hits[0].text.contains("开猜 (\\S+)"),
        "建议应给出不带锚点的写法：{}",
        hits[0].text
    );

    // 去掉锚点后命中文本一致：正则捕获组照旧。
    let plain = build("\n开猜 (\\S+)\n开局 %括号1%\n\n状态\n无\n");
    assert_eq!(
        dic_run(&d, "开猜 甲"),
        dic_run(&plain, "开猜 甲"),
        "去锚点前后输出应一致"
    );
    assert_eq!(dic_run(&d, "状态"), dic_run(&plain, "状态"));

    // 只有一头写锚点也认。
    let half = build("\n开猜 (.+)$\n开局\n\n^状态\n无\n");
    let hits: Vec<_> = half
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0100")
        .collect();
    assert_eq!(hits.len(), 2, "单侧锚点也要报：{:?}", hits);
}

/// 纯文本触发词、锚点在中间（`[^abc]` / `a$b`）、转义 `\$`、整条只有锚点：都不报 NEB0100。
#[test]
fn trigger_anchor_skips() {
    for src in [
        // 纯文本
        "\n签到\n好\n",
        // 正则但没有锚点
        "\n下子 (.+)\n好\n",
        // 结尾的 `$` 是转义出来的字面美元符
        "\n价格\\$\n好\n",
        // 整条就是锚点，没有可建议的替代写法
        "\n^\n好\n",
        // 函数 / 内部词条按名查找，不受触发词匹配影响
        "\n[函数]开猜\n好\n\n[f]main\n$开猜$\n",
    ] {
        let d = build(src);
        let hits: Vec<_> = d
            .data
            .warnings
            .iter()
            .filter(|w| w.code == "NEB0100")
            .collect();
        assert!(hits.is_empty(), "误报 NEB0100：{src:?} => {hits:?}");
    }
}

/// `a:%变量%` 紧跟 `%a%`：输出行可直接写 `%变量%`（赋值可能同时在写库状态），告警 NEB0092。
#[test]
fn redundant_assign_output_on_var_ref() {
    let src = "\n[f]main\n乙:值\na:%乙%\n%a%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 4, "应指向赋值行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("可直接写 `%乙%`"),
        "{}",
        hits[0].text
    );
    assert_eq!(dic_run(&d, "main"), "值", "简化输出行前后结果一致");

    // 后面还要读这个变量时不报。
    let reused = "\n[f]main\n乙:值\na:%乙%\n%a%\n用:%a%\n";
    let d2 = build(reused);
    assert!(!d2.data.warnings.iter().any(|w| w.code == "NEB0092"));

    // 右值带前后缀不是纯变量引用，不报。
    let mixed = "\n[f]main\n乙:值\na:前%乙%\n%a%\n";
    let d3 = build(mixed);
    assert!(!d3.data.warnings.iter().any(|w| w.code == "NEB0092"));
}

/// `x:$JSON追加 %x% {…}$` 的值是完整 JSON 对象时，提示改写成 `+:@{}` 块（NEB0042）；
/// 含引号但不是完整对象（改写后语义可能变）时保持沉默。
#[test]
fn json_append_object_literal_suggests_block_form() {
    let src = "\n[f]main\n列:$JSON追加 %列% {\"id\":\"a\",\"order\":1}$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0042")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains("+:@{"),
        "应引导到 +:@{{}} 块写法：{}",
        hits[0].text
    );

    // 含引号但不是合法对象：不报。
    let broken = "\n[f]main\n列:$JSON追加 %列% {\"id\":}$\n";
    let d2 = build(broken);
    assert!(
        !d2.data.warnings.iter().any(|w| w.code == "NEB0042"),
        "非法对象不应提示：{:?}",
        d2.data.warnings
    );

    // 无引号的值仍走短提示（变量追加）。
    let plain = "\n[f]main\n项:1\n列:$JSON追加 %列% %项%$\n";
    let d3 = build(plain);
    let hits3: Vec<_> = d3
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0042")
        .collect();
    assert_eq!(hits3.len(), 1, "{:?}", d3.data.warnings);
    assert!(
        hits3[0].text.contains("列+:%项%"),
        "变量追加应给短提示：{}",
        hits3[0].text
    );
}

/// 输出行后紧跟 `返回`：后面即使再读这个变量也到不了，结构块可合并成 `返回 @{ … }`。
#[test]
fn redundant_assign_output_before_return() {
    let src = "\n[f]main\n回:@{\nstatus::ok\n}\n%回%\n返回\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报一次：{:?}", d.data.warnings);
    assert!(hits[0].text.contains("返回 @{"), "{}", hits[0].text);

    // 变量中转同理：`返回 %乙%`。
    let var_src = "\n[f]main\n乙:值\na:%乙%\n%a%\n返回\n";
    let d2 = build(var_src);
    let hits2: Vec<_> = d2
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits2.len(), 1, "应报一次：{:?}", d2.data.warnings);
    assert!(hits2[0].text.contains("返回 %乙%"), "{}", hits2[0].text);

    // 输出行后面不是返回、且后面继续读：照旧不报。
    let reused = "\n[f]main\n乙:值\na:%乙%\n%a%\n用:%a%\n";
    let d3 = build(reused);
    assert!(!d3.data.warnings.iter().any(|w| w.code == "NEB0092"));
}

/// 带参数的单行结构体复制 `let x:@名 参数...` 紧跟 `%x%`：建议直接写 `@名 参数...`，告警 NEB0092。
#[test]
fn redundant_assign_output_on_struct_ref_with_args() {
    let src = "\n[JSON]甲\n值?=\n\n[f]main\nlet _体:@甲 \"x\"\n%_体%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0092")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains("@甲 \"x\""),
        "应建议直接写 `@甲 \"x\"`：{}",
        hits[0].text
    );

    let direct = "\n[JSON]甲\n值?=\n\n[f]main\n@甲 \"x\"\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(direct), "main"),
        "裸行结构体实例应与赋值 + 输出等价"
    );

    // 带 `返回` 的分支同样可合并成裸行（返回不会再清掉上一条输出）。
    let with_return = "\n[JSON]甲\n值?=\n\n[f]main\nlet _体:@甲 \"x\"\n%_体%\n返回\n";
    assert_eq!(
        dic_run(&build(with_return), "main"),
        dic_run(&build(direct), "main")
    );
}

/// 空变量：`空:` 之后没再赋值、又整行输出 `%空%`（NEB0105）；赋过非空值或当空实参时不报。
#[test]
fn empty_var_output_warns() {
    // 失败分支只是把空值当输出：可以删掉变量直接 `返回`。
    let src = "\n[函数]取 值\n空:\n如果:%值%==\n    %空%\n    返回\n如果尾\n%值%\n\n[f]main\n$取$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0105")
        .collect();
    assert_eq!(hits.len(), 1, "应报一次空变量：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向 `空:` 所在行：{:?}", hits[0]);
    assert_eq!(dic_run(&d, "main"), "", "空输出本身不变");

    // 同词条里赋过非空值：不是空占位。
    let assigned = "\n[函数]取 值\n空:\n空:%值%\n%空%\n\n[f]main\n$取 甲$\n";
    let d2 = build(assigned);
    assert!(
        !d2.data.warnings.iter().any(|w| w.code == "NEB0105"),
        "{:?}",
        d2.data.warnings
    );

    // `%空%` 当空实参（传给别的函数），不是整行输出：不报。
    let arg = "\n[函数]接 甲 乙\n%甲%|%乙%\n\n[函数]取\n空:\n$接 %空% x$\n\n[f]main\n$取$\n";
    let d3 = build(arg);
    assert!(
        !d3.data.warnings.iter().any(|w| w.code == "NEB0105"),
        "{:?}",
        d3.data.warnings
    );
}

/// 默认值 + 同变量「非空覆盖」块：`x:0` / `如果:%源%!=` / `x:%源%` / `如果尾`（NEB0106）。
#[test]
fn default_then_if_override_warns_ternary() {
    let src = "\n[函数]取 源\n百:0\n如果:%源%!=\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 50$|$取$|\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0106")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向默认值所在行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("百:[%源%?:0]"),
        "应给出 elvis 改写：{}",
        hits[0].text
    );

    // 与手写 elvis 输出一致：非空取源值，缺失回退 0。
    let ternary = "\n[函数]取 源\n百:[%源%?:0]\n%百%\n\n[f]main\n$取 50$|$取$|\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(ternary), "main"),
        "四行块与 elvis 写法应等价"
    );
}

/// 默认值不是数值 0、条件不是非空判断、块里有额外语句时都不报 NEB0106。
#[test]
fn default_then_if_override_skips_unsafe() {
    // 默认值是文本：源值 "0" 会走 elvis 回退，与原写法不同。
    let text_default = "\n[函数]取 源\n百:无\n如果:%源%!=\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 0$\n";
    // 没加方括号的表达式不会被求值，存的是文本而不是 0。
    let expr_default = "\n[函数]取 源\n百:0+1-1\n如果:%源%!=\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 1$\n";
    // `0.0` / `00` 也是原样文本，改成 elvis 后会统一成 `0`，展示层可能不同。
    let decimal_default = "\n[函数]取 源\n百:0.0\n如果:%源%!=\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 1$\n";
    let padded_default = "\n[函数]取 源\n百:00\n如果:%源%!=\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 1$\n";
    // 带引号的 0 可能是原样文本，不能按数值 0 兜底。
    let quoted_default = "\n[函数]取 源\n百:\"0\"\n如果:%源%!=\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 1$\n";
    // 条件不是 `!=` 空判断。
    let other_cond = "\n[函数]取 源\n百:0\n如果:%源%==x\n    百:%源%\n如果尾\n%百%\n\n[f]main\n$取 x$\n";
    // 块体还有别的语句。
    let multi_stmt = "\n[函数]取 源\n百:0\n如果:%源%!=\n    百:%源%\n    %百%\n如果尾\n%百%\n\n[f]main\n$取 1$\n";
    for (label, src) in [
        ("文本默认值", text_default),
        ("未求值表达式默认值", expr_default),
        ("小数默认值", decimal_default),
        ("补零默认值", padded_default),
        ("带引号默认值", quoted_default),
        ("其它条件", other_cond),
        ("多语句块", multi_stmt),
    ] {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0106"),
            "误报 NEB0106（{label}）：{:?}",
            d.data.warnings
        );
    }
}

/// 空声明紧跟同变量非空赋值：`文:` / `文:值` 的第一行是多余预赋值（NEB0107）；
/// 复合赋值 / 右值读自身 / 缩进不同 / 显式声明时不报。
#[test]
fn redundant_empty_decl_warns() {
    let src = "\n[函数]取 值\n文:\n文:%值%\n%文%\n\n[f]main\n$取 甲$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0107")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向空声明所在行：{:?}", hits[0]);

    // 删掉空声明后运行结果不变。
    let direct = "\n[函数]取 值\n文:%值%\n%文%\n\n[f]main\n$取 甲$\n";
    assert_eq!(dic_run(&d, "main"), dic_run(&build(direct), "main"));

    // 复合赋值读旧值、右值读自身、缩进不同、显式 let 声明：保留空重置，不报。
    let compound = "\n[函数]取 值\n文:\n文+:%值%\n%文%\n\n[f]main\n$取 甲$\n";
    let self_ref = "\n[函数]取 值\n文:旧\n文:%文%%值%\n%文%\n\n[f]main\n$取 甲$\n";
    let nested = "\n[函数]取 值\n文:\n如果:%值%!=\n    文:%值%\n如果尾\n%文%\n\n[f]main\n$取 甲$\n";
    let declared = "\n[函数]取 值\nlet 文:\n文:%值%\n%文%\n\n[f]main\n$取 甲$\n";
    for (label, src) in [
        ("复合赋值", compound),
        ("右值读自身", self_ref),
        ("缩进不同", nested),
        ("显式声明", declared),
    ] {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0107"),
            "误报 NEB0107（{label}）：{:?}",
            d.data.warnings
        );
    }
}

/// 连续几行给不同变量赋同一个值：可合并成多值赋值 `横,纵,宽,高:0`（NEB0108）。
#[test]
fn same_value_assigns_warn() {
    let src = "\n[f]main\n横:0\n纵:0\n宽:0\n高:0\n%横%%纵%%宽%%高%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0108")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向第一行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("横,纵,宽,高:0"),
        "建议文案应给出合并写法：{:?}",
        hits[0]
    );

    // 合并写法与原写法输出一致（右值只求值一次，每个变量写入同一个值）。
    let merged = "\n[f]main\n横,纵,宽,高:0\n%横%%纵%%宽%%高%\n";
    assert_eq!(dic_run(&build(merged), "main"), dic_run(&d, "main"));
}

/// 不同值 / 缩进不同 / 右值含调用 / 结构体与结构块正文 / 变量名超长时不报 NEB0108。
#[test]
fn same_value_assigns_no_false_positive() {
    let long_key = "甲".repeat(22);
    let long_key2 = "乙".repeat(22);
    let long = format!("\n[f]main\n{long_key}:0\n{long_key2}:0\n");
    let cases = [
        ("不同值", "\n[f]main\n横:0\n纵:1\n%横%%纵%\n".to_string()),
        (
            "缩进不同",
            "\n[f]main\n横:0\n如果:1\n    纵:0\n如果尾\n%横%%纵%\n".to_string(),
        ),
        (
            "右值含调用",
            "\n[f]main\n横:值$时间$\n纵:值$时间$\n%横%%纵%\n".to_string(),
        ),
        (
            "解构调用",
            "\n[f]main\n横:$对$\n纵:$对$\n%横%%纵%\n\n[函数]对\n[1,2]\n".to_string(),
        ),
        (
            "空行隔开",
            "\n[f]main\n横:0\n\n纵:0\n%横%%纵%\n".to_string(),
        ),
        (
            "空声明",
            "\n[f]main\n横:\n纵:\n%横%%纵%\n".to_string(),
        ),
        (
            "结构体正文",
            "\n[JSON]坐标\n横:0\n纵:0\n\n[f]main\n%坐标%\n".to_string(),
        ),
        (
            "结构块正文",
            "\n[f]main\n点:@{\n    横:0\n    纵:0\n}\n%点%\n".to_string(),
        ),
        (
            "嵌套结构块",
            "\n[f]main\n点:@{\n    信息:{\n        \"城市\":\"北京\"\n    }\n    横:0\n    纵:0\n}\n%点%\n"
                .to_string(),
        ),
        ("变量名超长", long),
    ];
    for (label, src) in cases {
        let d = build(&src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0108"),
            "误报 NEB0108（{label}）：{:?}",
            d.data.warnings
        );
    }

    // 每个变量名 ≤ 64 字节时，合计长度不再限制：长键名也能合并并给出提示。
    let key_a = "甲".repeat(21);
    let key_b = "乙".repeat(21);
    let long_ok = format!("\n[f]main\n{key_a}:0\n{key_b}:0\n%{key_a}%|%{key_b}%\n");
    let d = build(&long_ok);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0108")
        .collect();
    assert_eq!(hits.len(), 1, "长键名应按单变量名限制且给出合并提示：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains(&format!("{key_a},{key_b}:0")),
        "建议文案应给出合并写法：{:?}",
        hits[0]
    );
    let merged = format!("\n[f]main\n{key_a},{key_b}:0\n%{key_a}%|%{key_b}%\n");
    assert_eq!(dic_run(&build(&merged), "main"), dic_run(&d, "main"));
}

/// 连续几行 `.变量:0` 提示合并成 `.甲,.乙:0`，合并写法与原写法输出一致。
#[test]
fn dot_same_value_assigns_warn() {
    let src = "\n[f]main\n.甲:0\n.乙:0\n%甲%|%乙%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0108")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向第一行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains(".甲,.乙:0"),
        "建议文案应带前导点：{:?}",
        hits[0]
    );
    let merged = "\n[f]main\n.甲,.乙:0\n%甲%|%乙%\n";
    assert_eq!(dic_run(&build(merged), "main"), dic_run(&d, "main"));
}

/// `let 项:@甲` + `项.键::值` + `列+:%项%`：可合并成追加对象块 `列+:@甲{ … }`（NEB0109）。
#[test]
fn struct_copy_append_block_warns() {
    let src = "\n[JSON]插件目标\nid?=\n\n[f]main\n列:[]\n名单:[\"a\",\"b\"]\n遍历:i,编号=%名单%\n    let 项:@插件目标\n    项.id::%编号%\n    列+:%项%\n结尾\n%列%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0109")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 9, "应指向结构体复制行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("列+:@插件目标{"),
        "建议应给出追加块写法：{}",
        hits[0].text
    );

    // 合并成追加块后输出应一致。
    let merged = "\n[JSON]插件目标\nid?=\n\n[f]main\n列:[]\n名单:[\"a\",\"b\"]\n遍历:i,编号=%名单%\n    列+:@插件目标{\n        id::%编号%\n    }\n结尾\n%列%\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "追加块与原写法输出应一致"
    );
}

/// 空实例 `项:@甲{}` 与裸复制等价，同样可合并成追加对象块（NEB0109）。
#[test]
fn struct_copy_append_block_empty_instance_warns() {
    let src = "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲{}\n项.v::1\n列+:%项%\n%列%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0109")
        .collect();
    assert_eq!(hits.len(), 1, "空实例应报且只报一次：{:?}", d.data.warnings);
    assert!(
        hits[0].text.contains("列+:@甲{"),
        "建议应给出追加块写法：{}",
        hits[0].text
    );

    // 花括号里带字段的内联实例不是空复制，不报。
    let filled = "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲{v:1}\n项.v::2\n列+:%项%\n%列%\n";
    let d = build(filled);
    assert!(
        !d.data.warnings.iter().any(|w| w.code == "NEB0109"),
        "非空实例不应报 NEB0109：{:?}",
        d.data.warnings
    );
}

/// 带参单行结构体实例后紧跟整体追加：提示直接写 `目标+:@结构名 参数...`，两种写法结果一致。
#[test]
fn struct_instance_with_args_can_append_directly() {
    let old = "\n[JSON]库项\nname?=\ncount:0\n\n[f]main\n果:[]\n名:甲\n库:@库项 \"%名%\" 3\n果+:%库%\n%果%\n";
    let direct = "\n[JSON]库项\nname?=\ncount:0\n\n[f]main\n果:[]\n名:甲\n果+:@库项 \"%名%\" 3\n%果%\n";
    let d_old = build(old);
    let hits: Vec<_> = d_old
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0109")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d_old.data.warnings);
    assert_eq!(hits[0].line, 9, "应指向结构体实例行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("果+:@库项 \"%名%\" 3"),
        "建议应给出直接追加写法：{}",
        hits[0].text
    );
    let d_new = build(direct);
    assert!(
        !d_new.data.warnings.iter().any(|w| w.code == "NEB0109"),
        "直接追加不应告警：{:?}",
        d_new.data.warnings
    );
    let out_old = dic_run(&d_old, "main");
    let out_new = dic_run(&d_new, "main");
    assert_eq!(out_old, out_new, "直接追加与原写法输出应一致");
    assert!(out_new.contains("\"name\":\"甲\""), "带引号参数应按文本：{out_new}");
    assert!(out_new.contains("\"count\":3"), "不带引号参数应按数字：{out_new}");
}

/// 字段值读取自身 / 追加后复用变量 / 分支内写入 / 未声明的结构体 / 追加不是纯变量引用都不报 NEB0109。
#[test]
fn struct_copy_append_block_skips() {
    let cases = [
        // 字段值读了这个变量本身
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n项.v::%项%\n列+:%项%\n%列%\n",
        // 追加之后还读取这个变量
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n项.v::1\n列+:%项%\n%项%\n",
        // 字段写入在分支里（缩进更深）
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n如果:1\n    项.v::1\n如果尾\n列+:%项%\n%列%\n",
        // 结构体未声明
        "\n[f]main\n列:[]\nlet 项:@没有这个\n项.v::1\n列+:%项%\n%列%\n",
        // 追加的不是纯变量引用
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n项.v::1\n列+:%项%x\n%列%\n",
        // 最后不是追加，而是函数调用
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n项.v::1\n$吃 %项%$\n%列%\n",
        // 字段写到别的变量
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n别.v::1\n列+:%项%\n%列%\n",
    ];
    for (i, src) in cases.iter().enumerate() {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0109"),
            "误报 NEB0109（第 {} 例）：{:?}",
            i + 1,
            d.data.warnings
        );
    }
}

/// 同名变量在**别的词条**里被读取，不压制本词条的 NEB0109（作用域只看本词条）。
#[test]
fn struct_copy_append_block_ignores_other_entries() {
    let src = "\n[JSON]甲\nv?=\n\n[f]建\n列:[]\nlet 项:@甲\n项.v::1\n列+:%项%\n%列%\n\n[f]读\n项:别的\n%项%\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0109")
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "别的词条读同名变量不应压制提示：{:?}",
        d.data.warnings
    );

    // 本词条里追加之后还读，仍然不报。
    let same = "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n项.v::1\n列+:%项%\n%项%\n";
    let d = build(same);
    assert!(
        !d.data.warnings.iter().any(|w| w.code == "NEB0109"),
        "本词条复用变量时不应报 NEB0109：{:?}",
        d.data.warnings
    );
}

/// 外层判断体只套一条嵌套判断：两个条件可合并成一条 `&&` 条件（NEB0110）。
#[test]
fn nested_if_merge_warns() {
    let nested = "\n[函数]判 群 友 临\n如果:%群%==\n    如果:%友%==\n        返回 全空\n    如果尾\n如果尾\n返回 有值\n\n[f]main\n$判$|$判 甲$|$判 甲 乙$\n";
    let d = build(nested);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0110")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 3, "应指向外层判断行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("如果:%群%==&&%友%=="),
        "建议应给出合并写法：{}",
        hits[0].text
    );

    // 合并成一个条件后输出应一致（含空值比较与 `&&` 组合）。
    let merged = "\n[函数]判 群 友 临\n如果:%群%==&&%友%==\n    返回 全空\n如果尾\n返回 有值\n\n[f]main\n$判$|$判 甲$|$判 甲 乙$\n";
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&build(merged), "main"),
        "合并写法与原写法输出应一致"
    );
}

/// 内层带 `否则`、外层块体还有别的语句、条件含 `||` / `$调用$`、内层不比外层更深时不报 NEB0110。
#[test]
fn nested_if_merge_skips() {
    let cases = [
        // 内层有 否则 分支
        "\n[f]main\n如果:1==1\n    如果:1==1\n        x:甲\n    否则\n        x:乙\n    如果尾\n如果尾\n%x%\n",
        // 外层块体除嵌套判断外还有语句
        "\n[f]main\n如果:1==1\n    文:甲\n    如果:1==1\n        文:乙\n    如果尾\n如果尾\n%文%\n",
        // 条件含 `||`
        "\n[f]main\n如果:1==1||2==2\n    如果:1==1\n        x:甲\n    如果尾\n如果尾\n%x%\n",
        // 条件含 `$调用$`
        "\n[函数]真\n返回 true\n\n[f]main\n如果:$真$\n    如果:1==1\n        x:甲\n    如果尾\n如果尾\n%x%\n",
        // 内层与外层同缩进
        "\n[f]main\n如果:1==1\n如果:1==1\n    x:甲\n如果尾\n如果尾\n%x%\n",
    ];
    for (i, src) in cases.iter().enumerate() {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0110"),
            "误报 NEB0110（第 {} 例）：{:?}",
            i + 1,
            d.data.warnings
        );
    }
}

/// `%变量%` 实参是结构化列表时按值传递：元素里的空格不会被当成实参分隔符。
#[test]
fn structured_list_arg_is_passed_by_value() {
    let src = "\n[函数]吃列表 列表\n返回 %列表%\n\n[f]main\n源:[\"a b\",\"c\"]\n$吃列表 %源%$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "[\"a b\",\"c\"]", "got {:?}", out);
}

/// 同一个坑的文本形态：传纯文本变量时仍按原有语义插值，不做结构复制。
#[test]
fn plain_text_arg_still_interpolates() {
    let src = "\n[函数]吃文本 文本\n返回 %文本%\n\n[f]main\n源:你好\n$吃文本 %源%$\n";
    let out = dic_run(&build(src), "main");
    assert_eq!(out, "你好", "got {:?}", out);
}

/// 同一文件同名顶层函数只命中先定义的那份：重复定义告警 NEB0112。
#[test]
fn duplicate_function_warns() {
    let src = "\n[f]a\n甲\n\n[f]a\n乙\n\n[f]main\n$a$\n";
    let d = build(src);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0112")
        .collect();
    assert_eq!(hits.len(), 1, "应只报一处重复定义：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 5, "应指向后一份定义：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("第 2 行"),
        "应指出先定义的行：{}",
        hits[0].text
    );
    assert_eq!(dic_run(&d, "main"), "甲", "运行期只命中先定义的那份");
}

/// `[广播函数]` 同名会全部执行，不算冲突，不报 NEB0112。
#[test]
fn duplicate_broadcast_function_not_warned() {
    let src = "\n[广播函数]收到\n甲\n\n[广播函数]收到\n乙\n\n[f]main\n广播 $收到$\n";
    let d = build(src);
    assert!(
        !d.data.warnings.iter().any(|w| w.code == "NEB0112"),
        "广播函数不应报重复定义：{:?}",
        d.data.warnings
    );
}

/// 单行内联 JSON 值只用于紧接着的整体追加：可直接写进追加里（NEB0119）。
#[test]
fn redundant_append_assign_warns() {
    let old = "\n[f]main\n列:[]\n编号:7\n标题:设置\n图标:Setting\n排序:95\n项:{\"id\":\"%编号%\",\"title\":\"%标题%\",\"icon\":\"%图标%\",\"order\":%排序%}\n列+:%项%\n%列%\n";
    let d = build(old);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0119")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 8, "应指向赋值行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("列+:{\"id\":\"%编号%\""),
        "建议应给出直接追加写法：{}",
        hits[0].text
    );

    let direct = "\n[f]main\n列:[]\n编号:7\n标题:设置\n图标:Setting\n排序:95\n列+:{\"id\":\"%编号%\",\"title\":\"%标题%\",\"icon\":\"%图标%\",\"order\":%排序%}\n%列%\n";
    let d_new = build(direct);
    assert!(
        !d_new.data.warnings.iter().any(|w| w.code == "NEB0119"),
        "直接追加不应告警：{:?}",
        d_new.data.warnings
    );
    let out_old = dic_run(&d, "main");
    let out_new = dic_run(&d_new, "main");
    assert_eq!(out_old, out_new, "直接追加与原写法输出应一致");
    assert!(out_new.contains("\"id\":\"7\""), "插值应正常：{out_new}");
}

/// 方括号算术赋值只用于下一行判断：可直接写进条件里（NEB0120）。
#[test]
fn redundant_cond_assign_warns() {
    let old = "\n[f]main\n刷:100\n今:230\n如果:%刷%!=\n    差:[%今%-%刷%]\n    如果:%差%<120\n        早\n    否则\n        晚\n    如果尾\n如果尾\n";
    let d = build(old);
    let hits: Vec<_> = d
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0120")
        .collect();
    assert_eq!(hits.len(), 1, "应报且只报一次：{:?}", d.data.warnings);
    assert_eq!(hits[0].line, 6, "应指向赋值行：{:?}", hits[0]);
    assert!(
        hits[0].text.contains("如果:[%今%-%刷%]<120"),
        "建议应给出直接判断写法：{}",
        hits[0].text
    );

    let direct = "\n[f]main\n刷:100\n今:230\n如果:%刷%!=\n    如果:[%今%-%刷%]<120\n        早\n    否则\n        晚\n    如果尾\n如果尾\n";
    let d_new = build(direct);
    assert!(
        !d_new.data.warnings.iter().any(|w| w.code == "NEB0120"),
        "直接判断不应告警：{:?}",
        d_new.data.warnings
    );
    assert_eq!(
        dic_run(&d, "main"),
        dic_run(&d_new, "main"),
        "直接写进条件与原写法输出应一致"
    );
}

/// 前面写过 / 读过、条件后还读、缩进不同、含调用、裸条件等不提示（NEB0120）。
#[test]
fn redundant_cond_assign_skips() {
    let cases = [
        // 前面给同名变量写过值：删掉这行条件会读到旧值
        "\n[f]main\n差:1\n今:230\n刷:100\n差:[%今%-%刷%]\n如果:%差%<120\n早\n如果尾\n",
        // 赋值前已经读过同名变量
        "\n[f]main\n今:230\n刷:100\n差:0\n%差%\n差:[%今%-%刷%]\n如果:%差%<120\n早\n如果尾\n",
        // 判断之后还会读取变量
        "\n[f]main\n今:230\n刷:100\n差:[%今%-%刷%]\n如果:%差%<120\n    %差%\n如果尾\n",
        // 判断分支里改写同名变量（夹取）后继续使用
        "\n[f]main\n今:230\n刷:100\n差:[%今%-%刷%]\n如果:%差%<120\n    差:120\n如果尾\n%差%\n",
        // 判断在分支里（缩进不同）
        "\n[f]main\n今:230\n刷:100\n差:[%今%-%刷%]\n如果:1\n    如果:%差%<120\n        早\n    如果尾\n如果尾\n",
        // 右值含函数调用
        "\n[函数]取\n130\n\n[f]main\n差:[$取$-1]\n如果:%差%<120\n早\n如果尾\n",
        // 右值是单个变量引用（交给 NEB0095）
        "\n[f]main\n原:10\n差:[%原%]\n如果:%差%<120\n早\n如果尾\n",
        // 条件只是裸 `%差%` 判断
        "\n[f]main\n今:230\n刷:100\n差:[%今%-%刷%]\n如果:%差%\n早\n如果尾\n",
        // 右值不是方括号算术表达式
        "\n[f]main\n今:230\n刷:100\n差:%今%\n如果:%差%<120\n早\n如果尾\n",
        // 模块作用域变量可能被其他文件读取
        "\n[f]初始化\n差:[1+2]\n\n[f]main\n如果:%差%<120\n早\n如果尾\n",
    ];
    for (i, src) in cases.iter().enumerate() {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0120"),
            "误报 NEB0120（第 {} 例）：{:?}",
            i + 1,
            d.data.warnings
        );
    }
}

/// 前面已读 / 追加后还读 / 缩进不同 / 含调用 / 结构复制 / 非 JSON 值不作为追加赋值提示（NEB0119）。
#[test]
fn redundant_append_assign_skips() {
    let cases = [
        // 赋值前已经读过同名变量
        "\n[f]main\n列:[]\n项:1\n%项%\n项:{\"a\":1}\n列+:%项%\n%列%\n",
        // 追加之后还会读取变量
        "\n[f]main\n列:[]\n项:{\"a\":1}\n列+:%项%\n%项%\n",
        // 追加在分支里（缩进不同）
        "\n[f]main\n列:[]\n项:{\"a\":1}\n如果:1\n    列+:%项%\n如果尾\n",
        // 右值含函数调用
        "\n[函数]取\n{\"a\":1}\n\n[f]main\n列:[]\n项:$取$\n列+:%项%\n%列%\n",
        // 结构体复制交给 NEB0109
        "\n[JSON]甲\nv?=\n\n[f]main\n列:[]\nlet 项:@甲\n项.v::1\n列+:%项%\n%列%\n",
        // 追加的是原样文本（+::），内联 JSON 会改变存储类型
        "\n[f]main\n列:[]\n项:{\"a\":1}\n列+::%项%\n%列%\n",
        // 右值不是 JSON 值
        "\n[f]main\n列:[]\n项:甲\n列+:%项%\n%列%\n",
        // 模块作用域变量（[f]初始化）可能被其他文件读取
        "\n[f]初始化\n项:{\"a\":1}\n\n[f]main\n列:[]\n列+:%项%\n%列%\n",
    ];
    for (i, src) in cases.iter().enumerate() {
        let d = build(src);
        assert!(
            !d.data.warnings.iter().any(|w| w.code == "NEB0119"),
            "误报 NEB0119（第 {} 例）：{:?}",
            i + 1,
            d.data.warnings
        );
    }
}
