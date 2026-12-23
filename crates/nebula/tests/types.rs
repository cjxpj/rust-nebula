use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn typed_parameter_accepts_matching_value() {
    let src = "
[f]main
$加 2 3$

[函数]加 甲:数值 乙:数值
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "5");
}

#[test]
fn typed_parameter_rejects_mismatch_as_type_error() {
    let src = "\n[f]main\ntry=错:\n    $加 文本 3$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]加 甲:数值 乙:数值\n[%甲%+%乙%]\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "output was {out:?}");
    assert!(out.contains("参数「甲」"), "output was {out:?}");
    assert!(out.contains("期望 数值"), "output was {out:?}");
}

#[test]
fn optional_parameter_may_be_missing() {
    let src = "
[f]main
$问候$

[函数]问候 名:文本?
你好%名%
";
    let out = run_src(src);
    assert!(out.contains("你好"), "output was {out:?}");
}

#[test]
fn typed_default_value_is_accepted() {
    let src = "
[f]main
$加 2$

[函数]加 甲:数值 乙:数值=10
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "12");
}

#[test]
fn type_check_builtin_reports_true_and_false() {
    let src = "[f]main
a:$类型检查 5 数值$
b:$类型检查 文本 数值$
%a%/%b%
";
    let out = run_src(src);
    assert!(out.contains("true/false"), "output was {out:?}");
}

#[test]
fn type_assert_builtin_reports_structured_error() {
    let src = "[f]main\ntry=错:\n    $类型断言 [1+2] 空$\n结束\n类型=%错.类型%\n信息=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "output was {out:?}");
    assert!(out.contains("类型断言失败"), "output was {out:?}");
}

#[test]
fn unknown_parameter_type_reports_neb0052() {
    let src = "
[f]main
$加 1$

[函数]加 甲:未知
[%甲%]
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns.iter().any(|w| w.code == "NEB0052"),
        "warnings were {warns:?}"
    );
}
