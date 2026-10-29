//! 执行器子进程隔离的集成测试：worker 协议、隔离执行、边界隐藏、超时与错误分类。
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nebula::worker::{WorkerRequest, WorkerResponse, WORKER_FLAG};
use nebula::worker_client::{run_isolated, set_worker_program};
use nebula::{dic_run, init, NebulaDic};

/// 每个用例独立的临时目录。
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula_iso_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 测试二进制与 worker 不在同一目录，显式告诉 client 程序位置（OnceLock，多用例同值）。
fn worker_program() -> String {
    let program = env!("CARGO_BIN_EXE_nebula-worker").to_string();
    let _ = set_worker_program(&program);
    program
}

fn inline_request(source: &str, timeout_ms: u64) -> WorkerRequest {
    WorkerRequest {
        source: source.to_string(),
        timeout_ms,
        ..Default::default()
    }
}

/// worker 二进制可以被父进程直接拉起，按「一行 JSON 进、一行 JSON 出」执行内联词库。
#[test]
fn worker_binary_runs_request_over_stdio() {
    init();
    let program = worker_program();
    let request = inline_request("\n[f]main\n你好，worker\n", 5_000);
    let mut child = Command::new(&program)
        .arg(WORKER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("worker 应该能启动");
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(&serde_json::to_vec(&request).unwrap())
            .unwrap();
        stdin.write_all(b"\n").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "worker stderr：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let line = stdout.lines().last().unwrap_or_default();
    let response: WorkerResponse = serde_json::from_str(line).unwrap();
    assert!(response.ok, "worker 报错：{}", response.error);
    assert_eq!(response.output, "你好，worker");
}

/// 设置隔离后执行文件：标量变量走协议传给 worker，输出与进程内一致。
#[test]
fn isolated_file_execution_receives_scalar_args() {
    init();
    worker_program();
    let dir = temp_dir("file");
    let child = dir.join("child.n");
    std::fs::write(&child, "\n[f]main\n%名字%:隔离\n").unwrap();
    let child_s = child.to_string_lossy().replace('\\', "/");
    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置隔离 true$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        child_s
    );
    let d = NebulaDic::from_text("main-iso.n", &src);
    assert_eq!(dic_run(&d, "main"), "张三:隔离");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 父进程对象不能跨进程：隔离下带「注入函数」的执行被显式拒绝，关闭隔离时注入照常生效。
#[test]
fn isolation_rejects_parent_injection() {
    init();
    worker_program();
    let dir = temp_dir("inject");
    let lib = dir.join("lib.n");
    std::fs::write(&lib, "\n[函数]打招呼(参数1)\n你好，%参数1%\n").unwrap();
    let child = dir.join("child.n");
    std::fs::write(&child, "\n[f]main\n$问好 世界$\n").unwrap();
    let lib_s = lib.to_string_lossy().replace('\\', "/");
    let child_s = child.to_string_lossy().replace('\\', "/");

    // 隔离关闭：注入函数照常可见（旧行为）。
    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置隔离 false$\n$s.注入函数 {} 打招呼 问好$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        lib_s, child_s
    );
    let d = NebulaDic::from_text("main-inject-off.n", &src);
    assert_eq!(
        dic_run(&d, "main"),
        "你好，世界",
        "隔离关闭时应保持进程内旧行为"
    );

    // 隔离开启：注入函数是父进程里的函数指针，无法跨进程，必须显式报错而不是静默回退。
    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置隔离 true$\n$s.注入函数 {} 打招呼 问好$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        lib_s, child_s
    );
    let d = NebulaDic::from_text("main-inject-on.n", &src);
    let out = dic_run(&d, "main");
    assert!(
        out.contains("执行器隔离"),
        "隔离下注入函数应被显式拒绝，实际输出：{out:?}"
    );
    assert!(
        !out.contains("你好，世界"),
        "隔离下不应执行到注入函数，实际输出：{out:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 隔离执行超时：返回中文错误、及时返回，不挂死在 worker 上。
#[test]
fn isolated_execution_times_out_with_message() {
    init();
    let program = worker_program();
    let request = inline_request("\n[f]main\n$延迟 5000$\n完\n", 300);
    let start = Instant::now();
    let err = run_isolated(&request, &program).expect_err("应当超时");
    let elapsed = start.elapsed();
    assert!(err.contains("执行超时"), "错误应说明超时：{err}");
    assert!(
        elapsed < Duration::from_secs(4),
        "超时不应挂死，实际用时 {elapsed:?}"
    );
}

/// worker 程序不存在时给出明确错误，而不是静默失败或回退到进程内执行。
#[test]
fn missing_worker_reports_clear_error() {
    init();
    let request = inline_request("\n[f]main\nx\n", 1_000);
    let err = run_isolated(&request, "C:/nebula-missing-worker/nebula-worker.exe")
        .expect_err("不存在的 worker 应报错");
    assert!(
        err.contains("找不到 worker 程序"),
        "错误应说明找不到 worker：{err}"
    );
}

/// 默认不开隔离：新建的执行器 隔离状态 为 false。
#[test]
fn isolation_defaults_off() {
    init();
    let src = "\n[f]main\ns:$创建执行$\n$s.隔离状态$\n";
    let d = NebulaDic::from_text("main-state.n", src);
    assert_eq!(dic_run(&d, "main"), "false");
}
