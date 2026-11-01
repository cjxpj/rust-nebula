use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn finally_runs_after_success() {
    let src = "[f]main\ntry 错:\n    正文\n结束\nfinally:\n    清理\n结束\n尾部\n";
    assert_eq!(run_src(src), "正文清理尾部");
}

#[test]
fn finally_runs_after_error_and_error_is_caught() {
    let src = "[f]main\ntry 错:\n    $报错 失败$\n    不应输出\n结束\nfinally:\n    清理\n结束\n捕获=%错%|尾\n";
    assert_eq!(run_src(src), "清理捕获=失败|尾");
}

#[test]
fn finally_error_overrides_success() {
    let src = "[f]main\ntry 错:\n    正文\n结束\nfinally:\n    $报错 finally爆$\n结束\n尾部\n";
    let out = run_src(src);
    assert!(out.contains("finally爆"), "output was {out:?}");
    assert!(!out.contains("尾部"), "output was {out:?}");
}

#[test]
fn finally_runs_when_try_body_terminates() {
    let src = "[f]main\ntry 错:\n    返回\n结束\nfinally:\n    清理\n结束\n尾部\n";
    assert_eq!(run_src(src), "清理");
}

#[test]
fn throw_with_type_is_catchable() {
    let src = "[f]main\ntry 错:\n    $抛出 业务 下单失败$\n结束\n%错%\n";
    assert_eq!(run_src(src), "业务：下单失败");
}

#[test]
fn plain_throw_is_catchable() {
    let src = "[f]main\ntry 错:\n    $抛出 出错了$\n结束\n%错%\n";
    assert_eq!(run_src(src), "出错了");
}
#[test]
fn empty_throw_uses_default_message() {
    let src = "[f]main\ntry 错:\n    $报错$\n结束\n%错%\n";
    assert_eq!(run_src(src), "主动报错");
}

#[test]
fn silent_stop_is_not_printed_as_error() {
    let src = "[f]main\n前\n$STOP$\n后\n";
    let out = run_src(src);
    assert_eq!(out, "前");
    assert!(!out.contains("STOP"), "output was {out:?}");
}

#[test]
fn finally_runs_nested_blocks() {
    let src = "[f]main\ntry 错:\n    $报错 失败$\n结束\nfinally:\n    如果:1\n        清理\n    结束\n结束\n捕获=%错%\n";
    assert_eq!(run_src(src), "清理捕获=失败");
}

#[test]
fn nested_try_each_runs_own_finally() {
    let src = "[f]main\ntry 外:\n    try 内:\n        $报错 内错$\n    结束\n    finally:\n        内清理\n    结束\n    外捕获=%内%|\n结束\nfinally:\n    外清理\n结束\n结果=%外%\n";
    assert_eq!(run_src(src), "内清理外捕获=内错|外清理结果=");
}
