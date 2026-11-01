//! L13：任务句柄（`变量: #: 语句`）的等待、状态、输出与取消。
use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn wait_returns_task_output_and_status() {
    let src = "[f]main\nt:#:$计算 1 + 1$\n值=$等待任务 %t% 2000$\n状态=$任务状态 %t%$\n错误=$任务错误 %t%$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("值=2"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
    assert!(out.contains("错误=尾=完"), "output was {out:?}");
}

#[test]
fn status_and_output_while_running() {
    let src = "[f]main\nt:#: $延迟 300$>>>任务体\n状态1=$任务状态 %t%$\n输出1=$任务输出 %t%$\n尾1=完\n值=$等待任务 %t% 2000$\n状态2=$任务状态 %t%$\n输出2=$任务输出 %t%$\n尾2=完\n";
    let out = run_src(src);
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("输出1=尾1=完"), "output was {out:?}");
    assert!(out.contains("值=任务体"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
    assert!(out.contains("输出2=任务体尾2=完"), "output was {out:?}");
}

#[test]
fn wait_timeout_is_catchable_and_task_keeps_running() {
    let src = "[f]main\nt:#:$延迟 300$\ntry 错:\n    $等待任务 %t% 10$\n结束\n超时=%错.信息%\n值=$等待任务 %t% 2000$\n状态=$任务状态 %t%$\n";
    let out = run_src(src);
    assert!(
        out.contains("超时=超时：任务等待超过 10 ms"),
        "output was {out:?}"
    );
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn cancel_ends_the_wait_quickly() {
    let src = "[f]main\nt:#:$延迟 5000$\n取消=$取消任务 %t%$\ntry 错:\n    $等待任务 %t% 2000$\n结束\n状态=$任务状态 %t%$\n输出=$任务输出 %t%$\n尾=完\n";
    let started = Instant::now();
    let out = run_src(src);
    let elapsed = started.elapsed();
    assert!(out.contains("取消=true"), "output was {out:?}");
    assert!(out.contains("状态=取消"), "output was {out:?}");
    assert!(out.contains("输出=尾=完"), "output was {out:?}");
    assert!(
        elapsed < Duration::from_millis(1500),
        "取消后等待没有及时返回，耗时 {elapsed:?}"
    );
}

#[test]
fn repeated_wait_reuses_cached_output() {
    let src = "[f]main\nt:#:$计算 7 - 3$\n值1=$等待任务 %t% 2000$\n值2=$等待任务 %t% 2000$\n状态=$任务状态 %t%$\n";
    let out = run_src(src);
    assert!(out.contains("值1=4"), "output was {out:?}");
    assert!(out.contains("值2=4"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn legacy_hash_line_still_runs() {
    let src = "[f]main\n值=1\n#: $计算 2 + 2$\n结果=结束\n";
    let out = run_src(src);
    assert!(out.contains("结果=结束"), "output was {out:?}");
    assert!(!out.contains("任务#"), "output was {out:?}");
}

#[test]
fn non_task_argument_reports_clear_error() {
    let src = "[f]main\ntry 错:\n    $任务状态 1$\n结束\n状态错误=%错.信息%\ntry 错2:\n    $等待任务 \"x\"$\n结束\n等待错误=%错2.信息%\n";
    let out = run_src(src);
    assert!(
        out.contains("状态错误=需要任务句柄（形如 任务#1），实际为：1"),
        "output was {out:?}"
    );
    assert!(
        out.contains("等待错误=需要任务句柄（形如 任务#1），实际为：x"),
        "output was {out:?}"
    );
}
