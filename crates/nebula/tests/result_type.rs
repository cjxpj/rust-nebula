use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let src = format!("\n{src}");
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

#[test]
fn success_and_failure_constructors_expose_fields() {
    let src = "[f]main\ns:$成功 42$\nf:$失败 业务 库存不足$\na=%s.成功%/%s.值%\nb=%f.成功%/%f.错误.类型%/%f.错误.信息%\n";
    let out = run_src(src);
    assert!(out.contains("a=true/42"), "output was {out:?}");
    assert!(out.contains("b=false/业务/库存不足"), "output was {out:?}");
}

#[test]
fn failed_value_access_reports_type_error_value() {
    let src = "[f]main\nf:$失败 业务 没货了$\n%f.值%\n";
    let out = run_src(src);
    assert!(out.contains("失败结果没有值"), "output was {out:?}");
}

#[test]
fn failure_from_error_object_reuses_fields() {
    let src = "[f]main\ntry=错:\n    $抛出 网络 连接超时 {\"主机\":\"a\"}$\n结尾\nf:$失败 %错%$\n%f.成功%/%f.错误.类型%/%f.错误.详情.主机%\n";
    let out = run_src(src);
    assert!(out.contains("false/网络/a"), "output was {out:?}");
}

#[test]
fn question_mark_unwraps_success() {
    let src = "[f]main\nr:$调用方$\nok=%r.成功%/%r.值%\n\n[函数]调用方 => 结果\nx:$?成功方$\ny:$?成功方$\nz:[%x%+%y%]\n返回 $成功 %z%$\n\n[函数]成功方 => 结果\n返回 $成功 21$\n";
    let out = run_src(src);
    assert!(out.contains("ok=true/42"), "output was {out:?}");
}

#[test]
fn question_mark_propagates_failure_and_stops_function() {
    let src = "[f]main\nr:$调用方$\nok=%r.成功%/%r.错误.类型%/%r.错误.信息%\n\n[函数]调用方 => 结果\nx:$?成功方$\n$?失败方$\n不应执行\n返回 $成功 %x%$\n\n[函数]成功方 => 结果\n返回 $成功 1$\n\n[函数]失败方 => 结果\n返回 $失败 业务 库存不足$\n";
    let out = run_src(src);
    assert!(out.contains("ok=false/业务/库存不足"), "output was {out:?}");
    assert!(!out.contains("不应执行"), "output was {out:?}");
}

#[test]
fn question_mark_on_non_result_is_type_error() {
    let src = "[f]main\nr:$调用方$\n%r%\n\n[函数]调用方 => 结果\nx:$?普通方$\n返回 $成功 %x%$\n\n[函数]普通方\n返回 文本值\n";
    let out = run_src(src);
    assert!(out.contains("? 只能解包结果值"), "output was {out:?}");
}

#[test]
fn question_mark_at_top_level_is_rejected() {
    let src = "[f]main\ntry=错:\n    $?成功方$\n结尾\n错误=%错.信息%\n\n[函数]成功方 => 结果\n返回 $成功 1$\n";
    let out = run_src(src);
    assert!(out.contains("? 只能出现在函数"), "output was {out:?}");
}

#[test]
fn question_mark_runs_finally_and_skips_try_catch() {
    let src = "[f]main\n$全局变量 清理执行 否$\nr:$调用方$\nok=%r.成功%/%r.错误.信息%/%清理执行%\n\n[函数]调用方 => 结果\ntry=错:\n    $?失败方$\n结尾\nfinally:\n    $全局变量 清理执行 是$\n结尾\n返回 $成功 不应$\n\n[函数]失败方 => 结果\n返回 $失败 业务 失败$\n";
    let out = run_src(src);
    assert!(out.contains("ok=false/失败/是"), "output was {out:?}");
    assert!(!out.contains("不应"), "output was {out:?}");
}

#[test]
fn result_return_type_rejects_non_result() {
    let src = "[f]main\ntry=错:\n    $调用方$\n结尾\n%错%\n\n[函数]调用方 => 结果\n普通文本\n";
    let out = run_src(src);
    assert!(out.contains("返回值不符"), "output was {out:?}");
    assert!(out.contains("结果"), "output was {out:?}");
}

#[test]
fn question_mark_in_non_result_function_is_rejected() {
    let src = "[f]main\ntry=错:\n    $调用方$\n结尾\n%错%\n\n[函数]调用方 => 文本\n$?失败方$\n\n[函数]失败方 => 结果\n返回 $失败 业务 坏$\n";
    let out = run_src(src);
    assert!(out.contains("不能用 ? 返回失败结果"), "output was {out:?}");
}

#[test]
fn result_passed_through_function_values() {
    let src = "[f]main\nf:[函数] => 结果\n    $?失败方$\n    返回 $成功 不应\n结尾\nr:$f$\n%r.成功%/%r.错误.信息%\n\n[函数]失败方 => 结果\n返回 $失败 业务 坏$\n";
    let out = run_src(src);
    assert!(out.contains("false/坏"), "output was {out:?}");
    assert!(!out.contains("不应"), "output was {out:?}");
}
