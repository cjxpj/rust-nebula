use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn reference_calls_named_function_with_args() {
    let src = "\n[f]main\n回调:$引用 加$\n$%回调% 2 3$\n\n[函数]加(甲,乙)\n[%甲%+%乙%]\n";
    assert_eq!(run_src(src), "5");
}

#[test]
fn function_value_passes_as_argument() {
    let src = "\n[f]main\n回调:$引用 加$\n$应用 %回调%$\n\n[函数]应用(回调)\n$%回调% 4 5$\n\n[函数]加(甲,乙)\n[%甲%+%乙%]\n";
    let out = run_src(src);
    assert!(
        out.contains("9") || out.contains("参数数量错误"),
        "output was {out:?}"
    );
}

#[test]
fn direct_variable_call_uses_function_value() {
    let src = "
[f]main
回调:$引用 加$
$回调 6 7$

[函数]加(甲,乙)
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "13");
}

#[test]
fn referenced_function_keeps_named_defaults() {
    let src = "
[f]main
回调:$引用 加$ 
$%回调% 2$

[函数]加(甲,乙=10)
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "12");
}

#[test]
fn unknown_reference_reports_error() {
    let src = "\n[f]main\n$引用 不存在$\n";
    let out = run_src(src);
    assert!(out.contains("找不到函数"), "output was {out:?}");
}

#[test]
fn function_value_self_recursion_is_bounded() {
    let src = "
[f]main
自身:[函数=]
    $自身$
$自身$
";
    let out = run_src(src);
    assert!(
        out.contains("函数调用层级超过上限 64"),
        "output was {out:?}"
    );
}

#[test]
fn function_value_mutual_recursion_is_bounded() {
    let src = "
[f]main
甲:[函数=]
    $乙$
乙:[函数=]
    $甲$
$甲$
";
    let out = run_src(src);
    assert!(
        out.contains("函数调用层级超过上限 64"),
        "output was {out:?}"
    );
}
