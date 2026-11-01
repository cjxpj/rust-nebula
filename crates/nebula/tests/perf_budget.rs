//! 性能预算冒烟（T10）。

use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};

fn run_timed(src: &str) -> (String, Duration) {
    let dic = NebulaDic::from_text("perf_budget.n", src);
    let start = Instant::now();
    let out = dic_run(&dic, "main");
    (out, start.elapsed())
}

#[test]
#[ignore = "性能预算冒烟：显式 cargo test --ignored 才运行"]
fn dispatch_loop_stays_within_budget() {
    nebula::init();
    let (out, elapsed) = run_timed(
        r#"
[f]main
a:0
循环:i=100000
    a+:1
结束
%a%
"#,
    );
    assert_eq!(out, "100000");
    // 发布档基准在数十毫秒量级，debug 测试约 0.3 秒；5 秒上限留出充足余量。
    assert!(
        elapsed < Duration::from_secs(5),
        "10 万次循环耗时 {elapsed:?}，超过 5s 的宽松上限"
    );
}
