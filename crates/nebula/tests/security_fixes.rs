//! 审计 P0/P1 修复的回归测试：递归、线程变量隔离、口令校验、执行器递归。
use nebula::{dic_run, init, NebulaDic};
use std::thread;

fn run(src: &str, trigger: &str) -> String {
    init();
    let d = NebulaDic::from_text("security_fixes.n", src);
    dic_run(&d, trigger)
}

#[test]
fn recursive_function_is_stopped_at_depth_limit() {
    let out = run("\n[f]f\n$f$", "f");
    assert!(
        out.contains("函数调用层级超过上限"),
        "递归未被深度限制拦截，输出={out:?}"
    );
}

#[test]
fn thread_variables_do_not_leak_between_threads() {
    let writer = thread::spawn(|| run("\n[f]main\n_审计令牌_:SESSION-A\n%_审计令牌_%", "main"));
    let written = writer.join().unwrap();
    assert!(
        written.contains("SESSION-A"),
        "线程变量在本线程内没有生效，输出={written:?}"
    );

    let reader = thread::spawn(|| run("\n[f]main\n%_审计令牌_%", "main"));
    let out = reader.join().unwrap();
    assert!(
        !out.contains("SESSION-A"),
        "线程变量跨线程泄露，输出={out:?}"
    );
}

#[test]
fn system_variables_are_visible_across_threads() {
    let writer = thread::spawn(|| run("\n[f]main\n$系统变量 日志目录 database/log$", "main"));
    writer.join().unwrap();

    let reader = thread::spawn(|| run("\n[f]main\n%_日志目录_%", "main"));
    let out = reader.join().unwrap();
    assert_eq!(
        out.trim(),
        "database/log",
        "系统变量应跨线程可见，输出={out:?}"
    );
}

#[test]
fn empty_password_hash_never_verifies() {
    let out = run("\n[f]main\n$密码校验 pw pbkdf2_sha256:1000::$", "main");
    assert!(
        out.contains("false"),
        "空盐空摘要的口令校验未拒绝，输出={out:?}"
    );
}

#[test]
fn executor_sandbox_still_limits_paths_after_unblock() {
    let outside = std::env::temp_dir().join("nebula_exec_policy_outside.txt");
    let _ = std::fs::remove_file(&outside);
    let child = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("__executor_policy_child.n");
    let marker = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("__executor_policy_marker.txt");
    let _ = std::fs::remove_file(&marker);
    let body = format!(
        "[f]main\n$写 {} CHILD-RAN$\n$追加字节 {} HACKED$",
        marker.to_string_lossy(),
        outside.to_string_lossy()
    );
    std::fs::write(&child, body).unwrap();
    let src = format!(
        "执行器:$创建执行 独立$\n$执行器.删除禁用函数 追加字节$\n$执行器.执行文件 {} main$",
        child.to_string_lossy()
    );
    let out = run(&src, "main");
    let ran = marker.exists();
    let _ = std::fs::remove_file(&child);
    let _ = std::fs::remove_file(&marker);
    let leaked = outside.exists();
    let _ = std::fs::remove_file(&outside);
    assert!(
        ran && !leaked,
        "执行器沙箱可被删除禁用函数绕过，输出={out:?}，子词库执行={ran}，越界文件存在={leaked}"
    );
}

#[test]
fn executor_does_not_fall_back_to_parent_main() {
    let out = run(
        "\n[f]main\n数据:[f]main\\r子结果\n执行器:$创建执行 独立$\n$执行器.设置沙箱 false$\n结:$执行器.执行 %数据% main$\n$结.结果$",
        "main",
    );
    assert!(
        out.contains("子结果") && !out.contains("函数调用层级超过上限"),
        "关闭函数名单后仍应执行显式子词库且不回落父 main，输出={out:?}"
    );
}

#[test]
fn invalid_time_format_does_not_panic() {
    let out = run("\n[f]main\n$时间格式化 2024-01-01 %Q$", "main");
    assert_eq!(out, "%Q", "非法时间格式应原样返回而不是 panic");
}

#[test]
fn system_variable_round_trips_with_documented_key() {
    let out = run("\n[f]main\n$系统变量 g AAA$\n%_g_%", "main");
    assert_eq!(out.trim(), "AAA");
}

#[test]
fn system_variables_are_shared_across_threads_and_templates() {
    let writer = thread::spawn(|| run("\n[f]main\n$系统变量 跨线程探针 PROBE-42$", "main"));
    writer.join().unwrap();

    let reader = thread::spawn(|| run("\n[f]main\n$系统变量 跨线程探针$|%跨线程探针%", "main"));
    let out = reader.join().unwrap();
    assert_eq!(out.trim(), "PROBE-42|PROBE-42");
}

#[test]
fn executor_blocks_derived_high_risk_builtins() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let tag = format!("__derived_exec_{}", std::process::id());
    let child = dir.join(format!("{tag}_child.n"));
    let victim = dir.join(format!("{tag}_victim.n"));
    let outside = std::env::temp_dir().join(format!("{tag}_secret.txt"));
    let child_marker = dir.join(format!("{tag}_child_marker.txt"));
    let _ = std::fs::remove_file(&child_marker);
    std::fs::write(&outside, "DERIVED-SECRET").unwrap();
    std::fs::write(
        &victim,
        format!("[f]leak\n$读文件 {}$", outside.to_string_lossy()),
    )
    .unwrap();
    std::fs::write(
        &child,
        format!(
            "[f]main\n$写 {} CHILD$\n$执行词库函数 {} leak$",
            child_marker.to_string_lossy(),
            victim.to_string_lossy()
        ),
    )
    .unwrap();
    let src = format!(
        "执行器:$创建执行 独立$\n$执行器.允许函数 执行词库函数 写 读文件$\n$执行器.执行文件 {} main$",
        child.to_string_lossy()
    );
    let out = run(&src, "main");
    let child_ran = child_marker.exists();
    let _ = std::fs::remove_file(&child);
    let _ = std::fs::remove_file(&victim);
    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_file(&child_marker);
    assert!(
        child_ran && !out.contains("DERIVED-SECRET"),
        "执行器未能阻止派生高危调用，输出={out:?}，子词库执行={child_ran}"
    );
}
