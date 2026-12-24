//! R2：墙钟预算与宿主取消能在阻塞等待中及时生效。
use std::sync::Arc;
use std::time::{Duration, Instant};

use nebula::security::quota::{enter, Quota};
use nebula::runtime::dict::runner::{dic_run_with_p_cancel, RunCancel};
use nebula::runtime::core::value::Val;
use nebula::{dic_run, init, NebulaDic};

#[test]
fn delay_stops_at_the_wall_budget() {
    init();
    let d = NebulaDic::from_text("cancel_wall.n", "[f]main\n$延迟 5000$\n");
    let _q = enter(Arc::new(Quota::new(0, 100, 0)));
    let started = Instant::now();
    let out = dic_run(&d, "main");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "延迟没有被墙钟打断，耗时 {:?}",
        started.elapsed()
    );
    assert!(out.contains("执行时长"), "输出={out:?}");
}

#[test]
fn host_cancel_interrupts_delay() {
    init();
    let cancel = RunCancel::new();
    let worker_cancel = cancel.clone();
    let worker = std::thread::spawn(move || {
        let d = NebulaDic::from_text("cancel_delay.n", "[f]main\n$延迟 5000$\n");
        dic_run_with_p_cancel(&d, "main", Val::arc(), &worker_cancel)
    });
    std::thread::sleep(Duration::from_millis(150));
    let started = Instant::now();
    cancel.cancel();
    let out = worker.join().expect("执行线程不应 panic");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "取消没有及时生效，耗时 {:?}",
        started.elapsed()
    );
    assert!(out.contains("执行已取消"), "输出={out:?}");
}

#[cfg(feature = "http-client")]
#[test]
fn http_request_is_clamped_to_the_wall_budget() {
    init();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        if let Ok((_stream, _)) = listener.accept() {
            std::thread::sleep(Duration::from_millis(1500));
        }
    });
    let src = format!("[f]main\n$访问 http://{addr}/$\n");
    let d = NebulaDic::from_text("cancel_http.n", &src);
    let _q = enter(Arc::new(Quota::new(0, 300, 0)));
    let started = Instant::now();
    let out = dic_run(&d, "main");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "HTTP 没有按墙钟预算收紧，耗时 {:?}，输出={out:?}",
        started.elapsed()
    );
    server.join().unwrap();
}
