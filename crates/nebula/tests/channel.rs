//! L13：通道（创建 / 发送 / 接收 / 关闭 / 选择）。
use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn create_send_recv_close() {
    let src = "[f]main\nc:$创建通道 4$\n发1=$通道发送 %c% 甲$\n发2=$通道发送 %c% 乙$\n收1=$通道接收 %c% 0$\n收2=$通道接收 %c% 0$\n关闭=$关闭通道 %c%$\n收3=$通道接收 %c% 0$\ntry=错:\n    $通道发送 %c% 丙$\n结束\n发送错误=%错.信息%\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("发1=true"), "output was {out:?}");
    assert!(out.contains("发2=true"), "output was {out:?}");
    assert!(out.contains("收1=甲收2=乙"), "output was {out:?}");
    assert!(out.contains("关闭=true"), "output was {out:?}");
    // 关闭后接收返回空串，空值不产生输出，所以 "收3=" 直接接下一行标签。
    assert!(
        out.contains("收3=发送错误=通道已关闭"),
        "output was {out:?}"
    );
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn full_channel_blocks_sender_until_recv() {
    let src = "[f]main\nc:$创建通道 1$\n发1=$通道发送 %c% 甲$\n异步=t:$通道发送 %c% 乙$\n_:$t.执行$\n$延迟 10$\n状态1=$t.状态$\n收1=$通道接收 %c% 0$\n结果=$t.等待 2000$\n收2=$通道接收 %c% 0$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("发1=true"), "output was {out:?}");
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("收1=甲"), "output was {out:?}");
    assert!(out.contains("结果=true"), "output was {out:?}");
    assert!(out.contains("收2=乙"), "output was {out:?}");
}

#[test]
fn recv_wakes_up_when_task_sends() {
    let src = "[f]main\nc:$创建通道 1$\n异步=t:$通道接收 %c%$\n_:$t.执行$\n$延迟 10$\n状态1=$t.状态$\n结果=$通道发送 %c% 甲$\n值=$t.等待 2000$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("结果=true"), "output was {out:?}");
    assert!(out.contains("值=甲"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn recv_timeout_is_catchable() {
    let src = "[f]main\nc:$创建通道 1$\ntry=错:\n    $通道接收 %c% 20$\n结束\n错误=%错.信息%\n尾=完\n";
    let out = run_src(src);
    assert!(
        out.contains("错误=超时：通道接收超过 20 ms"),
        "output was {out:?}"
    );
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn cancel_releases_blocked_recv() {
    let src = "[f]main\nc:$创建通道 1$\n异步=t:$通道接收 %c%$\n_:$t.执行$\n$延迟 10$\n状态1=$t.状态$\n取消=$t.取消$\ntry=错:\n    $t.等待 2000$\n结束\n等待错误=%错.信息%\n状态2=$t.状态$\n尾=完\n";
    let started = Instant::now();
    let out = run_src(src);
    let elapsed = started.elapsed();
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("取消=true"), "output was {out:?}");
    assert!(out.contains("等待错误=任务已取消"), "output was {out:?}");
    assert!(out.contains("状态2=取消"), "output was {out:?}");
    assert!(
        elapsed < Duration::from_millis(1500),
        "取消后阻塞接收没有及时返回，耗时 {elapsed:?}"
    );
}

#[test]
fn select_returns_first_ready_channel() {
    let src = "[f]main\na:$创建通道 2$\nb:$创建通道 2$\n$通道发送 %b% 乙$\n$通道发送 %a% 甲$\n选=$选择通道 %a%,%b% 0$\n选2=$选择通道 [\"%b%\"] 0$\n$关闭通道 %a%$\n$关闭通道 %b%$\n空=$选择通道 %a%,%b% 0$\n尾=完\n";
    let out = run_src(src);
    // 通道编号在同一进程里全局递增，只断言载荷，不断言具体编号。
    assert!(out.contains(r#""值":"甲""#), "output was {out:?}");
    assert!(out.contains(r#""值":"乙""#), "output was {out:?}");
    assert!(out.contains(r#"{"通道":"","值":""}"#), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn send_with_zero_timeout_reports_full() {
    let src = "[f]main\nc:$创建通道 1$\n$通道发送 %c% 甲$\ntry=错:\n    $通道发送 %c% 乙 0$\n结束\n满=%错.信息%\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("满=通道已满"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn bad_handle_and_bad_capacity_are_rejected() {
    let src = "[f]main\ntry=错:\n    $通道接收 1$\n结束\n错误=%错.信息%\ntry=错2:\n    $创建通道 -1$\n结束\n容量错误=%错2.信息%\ntry=错3:\n    $通道发送 \"通道#9999\" 甲$\n结束\n句柄错误=%错3.信息%\n尾=完\n";
    let out = run_src(src);
    assert!(
        out.contains("错误=需要通道句柄（形如 通道#1），实际为：1"),
        "output was {out:?}"
    );
    assert!(
        out.contains("容量错误=容量需要 0 到 1000000 之间的整数"),
        "output was {out:?}"
    );
    assert!(
        out.contains("句柄错误=需要通道句柄（形如 通道#1），实际为：通道#9999"),
        "output was {out:?}"
    );
}
