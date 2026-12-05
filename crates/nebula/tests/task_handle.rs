//! 任务对象（`异步=变量:语句`）：创建不执行，`执行` / `等待` / `取消` / `状态` 由对象方法触发。
use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn task_is_not_executed_until_method_call() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n状态1=$t.状态$\n_:$t.执行$\n值=$t.等待 2000$\n状态2=$t.状态$\n";
    let out = run_src(src);
    assert!(out.contains("状态1=待执行"), "output was {out:?}");
    assert!(out.contains("值=2"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
}

#[test]
fn wait_before_execute_reports_clear_error() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\ntry=错:\n    $t.等待 100$\n结束\n错误=%错.信息%\n状态=$t.状态$\n";
    let out = run_src(src);
    assert!(
        out.contains("错误=任务尚未执行：先调用 $任务.执行$"),
        "output was {out:?}"
    );
    assert!(out.contains("状态=待执行"), "output was {out:?}");
}

#[test]
fn status_while_running_and_after_success() {
    let src = "[f]main\n异步=t:$延迟 300$>>>任务体\n_:$t.执行$\n状态1=$t.状态$\n尾1=完\n值=$t.等待 2000$\n状态2=$t.状态$\n尾2=完\n";
    let out = run_src(src);
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("值=任务体"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
}

#[test]
fn wait_timeout_is_catchable_and_task_keeps_running() {
    let src = "[f]main\n异步=t:$延迟 300$\n_:$t.执行$\ntry=错:\n    $t.等待 10$\n结束\n超时=%错.信息%\n值=$t.等待 2000$\n状态=$t.状态$\n";
    let out = run_src(src);
    assert!(
        out.contains("超时=超时：任务等待超过 10 ms"),
        "output was {out:?}"
    );
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn cancel_ends_the_wait_quickly() {
    let src = "[f]main\n异步=t:$延迟 5000$\n_:$t.执行$\n取消=$t.取消$\ntry=错:\n    $t.等待 2000$\n结束\n状态=$t.状态$\n尾=完\n";
    let started = Instant::now();
    let out = run_src(src);
    let elapsed = started.elapsed();
    assert!(out.contains("取消=true"), "output was {out:?}");
    assert!(out.contains("状态=取消"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
    assert!(
        elapsed < Duration::from_millis(1500),
        "取消后等待没有及时返回，耗时 {elapsed:?}"
    );
}

#[test]
fn repeated_wait_reuses_cached_output() {
    let src = "[f]main\n异步=t:$计算 7 - 3$\n_:$t.执行$\n值1=$t.等待 2000$\n值2=$t.等待 2000$\n状态=$t.状态$\n";
    let out = run_src(src);
    assert!(out.contains("值1=4"), "output was {out:?}");
    assert!(out.contains("值2=4"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn execute_twice_is_rejected() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n_:$t.执行$\ntry=错:\n    $t.执行$\n结束\n错误=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("错误=任务已执行"), "output was {out:?}");
    assert_eq!(out.matches("任务已执行").count(), 1, "output was {out:?}");
}

#[test]
fn legacy_hash_line_still_runs() {
    let src = "[f]main\n值=1\n#: $计算 2 + 2$\n结果=结束\n";
    let out = run_src(src);
    assert!(out.contains("结果=结束"), "output was {out:?}");
    assert!(!out.contains("任务#"), "output was {out:?}");
}

#[test]
fn async_function_frame_block_runs_as_task() {
    // `异步=t:[函数] … 结束`：块体享受函数框的闭包与完整块语法，执行仍由任务对象触发。
    let src = "[f]main\n编号:7\n异步=t:[函数]\n    如果:%编号%>0\n        [%编号%+1]\n    如果尾\n结束\n状态1=$t.状态$\n_:$t.执行$\n值=$t.等待 2000$\n状态2=$t.状态$\n";
    let out = run_src(src);
    assert!(out.contains("状态1=待执行"), "output was {out:?}");
    assert!(out.contains("值=8"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
}
