//! 未捕获错误宿主边界矩阵与双通道（异常 / 结果）交互测试。
use std::sync::{Arc, Mutex, MutexGuard};

use nebula::{dic_run, Engine, EngineConfig, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn run_src(src: &str) -> String {
    nebula::init();
    let src = format!("\n{src}");
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

#[test]
fn uncaught_entry_error_clears_output_and_reports_location() {
    let _g = serial();
    let out = run_src("[f]main\n前\n$报错 失败$\n后\n");
    assert!(out.contains("失败"), "output was {out:?}");
    assert!(out.contains("t.n"), "output was {out:?}");
    assert!(!out.contains('前'), "output was {out:?}");
    assert!(!out.contains('后'), "output was {out:?}");
}

#[test]
fn bang_call_captures_error_without_aborting() {
    let _g = serial();
    let out = run_src("[f]main\nr:$!失败方$\n错=%报错.类型%/%报错.信息%\n尾=继续\n\n[函数]失败方\n$抛出 业务 库存不足$\n");
    assert!(out.contains("错=业务/库存不足"), "output was {out:?}");
    assert!(out.contains("尾=继续"), "output was {out:?}");
}

#[test]
fn try_catches_throw_but_not_result_failure() {
    let _g = serial();
    let src = "[f]main\ntry=错:\n    f:$失败 业务 没货$\n结束\n成功=%f.成功%|捕获=%错%|\n";
    let out = run_src(src);
    assert!(out.contains("成功=false"), "output was {out:?}");
    // `$失败` 是普通值，不会进入 catch；catch 变量保持空串
    assert!(out.contains("捕获=|"), "output was {out:?}");
}

#[test]
fn result_failure_can_be_thrown_and_caught() {
    let _g = serial();
    let src = "[f]main\ntry=错:\n    f:$失败 业务 没货$\n    e:%f.错误%\n    $抛出 %e%$\n结束\n类型=%错.类型% 信息=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("类型=业务"), "output was {out:?}");
    assert!(out.contains("信息=没货"), "output was {out:?}");
}

#[test]
fn task_failure_is_reported_through_wait() {
    let _g = serial();
    let src = "[f]main\n异步=t:$失败方$\n_:$t.执行$\ntry=错:\n    $t.等待 2000$\n结束\n状态=$t.状态$\n错误=%错.信息%\n\n[函数]失败方\n$抛出 业务 任务失败$\n";
    let out = run_src(src);
    assert!(out.contains("状态=失败"), "output was {out:?}");
    assert!(out.contains("任务失败"), "output was {out:?}");
}

#[test]
fn defer_cleanup_still_runs_on_error() {
    let _g = serial();
    let src = "[f]main\ntry=错:\n    结束执行 清理\n    $报错 出错$\n结束\n捕获=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("清理"), "output was {out:?}");
    assert!(out.contains("捕获=出错"), "output was {out:?}");
}

#[test]
fn host_uncaught_callback_observes_error_once() {
    let _g = serial();
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let bucket = seen.clone();
    let engine = Engine::new(EngineConfig {
        log_dir: String::new(),
        debug: false,
        on_uncaught: Some(Arc::new(move |ev| {
            bucket
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((ev.kind.clone(), ev.message.clone()));
        })),
    });
    let out = run_src("[f]main\n$抛出 业务 库存不足$\n");
    assert!(out.contains("库存不足"), "output was {out:?}");
    let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(seen.len(), 1, "callback should fire once, got {seen:?}");
    assert_eq!(seen[0].0, "业务");
    assert_eq!(seen[0].1, "库存不足");
    drop(seen);
    drop(engine);
    nebula::host::engine::set_uncaught_handler(None);
}

#[test]
fn host_uncaught_callback_ignores_caught_errors() {
    let _g = serial();
    let seen: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let bucket = seen.clone();
    let engine = Engine::new(EngineConfig {
        log_dir: String::new(),
        debug: false,
        on_uncaught: Some(Arc::new(move |_ev| {
            *bucket.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        })),
    });
    let out = run_src("[f]main\ntry=错:\n    $报错 被捕获$\n结束\n%错.信息%\n");
    assert!(out.contains("被捕获"), "output was {out:?}");
    assert_eq!(*seen.lock().unwrap_or_else(|e| e.into_inner()), 0);
    drop(engine);
    nebula::host::engine::set_uncaught_handler(None);
}

#[test]
fn error_kind_aliases_are_normalized() {
    let _g = serial();
    let src = "[f]main\ntry=错:\n    $抛出 type 类型问题$\n结束\n%错.类型%\n";
    let out = run_src(src);
    assert!(out.contains("类型"), "output was {out:?}");
}

#[test]
fn custom_error_kinds_remain_open() {
    let _g = serial();
    let src = "[f]main\ntry=错:\n    $抛出 我的业务 自定义$\n结束\n%错.类型%\n";
    let out = run_src(src);
    assert!(out.contains("我的业务"), "output was {out:?}");
}
