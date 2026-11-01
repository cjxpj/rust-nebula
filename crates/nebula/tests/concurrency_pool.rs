//! L13：有界线程池与结构化并发（并发块 / 并发遍历 / 取消清理）。
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nebula::pool::Pool;
use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn pool_reuses_workers_and_counts_completed() {
    let pool = Pool::new(2, 8);
    let counter = Arc::new(AtomicUsize::new(0));
    for _ in 0..6 {
        let counter = counter.clone();
        pool.submit(move || {
            std::thread::sleep(Duration::from_millis(10));
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .expect("队列未满时应接受任务");
    }
    assert!(pool.shutdown(Duration::from_secs(5)), "池应在超时前关闭");
    assert_eq!(counter.load(Ordering::SeqCst), 6);
    let stats = pool.stats();
    assert!(stats.completed >= 6, "stats={stats:?}");
    assert_eq!(stats.workers, 2);
    assert_eq!(stats.escaped, 0);
}

#[test]
fn pool_rejects_when_queue_is_full() {
    let pool = Pool::new(1, 1);
    let (started_tx, started_rx) = mpsc::channel();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_job = gate.clone();
    pool.submit(move || {
        let _ = started_tx.send(());
        let (lock, cv) = &*gate_job;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cv.wait(released).unwrap();
        }
    })
    .expect("第一个任务应入池");
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("工作线程应开始执行");
    pool.submit(|| std::thread::sleep(Duration::from_millis(20)))
        .expect("队列还有一个空位");
    let err = pool
        .submit(|| {})
        .expect_err("队列已满时应拒绝提交");
    assert!(err.starts_with("并发上限"), "err={err:?}");
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    assert!(pool.shutdown(Duration::from_secs(5)));
    assert_eq!(pool.stats().rejected, 1);
    assert!(pool.stats().completed >= 2);
}

#[test]
fn concurrent_block_keeps_source_order() {
    // 单元 1 较慢、单元 2 较快，输出仍须按源顺序拼接。
    let src = "[f]main\n并发:\n    循环:1\n        $延迟 90$\n        $计算 1 + 1$\n    结束\n    循环:1\n        $延迟 5$\n        $计算 2 + 2$\n    结束\n结束\n尾=完\n";
    let out = run_src(src);
    // 与顺序执行一致：单元输出直接拼接，不加分隔符。
    assert!(out.starts_with("24"), "output was {out:?}");
    assert!(out.ends_with("尾=完"), "output was {out:?}");
}

#[test]
fn concurrent_block_waits_for_unit_tasks() {
    // 单元内 #: 启动的任务登记到单元登记簿，块结束自动等待。
    let src = "[f]main\nc:$创建通道 4$\n并发:\n    t:#:$延迟 150$>>>$通道发送 %c% 完成$\n    $延迟 10$\n结束\n收=$通道接收 %c% 50$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("收=完成"), "output was {out:?}");
    assert!(out.ends_with("尾=完"), "output was {out:?}");
}

#[test]
fn concurrent_block_waits_for_standalone_async() {
    // 整行 #: 没有句柄，也必须登记到单元登记簿并在块结束前等待。
    let src = "[f]main\nc:$创建通道 4$\n并发:\n    #:$延迟 150$>>>$通道发送 %c% 完成$\n    $延迟 10$\n结束\n收=$通道接收 %c% 50$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("收=完成"), "output was {out:?}");
    assert!(out.ends_with("尾=完"), "output was {out:?}");
}

#[test]
fn fast_fail_cancels_siblings_and_aggregates_error() {
    let src = "[f]main\ntry 错:\n    并发:\n        $任务状态 1$\n        $延迟 800$\n    结束\n结束\n信息=%错.信息%\n尾=完\n";
    let started = Instant::now();
    let out = run_src(src);
    let elapsed = started.elapsed();
    assert!(
        out.contains("并发块有 1 个单元失败"),
        "output was {out:?}"
    );
    assert!(
        out.contains("需要任务句柄（形如 任务#1），实际为：1"),
        "output was {out:?}"
    );
    assert!(
        elapsed < Duration::from_millis(600),
        "快速失败未打断兄弟单元的延迟，耗时 {elapsed:?}"
    );
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn collect_all_reports_every_failure() {
    let src = "[f]main\ntry 错:\n    并发 全部:\n        $任务状态 1$\n        $任务状态 2$\n    结束\n结束\n信息=%错.信息%\n尾=完\n";
    let out = run_src(src);
    assert!(
        out.contains("并发块有 2 个单元失败"),
        "output was {out:?}"
    );
    assert!(out.contains("单元 1"), "output was {out:?}");
    assert!(out.contains("单元 2"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn concurrent_for_each_preserves_input_order() {
    // 序号越大延迟越短：完成顺序与输入相反，输出仍按输入顺序。
    let src = "[f]main\n数据::[1, 2, 3]\n遍历 并发 %数据% 为 序号,项:\n    延迟:$计算 60 - %序号% * 15$\n    $延迟 %延迟%$\n    %项%\n结束\n尾=完\n";
    let out = run_src(src);
    assert!(out.starts_with("123"), "output was {out:?}");
    assert!(out.ends_with("尾=完"), "output was {out:?}");
}

#[test]
fn cancel_runs_cleanup_stack_lifo() {
    // 任务内的嵌套 try/finally 在取消时按内层→外层执行；通道回传执行顺序。
    let src = "[f]main\nc:$创建通道 16$\n清理:[函数]\n    try 错1:\n        try 错2:\n            $通道发送 %c% 开始$\n            $延迟 1500$\n        结束\n        finally:\n            $通道发送 %c% 内$\n        结束\n    结束\n    finally:\n        $通道发送 %c% 外$\n    结束\n结束\nt:#:$清理$\n开始=$通道接收 %c% 1000$\n取消=$取消任务 %t%$\ntry 等待错:\n    $等待任务 %t% 3000$\n结束\n状态=$任务状态 %t%$\n接1=$通道接收 %c% 300$\n接2=$通道接收 %c% 300$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("开始=开始"), "output was {out:?}");
    assert!(out.contains("取消=true"), "output was {out:?}");
    assert!(out.contains("状态=取消"), "output was {out:?}");
    assert!(out.contains("接1=内接2=外"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn task_and_channel_still_work_on_pool() {
    let src = "[f]main\nc:$创建通道 4$\nt:#:$通道发送 %c% 甲$>>>$计算 3 + 4$\n值=$等待任务 %t% 2000$\n收=$通道接收 %c% 200$\n状态=$任务状态 %t%$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("值=7"), "output was {out:?}");
    assert!(out.contains("收=甲"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}
