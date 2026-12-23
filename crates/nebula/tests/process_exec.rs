//! S12 进程封装回归：不经 shell、结构化结果、超时与沙箱拒绝。

use std::sync::{Mutex, MutexGuard};

use nebula::security::sandbox::{self, Sandbox};
use nebula::{dic_run, init, NebulaDic};

/// 沙箱开关是进程级全局状态；同一测试二进制里的用例必须串行，
/// 否则「默认拒绝」用例会污染其它用例。
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(src: &str) -> String {
    let _serial = serial();
    init();
    let d = NebulaDic::from_text("process_exec.n", src);
    dic_run(&d, "main")
}

#[test]
fn dsl_returns_structured_process_result() {
    #[cfg(windows)]
    let src = "[f]main\nr:$启动进程 cmd [\"/C\",\"echo hello\"] {\"超时\":10000}$\n%r.退出码%|%r.标准输出%|%r.成功%\n";
    #[cfg(not(windows))]
    let src = "[f]main\nr:$启动进程 sh [\"-c\",\"printf hello\"] {\"超时\":10000}$\n%r.退出码%|%r.标准输出%|%r.成功%\n";

    let out = run(src);
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 3, "输出={out:?}");
    assert_eq!(parts[0], "0", "输出={out:?}");
    assert_eq!(parts[1].trim(), "hello", "输出={out:?}");
    assert_eq!(parts[2], "true", "输出={out:?}");
}

#[test]
fn dsl_timeout_is_reported_as_result() {
    #[cfg(windows)]
    let src = "[f]main\nr:$启动进程 cmd [\"/C\",\"ping -n 10 127.0.0.1 >nul\"] {\"超时\":150}$\n%r.超时%|%r.成功%\n";
    #[cfg(not(windows))]
    let src = "[f]main\nr:$启动进程 sh [\"-c\",\"sleep 2\"] {\"超时\":150}$\n%r.超时%|%r.成功%\n";

    let out = run(src);
    assert_eq!(out.trim(), "true|false", "输出={out:?}");
}

#[test]
fn dsl_rejects_bad_options() {
    let out = run("[f]main\ntry=错:\n    $启动进程 cmd [] {\"未知\":1}$\n结束\n%错%\n");
    assert!(out.contains("未知选项"), "输出={out:?}");
}

#[test]
fn sandbox_blocks_process_start_by_default() {
    let _serial = serial();
    init();
    let mut sb = Sandbox::new();
    sb.enable();
    sandbox::set_sandbox(sb);

    let src = "[f]main\ntry=错:\n    $启动进程 cmd$\n结束\n%错%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");

    sandbox::set_sandbox(Sandbox::new());
    assert!(out.contains("沙箱模式禁止启动外部进程"), "输出={out:?}");
}

#[test]
fn process_list_and_info_are_json() {
    let pid = std::process::id();
    let out = run(&format!(
        "[f]main\n列:$进程列表 $\n数:$JSON长度 %列%$\n信:$进程信息 {pid}$\n名:$JSON解析 %信% 名称$\n号:$JSON解析 %信% pid$\n号%号% 数%数% 名%名%\n"
    ));
    assert!(out.contains(&format!("号{pid}")), "输出={out:?}");
    let count = out
        .split_whitespace()
        .find_map(|part| part.strip_prefix('数'))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0);
    assert!(count >= 1, "输出={out:?}");
    let name = out
        .split_whitespace()
        .find_map(|part| part.strip_prefix('名'))
        .unwrap_or("");
    assert!(!name.is_empty(), "输出={out:?}");
}

#[test]
fn kill_process_stops_child() {
    #[cfg(windows)]
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "ping -n 30 127.0.0.1 >nul"])
        .spawn()
        .expect("启动子进程");
    #[cfg(not(windows))]
    let mut child = std::process::Command::new("sh")
        .args(["-c", "sleep 30"])
        .spawn()
        .expect("启动子进程");

    let pid = child.id();
    let out = run(&format!("[f]main\n$结束进程 {pid} true$\n"));
    assert_eq!(out.trim(), "true", "输出={out:?}");
    let _ = child.wait();
}

#[test]
fn kill_process_refuses_engine_itself() {
    let pid = std::process::id();
    let out = run(&format!(
        "[f]main\ntry=错:\n    $结束进程 {pid}$\n结束\n%错.信息%\n"
    ));
    assert!(out.contains("不能结束引擎自身"), "输出={out:?}");
}
