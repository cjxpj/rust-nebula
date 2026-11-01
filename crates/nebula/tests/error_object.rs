use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn typed_error_exposes_fields() {
    let src = "[f]main\ntry 错:\n    $抛出 业务 下单失败 {\"订单\":\"A1\"}$\n结束\n类型=%错.类型%\n信息=%错.信息%\n详情=%错.详情.订单%\n";
    let out = run_src(src);
    assert!(out.contains("类型=业务"), "output was {out:?}");
    assert!(out.contains("信息=下单失败"), "output was {out:?}");
    assert!(out.contains("详情=A1"), "output was {out:?}");
}

#[test]
fn caught_error_has_location() {
    let src = "[f]main\ntry 错:\n    $抛出 业务 失败$\n结束\n位置=%错.位置%\n";
    let out = run_src(src);
    assert!(out.contains("位置=t.n:"), "output was {out:?}");
}

#[test]
fn plain_error_is_runtime_type() {
    let src = "[f]main\ntry 错:\n    $报错 出错了$\n结束\ntype=%错.类型%\nmsg=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("type=运行时"), "output was {out:?}");
    assert!(out.contains("msg=出错了"), "output was {out:?}");
}

#[test]
fn rethrow_preserves_type_details_and_location() {
    let src = "[f]main\ntry 外:\n    try 内:\n        $抛出 业务 原始 {\"k\":\"v\"}$\n    结束\n    内位置=%内.位置%\n    $抛出 %内%$\n结束\n最后=%外.类型%/%外.信息%/%外.详情.k%\n";
    let out = run_src(src);
    assert!(out.contains("最后=业务/原始/v"), "output was {out:?}");
    assert!(out.contains("内位置=t.n:"), "output was {out:?}");
}

#[test]
fn finally_error_chains_to_body_error() {
    let src = "[f]main\ntry 外:\n    try 内:\n        $抛出 业务 下单失败$\n    结束\n    finally:\n        $抛出 系统 清理失败$\n    结束\n结束\n链=$错误链 %外%$\n";
    let out = run_src(src);
    assert!(
        out.contains("链=系统：清理失败 <- 业务：下单失败"),
        "output was {out:?}"
    );
}

#[test]
fn finally_error_chains_plain_body_error() {
    let src = "[f]main\ntry 外:\n    try 内:\n        $报错 原错误$\n    结束\n    finally:\n        $抛出 系统 清理失败$\n    结束\n结束\n链=$错误链 %外%$\n";
    let out = run_src(src);
    assert!(
        out.contains("链=系统：清理失败 <- 原错误"),
        "output was {out:?}"
    );
}

#[test]
fn error_from_user_function_is_structured() {
    let src = "\n[f]main\ntry 错:\n    $f1$\n结束\n链=$错误链 %错%$\n位置=%错.位置%\n\n[函数]f1\n$抛出 业务 库存不足$\n";
    let out = run_src(src);
    assert!(out.contains("链=业务：库存不足"), "output was {out:?}");
    assert!(
        out.contains("位置=t.n:10"),
        "function throw location was {out:?}"
    );
}

#[test]
fn error_stack_lists_user_frames_outer_to_inner() {
    let src = "\n[f]main\ntry 错:\n    $f1$\n结束\n栈=%错.堆栈%\n\n[函数]f1\n$f2$\n\n[函数]f2\n$抛出 业务 库存不足$\n";
    let out = run_src(src);
    assert!(out.contains("main (t.n:4)"), "output was {out:?}");
    assert!(out.contains("f1 (t.n:9)"), "output was {out:?}");
    assert!(out.contains("f2 (t.n:12)"), "output was {out:?}");
    // 内置函数不入栈
    assert!(!out.contains("抛出 (t.n"), "output was {out:?}");
}

#[test]
fn error_stack_is_structured() {
    let src = "\n[f]main\ntry 错:\n    $f1$\n结束\n层数=$JSON长度 %错.堆栈列表%$\n首函数=%错.堆栈列表.0.函数%\n\n[函数]f1\n$报错 失败$\n";
    let out = run_src(src);
    assert!(out.contains("层数=2"), "output was {out:?}");
    assert!(out.contains("首函数=main"), "output was {out:?}");
}

#[test]
fn rethrow_keeps_original_stack() {
    let src = "\n[f]main\ntry 外:\n    try 内:\n        $f1$\n    结束\n    $抛出 %内%$\n结束\n栈=%外.堆栈%\n\n[函数]f1\n$报错 失败$\n";
    let out = run_src(src);
    assert!(out.contains("f1 (t.n:12)"), "output was {out:?}");
    assert!(out.contains("main (t.n:5)"), "output was {out:?}");
}

#[test]
fn error_without_cause_has_empty_cause() {
    let src = "[f]main\ntry 错:\n    $抛出 业务 失败$\n结束\n原因=%错.原因%\n链=%错%\n";
    let out = run_src(src);
    assert!(out.contains("原因="), "output was {out:?}");
    assert!(out.contains("链=业务：失败"), "output was {out:?}");
}
