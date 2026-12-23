use std::sync::Arc;

use nebula::security::quota::{enter, Quota};
use nebula::{dic_run, init, NebulaDic};

#[test]
fn fuel_exhaustion_stops_infinite_loop() {
    init();
    let d = NebulaDic::from_text(
        "q.n",
        "[f]main\n条件循环:\n  x:1\n结束\n",
    );
    let _g = enter(Arc::new(Quota::new(2_000, 0, 0)));
    let out = dic_run(&d, "main");
    assert!(
        out.contains("执行配额耗尽：指令数超过上限"),
        "实际输出：{}",
        out
    );
}

#[test]
fn output_exhaustion_stops_and_reports() {
    init();
    let d = NebulaDic::from_text(
        "q.n",
        "[f]main\n循环:i=100\n  12345678901234567890\n结束\n",
    );
    let _g = enter(Arc::new(Quota::new(0, 0, 100)));
    let out = dic_run(&d, "main");
    assert!(out.len() < 300, "输出未被限制：{} 字节", out.len());
    assert!(
        out.contains("执行配额耗尽：输出超过上限"),
        "实际输出：{}",
        out
    );
}

#[test]
fn default_quota_does_not_break_normal_script() {
    init();
    let d = NebulaDic::from_text("q.n", "[f]main\n$计算 1 + 1$\n");
    let out = dic_run(&d, "main");
    assert_eq!(out, "2");
}
