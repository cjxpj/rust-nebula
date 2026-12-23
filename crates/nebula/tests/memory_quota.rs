//! R1 累计内存配额：opt-in、累计语义、每次执行清零与内置查询函数。

use std::sync::Arc;

use nebula::security::quota::{enter, Quota};
use nebula::{dic_run, init, NebulaDic};

/// 单次 600 KiB；连续两次累计 1200 KiB，超过 1 MiB 上限。
const BIG: usize = 600 * 1024;
const ONE_MIB: usize = 1024 * 1024;

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("memory_quota.n", src);
    dic_run(&d, "main")
}

/// 安装一个只限制累计内存的配额；离开作用域自动恢复线程状态。
fn with_memory_limit<T>(bytes: usize, f: impl FnOnce() -> T) -> T {
    init();
    let _guard = enter(Arc::new(Quota::new(0, 0, 0).with_max_memory(bytes)));
    f()
}

/// 同一次执行里连续分配两次 600 KiB（都在 try 内，错误可被捕获）。
fn src_two_big_allocations() -> String {
    format!("[f]main\ntry=错:\n    a:a\n    a*:{BIG}\n    b:a\n    b*:{BIG}\n结束\n%错%\n")
}

#[test]
fn default_setting_is_zero_and_unlimited() {
    init();
    let out = run("[f]main\n上限=$内存上限$\n");
    assert!(out.contains("上限=0"), "默认应返回 0，输出={out:?}");
    assert!(!out.contains("累计内存超限"), "输出={out:?}");

    // 默认不限制：同一执行内两次 600 KiB 分配都能成功，且不计入用量。
    let out = run(&format!(
        "[f]main\na:a\n    a*:{BIG}\n    b:a\n    b*:{BIG}\n用量=$内存用量$\n"
    ));
    assert!(!out.contains("累计内存超限"), "默认不应限制，输出={out:?}");
    assert!(out.contains("用量=0"), "未开启时用量恒为 0，输出={out:?}");
}

#[test]
fn second_allocation_beyond_limit_is_rejected() {
    let out = with_memory_limit(ONE_MIB, || run(&src_two_big_allocations()));
    assert!(out.contains("累计内存超限"), "输出={out:?}");
    assert!(out.contains("已用 614400 字节"), "输出={out:?}");
    assert!(out.contains(&format!("本次 {BIG} 字节")), "输出={out:?}");
    assert!(out.contains("上限 1048576 字节"), "输出={out:?}");
    assert!(out.contains("MAX_MEMORY_BYTES"), "输出={out:?}");
}

#[test]
fn memory_error_is_catchable_by_try() {
    let src = format!(
        "[f]main\ntry=错:\n    a:a\n    a*:{BIG}\n    b:a\n    b*:{BIG}\n结束\n%错%\n用量=$内存用量$\n"
    );
    let out = with_memory_limit(ONE_MIB, || run(&src));
    assert!(out.contains("累计内存超限"), "输出={out:?}");
    // 第二次分配失败但没有计入；try 之后的语句继续执行。
    assert!(out.ends_with("用量=614400"), "输出={out:?}");
}

#[test]
fn usage_is_cleared_for_each_execution() {
    let src = format!("[f]main\na:a\n    a*:{BIG}\n用量=$内存用量$\n");
    let (first, second) = with_memory_limit(ONE_MIB, || (run(&src), run(&src)));
    assert!(first.contains("用量=614400"), "第一次={first:?}");
    assert!(second.contains("用量=614400"), "第二次={second:?}");
    assert!(
        !second.contains("累计内存超限"),
        "第二次不应继承上次用量，输出={second:?}"
    );
}

#[test]
fn usage_grows_with_allocations() {
    let out = with_memory_limit(ONE_MIB, || run("[f]main\n用量=$内存用量$\n"));
    assert!(out.contains("用量=0"), "尚未分配时应为 0，输出={out:?}");

    let out = with_memory_limit(ONE_MIB, || {
        run(&format!("[f]main\na:a\n    a*:{BIG}\n用量=$内存用量$\n"))
    });
    assert!(out.contains("用量=614400"), "分配后应增长，输出={out:?}");
}

#[test]
fn limit_reports_configured_value() {
    let out = with_memory_limit(ONE_MIB, || run("[f]main\n上限=$内存上限$\n"));
    assert!(out.contains("上限=1048576"), "输出={out:?}");
}

#[test]
fn disabled_override_keeps_behavior_unchanged() {
    let out = with_memory_limit(0, || {
        run(&format!(
            "[f]main\n上限=$内存上限$\na:a\n    a*:{BIG}\n    b:a\n    b*:{BIG}\n用量=$内存用量$\n"
        ))
    });
    assert!(out.contains("上限=0"), "输出={out:?}");
    assert!(!out.contains("累计内存超限"), "输出={out:?}");
    assert!(out.contains("用量=0"), "输出={out:?}");
}
