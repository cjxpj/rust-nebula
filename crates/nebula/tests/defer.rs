//! `结束执行`：Go 风格 defer，函数 / 词条边界结束时按 LIFO 执行，报错退出也执行。
use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn defers_run_lifo_after_body() {
    let src = "[f]main\n结束执行 一\n结束执行 二\n正文\n";
    let out = run_src(src);
    let body = out.find("正文").unwrap_or_else(|| panic!("缺少正文：{out:?}"));
    let second = out.find("二").unwrap_or_else(|| panic!("缺少 defer 二：{out:?}"));
    let first = out.find("一").unwrap_or_else(|| panic!("缺少 defer 一：{out:?}"));
    assert!(body < second && second < first, "defer 顺序不对：{out:?}");
}

#[test]
fn defers_run_when_body_errors() {
    let src = "[f]main\n结束执行 清理完成\n$报错 出错了$\n";
    let out = run_src(src);
    assert!(out.contains("出错了"), "错误信息丢了：{out:?}");
    assert!(out.contains("清理完成"), "报错时 defer 没执行：{out:?}");
}

#[test]
fn defer_scope_is_limited_to_current_function() {
    let src = "[f]main\n结束执行 外层清理\n$内部$\n外层正文\n\n[函数]内部\n结束执行 内部清理\n内部正文\n";
    let out = run_src(src);
    let inner_body = out.find("内部正文").expect("缺少内部正文");
    let inner_clean = out.find("内部清理").expect("缺少内部清理");
    let outer_body = out.find("外层正文").expect("缺少外层正文");
    let outer_clean = out.find("外层清理").expect("缺少外层清理");
    assert!(
        inner_body < inner_clean && inner_clean < outer_body && outer_body < outer_clean,
        "函数 defer 作用域不对：{out:?}"
    );
}

#[test]
fn conditional_defer_registers_only_when_reached() {
    let src = "[f]main\n如果:1==2\n    结束执行 不应执行\n如果尾\n正文\n";
    let out = run_src(src);
    assert!(!out.contains("不应执行"), "未命中的分支不应注册 defer：{out:?}");
}

#[test]
fn defer_captures_variables_at_registration() {
    let src = "[f]main\n值:旧\n结束执行 结束值=%值%\n值:新\n正文\n";
    let out = run_src(src);
    assert!(out.contains("结束值=旧"), "defer 没捕获登记时的变量：{out:?}");
}

#[test]
fn defer_can_read_block_local_variables() {
    let src = "[f]main\n如果:1==1\n    let 文件:abc\n    结束执行 清理=%文件%\n如果尾\n正文\n";
    let out = run_src(src);
    assert!(out.contains("清理=abc"), "defer 读不到块内局部变量：{out:?}");
}

#[test]
fn defer_runs_before_early_return() {
    let src = "[f]main\n结束执行 清理完成\n返回 结果\n";
    let out = run_src(src);
    assert!(out.contains("结果"), "返回值丢了：{out:?}");
    assert!(out.contains("清理完成"), "提前返回时 defer 没执行：{out:?}");
}

#[test]
fn defer_runs_at_end_of_async_task_body() {
    let src = "[f]main\n异步=t:$延迟 10$>>>结束执行 任务清理>>>任务正文\n_:$t.执行$\n值=$t.等待 2000$\n";
    let out = run_src(src);
    let body = out.find("任务正文").expect("缺少任务正文");
    let clean = out.find("任务清理").expect("任务结束时没执行 defer");
    assert!(body < clean, "任务 defer 顺序不对：{out:?}");
}
