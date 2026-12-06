use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// `[...]` 与 `$计算` 对取模给出一致结果。
#[test]
fn modulo_agrees_in_brackets_and_calc() {
    let src = "\n[f]main\n一:[5%2]\n二:$计算 5%2$\n三:[7 % 2]\n四:$计算 7 % 2$\n=%一%/%二%/%三%/%四%\n";
    assert_eq!(run_src(src), "=1/1/1/1");
}

/// 取模与 `$计算` 一样按欧几里得取余（结果与除数同号）。
#[test]
fn signed_modulo_matches_calc() {
    let src = "\n[f]main\n一:[-7 % 3]\n二:$计算 -7 % 3$\n三:[7 % -3]\n四:$计算 7 % -3$\n=一%一%=%二% 三%三%=%四%\n";
    let out = run_src(src);
    assert!(out.contains("一2=2"), "output was {out:?}");
    assert!(out.contains("三-2=-2"), "output was {out:?}");
}

/// 位运算、位移、幂在两种写法下一致。
#[test]
fn bit_ops_agree_in_brackets_and_calc() {
    let src = "\n[f]main\n\
一:[6&3]\n二:$计算 6&3$\n\
三:[6|3]\n四:$计算 6|3$\n\
五:[1<<3]\n六:$计算 1<<3$\n\
七:[2^10]\n八:$计算 2^10$\n\
=%一%/%二%/%三%/%四%/%五%/%六%/%七%/%八%\n";
    assert_eq!(run_src(src), "=2/2/7/7/8/8/1024/1024");
}

/// 异或与按位取反在两种写法下一致。
#[test]
fn xor_and_bitnot_agree() {
    let src = "\n[f]main\n一:[5 异或 3]\n二:$计算 5 异或 3$\n三:[按位取反 0]\n四:$计算 按位取反 0$\n=%一%/%二%/%三%/%四%\n";
    assert_eq!(run_src(src), "=6/6/-1/-1");
}

/// `%变量%` 插值与取模可以在同一表达式里共存。
#[test]
fn interpolation_and_modulo_coexist() {
    let src = "\n[f]main\na:5\n一:[%a%+1]\n二:[%a% % 2]\n三:$计算 %a% % 2$\n=%一%/%二%/%三%\n";
    assert_eq!(run_src(src), "=6/1/1");
}

/// 条件里的 `[...]` 与赋值使用同一套求值。
#[test]
fn bracket_condition_uses_same_engine() {
    let src = "\n[f]main\na:5\n如果:[%a% % 2]==1\n    奇数\n否则\n    偶数\n结束\n如果:[%a% % 2]==0\n    错\n否则\n    对\n结束\n";
    let out = run_src(src);
    assert!(out.contains("奇数"), "output was {out:?}");
    assert!(out.contains("对"), "output was {out:?}");
    assert!(!out.contains("偶数"), "output was {out:?}");
    assert!(!out.contains("错"), "output was {out:?}");
}

/// 条件整体写成 `[...]` 时，方括号只是表达式外壳，不该影响比较结果。
/// `如果:[%a%<0]`、`如果:[(%a%<0)]`、`如果:%a%<0` 三者必须一致。
#[test]
fn bracket_wrapped_condition_equals_bare_condition() {
    for cond in ["[%a%<0]", "[(%a%<0)]", "%a%<0", "(%a%<0)"] {
        let src = format!("\n[f]main\na:-1\n如果:{cond}\n    命中\n否则\n    落空\n如果尾\n");
        let out = run_src(&src);
        assert!(out.contains("命中"), "cond={cond} 应判真，output={out:?}");
        assert!(!out.contains("落空"), "cond={cond} 不该走否则，output={out:?}");

        let src = format!("\n[f]main\na:5\n如果:{cond}\n    命中\n否则\n    落空\n如果尾\n");
        let out = run_src(&src);
        assert!(out.contains("落空"), "cond={cond} 应判假，output={out:?}");
    }
}

/// `[...]` 内与方括号外一样支持 `&&` / `||` / `!`。
#[test]
fn logical_operators_work_in_brackets_too() {
    let src = "\n[f]main\na:1\nb:1\n\
如果:%a%==1&&%b%==1\n    且命中\n否则\n    且落空\n如果尾\n\
a:0\n如果:%a%==0||%b%==1\n    或命中\n否则\n    或落空\n如果尾\n";
    let out = run_src(src);
    assert!(out.contains("且命中"), "output was {out:?}");
    assert!(out.contains("或命中"), "output was {out:?}");
    assert!(!out.contains("落空"), "output was {out:?}");

    for (setup, cond) in [
        ("a:1\nb:1\n", "[%a%&&%b%]"),
        ("a:0\nb:1\n", "[%a%||%b%]"),
        ("a:0\n", "[!%a%]"),
        ("a:2\nb:1\n", "[%a%>1&&%b%<2]"),
    ] {
        let out = run_src(&format!(
            "\n[f]main\n{setup}如果:{cond}\n    命中\n否则\n    落空\n如果尾\n"
        ));
        assert!(
            out.contains("命中") && !out.contains("落空"),
            "cond={cond} 应判真，output={out:?}"
        );
    }
}

/// 嵌套 `[]` 分组由内向外求值；`()` 不再是表达式语法。
#[test]
fn nested_brackets_group_and_parens_are_plain_text() {
    let src = "\n[f]main\nx:[[1+2]*3]\n%x%\n[(1+2)*3]\n";
    let out = run_src(src);
    assert!(out.contains('9'), "output was {out:?}");
    assert!(out.contains("[(1+2)*3]"), "output was {out:?}");
}

/// 方括号条件仍按位运算求值。
#[test]
fn bracket_condition_keeps_bit_ops() {
    let src = "\n[f]main\na:6\nb:3\n如果:[%a%&%b%]\n    与命中\n否则\n    与落空\n如果尾\n";
    let out = run_src(src);
    assert!(out.contains("与命中"), "output was {out:?}");
    assert!(!out.contains("与落空"), "output was {out:?}");
}

/// 非表达式方括号保持原样，字符类仍会被当算术。
#[test]
fn non_expression_brackets_are_preserved() {
    let src = "\n[f]main\n字母:[a-z]\n数字:[0-9]\n列表:[1,2]\n字母=%字母%\n数字=%数字%\n列表=%列表%\n";
    let out = run_src(src);
    assert!(out.contains("字母=[a-z]"), "output was {out:?}");
    assert!(out.contains("数字=-9"), "output was {out:?}");
    assert!(out.contains("列表=[1,2]"), "output was {out:?}");
}

/// `in` 对对象按「键是否存在」判断，对列表仍按成员判断。
#[test]
fn in_operator_checks_object_keys() {
    let src = "\n[f]main\n\
体::{\"content\":\"你好\",\"path\":\"a.n\"}\n\
如果:content in %体%\n    有键\n否则\n    无键\n如果尾\n\
如果:missing in %体%\n    误中\n否则\n    没键\n如果尾\n\
表::[\"甲\",\"乙\"]\n\
如果:甲 in %表%\n    在表\n否则\n    不在表\n如果尾\n";
    let out = run_src(src);
    assert!(out.contains("有键"), "output was {out:?}");
    assert!(!out.contains("无键"), "output was {out:?}");
    assert!(out.contains("没键"), "output was {out:?}");
    assert!(!out.contains("误中"), "output was {out:?}");
    assert!(out.contains("在表"), "output was {out:?}");
    assert!(!out.contains("不在表"), "output was {out:?}");
}
