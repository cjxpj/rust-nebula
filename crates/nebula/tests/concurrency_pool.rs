//! 有界线程池与任务对象（惰性创建 / 执行 / 取消清理）。
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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
fn cancel_runs_cleanup_stack_lifo() {
    // 任务内的嵌套 try/finally 在取消时按内层→外层执行；通道回传执行顺序。
    let src = "[f]main\nc:$创建通道 16$\n清理:[函数]\n    try=错1:\n        try=错2:\n            $通道发送 %c% 开始$\n            $延迟 1500$\n        结束\n        finally:\n            $通道发送 %c% 内$\n        结束\n    结束\n    finally:\n        $通道发送 %c% 外$\n    结束\n结束\n异步=t:$清理$\n_:$t.执行$\n开始=$通道接收 %c% 1000$\n取消=$t.取消$\ntry=等待错:\n    $t.等待 3000$\n结束\n状态=$t.状态$\n接1=$通道接收 %c% 300$\n接2=$通道接收 %c% 300$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("开始=开始"), "output was {out:?}");
    assert!(out.contains("取消=true"), "output was {out:?}");
    assert!(out.contains("状态=取消"), "output was {out:?}");
    assert!(out.contains("接1=内接2=外"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn task_and_channel_still_work_on_pool() {
    let src = "[f]main\nc:$创建通道 4$\n异步=t:$通道发送 %c% 甲$>>>$计算 3 + 4$\n_:$t.执行$\n值=$t.等待 2000$\n收=$通道接收 %c% 200$\n状态=$t.状态$\n尾=完\n";
    let out = run_src(src);
    assert!(out.contains("值=7"), "output was {out:?}");
    assert!(out.contains("收=甲"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
}

#[test]
fn task_body_runs_only_after_execute() {
    let src = "[f]main\n标记:否\n异步=t:标记:是\n标记1=%标记%\n_:$t.执行$\n_:$t.等待 2000$\n标记2=%标记%\n";
    let out = run_src(src);
    assert!(out.contains("标记1=否"), "任务不应随赋值执行：{out:?}");
    assert!(out.contains("标记2=否"), "任务深拷贝作用域不应回写父作用域：{out:?}");
}
