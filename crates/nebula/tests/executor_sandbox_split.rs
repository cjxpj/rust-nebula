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
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 true$\n$执行器.禁用函数 标记$\n结:$执行器.执行文件 {} main$\n$结.结果$",
        child.to_string_lossy()
    );
    let blocked = run(&base, "main");
    assert!(
        blocked.contains("沙箱模式下禁止调用函数：标记"),
        "开启一键隔离后函数名单未拦截自定义禁用函数，输出={blocked:?}"
    );

    let off = format!(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 true$\n$执行器.禁用函数 标记$\n$执行器.设置函数沙箱 false$\n结:$执行器.执行文件 {} main$\n$结.结果$",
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
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 true$\n$执行器.设置函数沙箱 false$\n结:$执行器.执行文件 {} main$\n$结.结果$",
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
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 true$\n$执行器.设置函数沙箱 false$\n结:$执行器.执行文件 {} main$\n$结.结果$",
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
fn executor_sandboxes_default_off_and_one_key_controls_them() {
    let default_off = run(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.路径沙箱状态$\n$执行器.函数沙箱状态$",
        "main",
    );
    assert_eq!(
        default_off.matches("false").count(),
        2,
        "新建执行器两个沙箱应默认关闭，输出={default_off:?}"
    );

    let on = run(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 true$\n$执行器.路径沙箱状态$\n$执行器.函数沙箱状态$",
        "main",
    );
    assert_eq!(
        on.matches("true").count(),
        2,
        "一键隔离应能同时开启两个沙箱，输出={on:?}"
    );
}

#[test]
fn path_sandbox_can_be_toggled() {
    let out = run(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置路径沙箱 true$\n$执行器.路径沙箱状态$\n$执行器.设置路径沙箱 false$\n$执行器.路径沙箱状态$",
        "main",
    );
    assert_eq!(
        out.matches("true").count(),
        1,
        "开启路径沙箱应生效，输出={out:?}"
    );
    assert_eq!(
        out.matches("false").count(),
        1,
        "宿主允许时关闭路径沙箱应生效，输出={out:?}"
    );
}

#[test]
fn high_risk_switch_allows_blocked_builtin() {
    let child = tests_dir().join(format!("__exec_caps_{}.n", std::process::id()));
    std::fs::write(
        &child,
        "\n[f]main\n$系统变量 执行器能力探针 已运行$\n$系统变量 执行器能力探针$\n",
    )
    .unwrap();

    let src = format!(
        "\n[f]main\n执行器:$创建执行 独立$\n$执行器.设置一键隔离 true$\n$执行器.删除禁用函数 系统变量$\n$执行器.设置高危能力 true$\n结:$执行器.执行文件 {} main$\n$结.结果$",
        child.to_string_lossy()
    );
    let out = run(&src, "main");
    let _ = std::fs::remove_file(&child);
    assert!(
        out.contains("已运行") && !out.contains("执行器沙箱禁止调用高危能力"),
        "词库开启高危能力后仍被拦截，输出={out:?}"
    );
}

#[test]
fn one_key_isolation_can_be_turned_on_and_off() {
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
    assert_eq!(
        off.matches("false").count(),
        2,
        "宿主允许后一键隔离应可关闭两个开关，输出={off:?}"
    );
}
