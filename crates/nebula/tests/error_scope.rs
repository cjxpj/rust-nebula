//! 错误捕获变量与作用域规则（S 线 error_scope 一致性测试）。
use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let src = format!("\n{src}");
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

#[test]
fn error_variable_visible_after_try_block() {
    let out = run_src("[f]main\ntry=错:\n    $报错 内部错误$\n结束\n值=%错.信息%\n");
    assert!(out.contains("值=内部错误"), "output was {out:?}");
}

#[test]
fn error_variable_keeps_error_object_fields_after_block() {
    let out = run_src("[f]main\ntry=错:\n    $抛出 业务 下单失败 {\"单\":\"A\"}$\n结束\n类型=%错.类型% 详情=%错.详情.单%\n");
    assert!(out.contains("类型=业务"), "output was {out:?}");
    assert!(out.contains("详情=A"), "output was {out:?}");
}

#[test]
fn finally_sees_raw_error_but_catch_var_binds_after_finally() {
    // 当前语义：finally 先于 catch 变量赋值执行；清理块通过 `%报错%` 读取错误，`%错%` 在结束后才写入。
    let out = run_src("[f]main\ntry=错:\n    $报错 原始错误$\n结束\nfinally:\n    清理看到=%报错.信息%|捕获变量=[%错%]，\n结束\n尾\n");
    assert!(out.contains("清理看到=原始错误"), "output was {out:?}");
    assert!(out.contains("捕获变量=[]"), "output was {out:?}");
    assert!(out.contains("尾"), "output was {out:?}");
}

#[test]
fn nested_try_rebinds_error_variable() {
    let out = run_src("[f]main\ntry=错:\n    try=错:\n        $报错 内层$\n    结束\n    内层后=%错.信息%\n    $报错 外层$\n结束\n最后=%错.信息%\n");
    assert!(out.contains("内层后=内层"), "output was {out:?}");
    assert!(out.contains("最后=外层"), "output was {out:?}");
}

#[test]
fn success_try_clears_error_variable_to_empty() {
    let out = run_src("[f]main\ntry=错:\n    正常\n结束\n[%错%]\n");
    assert!(out.contains("[]"), "output was {out:?}");
}

#[test]
fn error_variable_can_be_reassigned_by_later_try() {
    let out = run_src("[f]main\ntry=错:\n    $报错 第一次$\n结束\n一=%错.信息%\ntry=错:\n    $报错 第二次$\n结束\n二=%错.信息%\n");
    assert!(out.contains("一=第一次"), "output was {out:?}");
    assert!(out.contains("二=第二次"), "output was {out:?}");
}

#[test]
fn error_type_annotation_accepts_caught_error() {
    let out = run_src("[f]main\ntry=错:\n    $报错 坏了$\n结束\n值:$读错误 %错%$\n信息=%值%\n\n[函数]读错误 错:错误\n返回 %错.信息%\n");
    assert!(out.contains("信息=坏了"), "output was {out:?}");
}

#[test]
fn error_type_annotation_rejects_non_error() {
    let out = run_src("[f]main\ntry=错:\n    $读错误 abc$\n结束\n类型=%错.类型%\n\n[函数]读错误 错:错误\n返回 %错%\n");
    assert!(out.contains("类型=类型"), "output was {out:?}");
}
