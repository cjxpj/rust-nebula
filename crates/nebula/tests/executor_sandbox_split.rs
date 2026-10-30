//! 执行器函数黑白名单与路径/网络沙箱拆分后的边界测试。
use nebula::{dic_run, init, NebulaDic};
use std::path::PathBuf;

fn run(src: &str, trigger: &str) -> String {
    init();
    let d = NebulaDic::from_text("executor_sandbox_split.n", src);
    dic_run(&d, trigger)
}

fn tests_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests")
}

#[test]
fn function_sandbox_can_be_disabled_for_custom_block_list() {
    let child = tests_dir().join(format!("__exec_split_blocked_{}.n", std::process::id()));
    std::fs::write(
        &child,
        "\n[函数]标记\n标记已运行\n\n[f]main\n$标记$\n",
    )
    .unwrap();

    let base = format!(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.禁用函数 标记$\n结:$执行器.执行文件 {} main$\n$结.结果$",
        child.to_string_lossy()
    );
    let blocked = run(&base, "main");
    assert!(
        blocked.contains("沙箱模式下禁止调用函数：标记"),
        "默认函数沙箱未拦截自定义禁用函数，输出={blocked:?}"
    );

    let off = format!(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.禁用函数 标记$\n$执行器.设置函数沙箱 false$\n结:$执行器.执行文件 {} main$\n$结.结果$",
        child.to_string_lossy()
    );
    let allowed = run(&off, "main");
    let _ = std::fs::remove_file(&child);
    assert!(
        allowed.contains("标记已运行"),
        "关闭函数沙箱后自定义函数仍被拦截，输出={allowed:?}"
    );
}

#[test]
fn path_sandbox_stays_on_when_function_sandbox_is_off() {
    let child = tests_dir().join(format!("__exec_split_path_{}.n", std::process::id()));
    let outside = std::env::temp_dir().join(format!(
        "nebula_exec_split_outside_{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&outside);
    std::fs::write(
        &child,
        format!("\n[f]main\n$读文件 {}$\n", outside.to_string_lossy()),
    )
    .unwrap();

    let src = format!(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置函数沙箱 false$\n结:$执行器.执行文件 {} main$\n$结.结果$",
        child.to_string_lossy()
    );
    let out = run(&src, "main");
    let _ = std::fs::remove_file(&child);
    let _ = std::fs::remove_file(&outside);
    assert!(
        out.contains("沙箱模式禁止访问路径"),
        "关闭函数沙箱后路径沙箱被一并关闭，输出={out:?}"
    );
}

#[test]
fn high_risk_builtins_stay_blocked_when_function_sandbox_is_off() {
    let child = tests_dir().join(format!("__exec_split_high_{}.n", std::process::id()));
    std::fs::write(&child, "\n[f]main\n$创建终端 echo hi$\n").unwrap();

    let src = format!(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置函数沙箱 false$\n结:$执行器.执行文件 {} main$\n$结.结果$",
        child.to_string_lossy()
    );
    let out = run(&src, "main");
    let _ = std::fs::remove_file(&child);
    assert!(
        out.contains("执行器沙箱禁止调用高危能力"),
        "关闭函数沙箱后高危能力层被绕过，输出={out:?}"
    );
}

#[test]
fn path_sandbox_cannot_be_disabled_and_status_reports_split() {
    let out = run(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置路径沙箱 false$\n$执行器.路径沙箱状态$\n$执行器.设置函数沙箱 false$\n$执行器.函数沙箱状态$",
        "main",
    );
    assert!(
        out.contains("执行器路径沙箱不可关闭"),
        "执行器路径沙箱被脚本关闭，输出={out:?}"
    );
    assert!(
        out.contains("true") && out.contains("false"),
        "拆分后的状态查询未分别报告路径/函数沙箱，输出={out:?}"
    );
}

#[test]
fn direct_path_sandbox_assignment_cannot_bypass_host_gate() {
    let out = run(
        "\n[f]main\n执行器:$创建执行 独立$\n执行器.路径沙箱:false\n$执行器.路径沙箱状态$",
        "main",
    );
    assert!(
        out.contains("true"),
        "直接给执行器路径沙箱赋值绕过了宿主门禁，输出={out:?}"
    );
}

#[test]
fn one_key_isolation_defaults_on_and_rejects_off_by_default() {
    let on = run(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离$\n$执行器.函数沙箱状态$\n$执行器.路径沙箱状态$",
        "main",
    );
    assert_eq!(
        on.matches("true").count(),
        2,
        "一键隔离无参时两个开关都应开启，输出={on:?}"
    );

    let off = run(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 false$\n$执行器.函数沙箱状态$\n$执行器.路径沙箱状态$",
        "main",
    );
    assert!(
        off.contains("宿主未开启"),
        "默认宿主设置下关闭一键隔离应被拒绝，输出={off:?}"
    );
    assert_eq!(
        off.matches("true").count(),
        2,
        "拒绝关闭后两个开关应保持开启，输出={off:?}"
    );
}
