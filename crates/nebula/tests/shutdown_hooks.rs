//! 停机钩子与信号模块的集成测试（H3）。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nebula::host::engine::{Engine, EngineConfig};
use nebula::host::shutdown;

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

fn register_ok(name: &str, priority: i32) {
    shutdown::register(name.to_string(), priority, || Ok(()))
        .unwrap_or_else(|e| panic!("注册钩子 {} 失败：{}", name, e.message));
}

fn only_test_hooks(report: &shutdown::Report, names: &[String]) -> Vec<String> {
    report
        .ran
        .iter()
        .filter(|n| names.contains(n))
        .cloned()
        .collect()
}

#[test]
fn hooks_run_by_descending_priority_then_registration_order() {
    let _g = lock();
    let names: Vec<String> = (0..5).map(|i| unique(&format!("prio{}", i))).collect();
    // 注册顺序：10、50、50、30、90。
    register_ok(&names[0], 10);
    register_ok(&names[1], 50);
    register_ok(&names[2], 50);
    register_ok(&names[3], 30);
    register_ok(&names[4], 90);

    let report = shutdown::run_all(Duration::from_secs(2));
    let got = only_test_hooks(&report, &names);
    assert_eq!(
        got,
        vec![
            names[4].clone(),
            names[1].clone(),
            names[2].clone(),
            names[3].clone(),
            names[0].clone(),
        ],
        "应按优先级从高到低、同优先级按注册顺序执行：{:?}",
        report
    );
}

#[test]
fn duplicate_registration_is_rejected_and_first_still_runs() {
    let _g = lock();
    let name = unique("dup");
    register_ok(&name, 0);
    let err = shutdown::register(name.clone(), 0, || Ok(())).expect_err("重复注册应报错");
    assert!(
        err.message.contains("重复"),
        "错误信息应说明重复：{}",
        err.message
    );

    let report = shutdown::run_all(Duration::from_secs(2));
    assert_eq!(
        report.ran.iter().filter(|n| **n == name).count(),
        1,
        "同名钩子只能执行一次：{:?}",
        report
    );
}

#[test]
fn timed_out_hook_does_not_block_later_hooks() {
    let _g = lock();
    let slow = unique("slow");
    let after = unique("after");
    let (tx, rx) = mpsc::channel();
    shutdown::register(slow.clone(), 50, move || {
        std::thread::sleep(Duration::from_millis(400));
        let _ = tx.send(());
        Ok(())
    })
    .expect("注册慢钩子失败");
    register_ok(&after, 10);

    let started = Instant::now();
    let report = shutdown::run_all(Duration::from_millis(50));
    assert!(
        report.timed_out.contains(&slow),
        "慢钩子应记录为超时：{:?}",
        report
    );
    assert!(
        report.ran.contains(&after),
        "超时不应阻止后续钩子：{:?}",
        report
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "超时后不应继续等待慢钩子"
    );
    // 等分离的钩子线程结束，避免它拖到后续用例。
    rx.recv_timeout(Duration::from_secs(3))
        .expect("超时钩子应在后台自行结束");
}

#[test]
fn hook_error_does_not_block_later_hooks() {
    let _g = lock();
    let bad = unique("bad");
    let ok = unique("ok");
    shutdown::register(bad.clone(), 20, || Err("故意失败".to_string())).expect("注册失败钩子出错");
    register_ok(&ok, 10);

    let report = shutdown::run_all(Duration::from_secs(2));
    assert!(
        report
            .failed
            .iter()
            .any(|(n, e)| *n == bad && e.contains("故意失败")),
        "应汇总钩子错误：{:?}",
        report
    );
    assert!(
        report.ran.contains(&ok),
        "错误不应阻止后续钩子：{:?}",
        report
    );
}

#[test]
fn panic_hook_is_reported_without_blocking_later_hooks() {
    let _g = lock();
    let boom = unique("panic");
    let ok = unique("ok");
    shutdown::register(boom.clone(), 20, || -> std::result::Result<(), String> {
        panic!("故意 panic");
    })
    .expect("注册 panic 钩子出错");
    register_ok(&ok, 10);

    let report = shutdown::run_all(Duration::from_secs(2));
    assert!(
        report
            .failed
            .iter()
            .any(|(n, e)| *n == boom && e.contains("panic")),
        "panic 应转成失败项：{:?}",
        report
    );
    assert!(
        report.ran.contains(&ok),
        "panic 不应阻止后续钩子：{:?}",
        report
    );
}

#[test]
fn run_all_is_idempotent() {
    let _g = lock();
    let name = unique("once");
    register_ok(&name, 0);

    let first = shutdown::run_all(Duration::from_secs(2));
    assert!(first.ran.contains(&name));
    let second = shutdown::run_all(Duration::from_secs(2));
    assert!(
        second.ran.is_empty() && second.failed.is_empty() && second.timed_out.is_empty(),
        "钩子执行过之后再次 run_all 应为空：{:?}",
        second
    );
}

#[test]
fn engine_shutdown_is_repeatable() {
    let _g = lock();
    let mut engine = Engine::new(EngineConfig::default());
    let first = engine
        .shutdown(Duration::from_millis(200))
        .expect("第一次停机应成功");
    assert!(first.is_ok(), "内置停机钩子不应失败：{:?}", first);
    let second = engine
        .shutdown(Duration::from_millis(200))
        .expect("第二次停机应成功");
    assert!(
        second.ran.is_empty() && second.failed.is_empty() && second.timed_out.is_empty(),
        "重复停机应为空报告：{:?}",
        second
    );
}

#[test]
fn scheduler_stop_joins_thread_and_supports_restart() {
    let _g = lock();
    nebula::runtime::state::runtime_bus::start_scheduler();
    assert!(
        nebula::runtime::state::runtime_bus::scheduler_running(),
        "首次 start_scheduler 应启动线程"
    );
    nebula::runtime::state::runtime_bus::start_scheduler();
    assert!(
        nebula::runtime::state::runtime_bus::scheduler_running(),
        "重复启动应为空操作"
    );

    nebula::runtime::state::runtime_bus::stop_scheduler();
    assert!(
        !nebula::runtime::state::runtime_bus::scheduler_running(),
        "stop_scheduler 返回时线程应已 join"
    );
    nebula::runtime::state::runtime_bus::stop_scheduler();
    assert!(
        !nebula::runtime::state::runtime_bus::scheduler_running(),
        "重复停止应为空操作"
    );

    nebula::runtime::state::runtime_bus::start_scheduler();
    assert!(
        nebula::runtime::state::runtime_bus::scheduler_running(),
        "停止后应能重新启动"
    );
    nebula::runtime::state::runtime_bus::stop_scheduler();
    assert!(!nebula::runtime::state::runtime_bus::scheduler_running());
}
