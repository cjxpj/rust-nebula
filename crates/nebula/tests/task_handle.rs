//! L13：任务句柄（`异步=变量:语句`）的等待、状态、输出与取消。
use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn wait_returns_task_output_and_status() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n值=$等待任务 %t% 2000$\n状态=$任务状态 %t%$\n错误=$任务错误 %t%$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("值=2"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
    assert!(out.contains("错误=尾=完"), "output was {out:?}");
}

#[test]
fn status_and_output_while_running() {
    let src = "[f]main\n异步=t:$延迟 300$>>>任务体\n状态1=$任务状态 %t%$\n输出1=$任务输出 %t%$\n尾1=完\n值=$等待任务 %t% 2000$\n状态2=$任务状态 %t%$\n输出2=$任务输出 %t%$\n尾2=完\n";
    let out = run_src(src);
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("输出1=尾1=完"), "output was {out:?}");
    assert!(out.contains("值=任务体"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
    assert!(out.contains("输出2=任务体尾2=完"), "output was {out:?}");
}

#[test]
fn wait_timeout_is_catchable_and_task_keeps_running() {
    let src = "[f]main\n异步=t:$延迟 300$\ntry=错:\n    $等待任务 %t% 10$\n结束\n超时=%错.信息%\n值=$等待任务 %t% 2000$\n状态=$任务状态 %t%$\n";
    let out = run_src(src);
    assert!(
        out.contains("超时=超时：任务等待超过 10 ms"),
        "output was {out:?}"
    );
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn cancel_ends_the_wait_quickly() {
    let src = "[f]main\n异步=t:$延迟 5000$\n取消=$取消任务 %t%$\ntry=错:\n    $等待任务 %t% 2000$\n结束\n状态=$任务状态 %t%$\n输出=$任务输出 %t%$\n尾=完\n";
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
    let src = "[f]main\n异步=t:$计算 7 - 3$\n值1=$等待任务 %t% 2000$\n值2=$等待任务 %t% 2000$\n状态=$任务状态 %t%$\n";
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
    let src = "[f]main\ntry=错:\n    $任务状态 1$\n结束\n状态错误=%错.信息%\ntry=错2:\n    $等待任务 \"x\"$\n结束\n等待错误=%错2.信息%\n";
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

#[test]
fn batch_wait_accepts_task_array_and_keeps_handles_alive() {
    // 句柄只留存在 JSON 数组里（甲 被重新赋值）也要能等到。
    let src = "[f]main\n任务们:[]\n异步=甲:$延迟 200$>>>一\n任务们+:%甲%\n异步=甲:$计算 2 + 2$\n异步=乙:$计算 3 + 4$\n任务们+:%乙%\n执:$new 异步$\n结果=$执.等待 %任务们% 3000$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("\"任务\":\"任务#"), "output was {out:?}");
    assert_eq!(out.matches("\"状态\":\"成功\"").count(), 2, "output was {out:?}");
    assert!(out.contains("\"输出\":\"一\""), "output was {out:?}");
    assert!(out.contains("\"输出\":\"7\""), "output was {out:?}");
}

#[test]
fn async_class_execute_returns_handle_and_batch_waits() {
    let dir = std::env::temp_dir().join(format!("nebula-async-batch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dic = dir.join("工作.n");
    std::fs::write(&dic, "[f]事件\n完成\n").unwrap();
    let src = format!(
        "[f]main\n执:$new 异步$\n任务们:[]\n甲:$执.执行 {} 事件$\n任务们+:%甲%\n乙:$执.执行 {} 事件$\n任务们+:%乙%\n结果=$执.等待 %任务们% 5000$\n尾=完\n",
        dic.display(),
        dic.display()
    );
    let out = run_src(&src);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.matches("\"状态\":\"成功\"").count(), 2, "output was {out:?}");
    assert_eq!(out.matches("\"输出\":\"完成\"").count(), 2, "output was {out:?}");
}

#[test]
fn batch_wait_reports_failed_task_without_aborting() {
    let src = "[f]main\n任务们:[]\n异步=甲:$计算 1 + 1$\n任务们+:%甲%\n异步=乙:$报错 算错了$\n任务们+:%乙%\n执:$new 异步$\n结果=$执.等待 %任务们% 3000$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("\"状态\":\"成功\""), "output was {out:?}");
    assert!(out.contains("\"状态\":\"失败\""), "output was {out:?}");
    assert!(out.contains("\"错误\":\"算错了\""), "output was {out:?}");
    assert!(out.contains("尾=完"), "整批等待被单个失败中断：{out:?}");
}

#[test]
fn batch_wait_timeout_is_catchable() {
    let src = "[f]main\n任务们:[]\n异步=甲:$延迟 1500$\n任务们+:%甲%\n执:$new 异步$\ntry=错:\n    $执.等待 %任务们% 20$\n结束\n超时=%错.信息%\n";
    let out = run_src(src);
    assert!(
        out.contains("超时=超时：任务等待超过 20 ms"),
        "output was {out:?}"
    );
}
