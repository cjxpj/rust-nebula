//! 执行器子进程隔离的集成测试：worker 协议、隔离执行、边界隐藏、超时与错误分类。
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nebula::extension::worker::{WorkerRequest, WorkerResponse, POOL_FLAG, WORKER_FLAG};
use nebula::extension::worker_client::{
    configure_pool, pool_enabled, pool_stats, reset_pool_config, run_isolated, run_pooled,
    set_worker_program, shutdown_pool,
};
use nebula::{dic_run, init, NebulaDic};

/// worker 池的容量、空闲回收与统计是进程级全局状态；同一测试二进制里的
/// 池用例必须串行，否则会互相覆盖配置、读到对方的池统计。
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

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

/// 改池配置的守卫：用例结束（含 panic）时恢复默认配置并关闭池，避免影响后续用例。
struct PoolGuard;

impl Drop for PoolGuard {
    fn drop(&mut self) {
        reset_pool_config();
        shutdown_pool();
    }
}

/// 按指定容量 / 空闲回收 / 池满等待参数重建一代池；先关旧池保证新配置立即生效。
fn use_pool(size: usize, idle_ms: u64, acquire_ms: u64) -> PoolGuard {
    shutdown_pool();
    configure_pool(size, idle_ms, acquire_ms);
    PoolGuard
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
    let _serial = serial();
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

/// 隔离执行时注入的标量变量同样能被 `[变量]` 正文读到。
#[test]
fn isolated_lazy_variable_reads_injected_arg() {
    let _serial = serial();
    init();
    worker_program();
    let dir = temp_dir("lazy");
    let child = dir.join("child.n");
    std::fs::write(&child, "\n[变量]问候\n你好%名字%\n\n[f]main\n%问候%\n").unwrap();
    let child_s = child.to_string_lossy().replace('\\', "/");
    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置隔离 true$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        child_s
    );
    let d = NebulaDic::from_text("main-iso-lazy.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好张三");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 父进程对象不能跨进程：隔离下带「注入函数」的执行被显式拒绝，关闭隔离时注入照常生效。
#[test]
fn isolation_rejects_parent_injection() {
    init();
    worker_program();
    let dir = temp_dir("inject");
    let lib = dir.join("lib.n");
    std::fs::write(&lib, "\n[函数]打招呼 参数1\n你好，%参数1%\n").unwrap();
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

/// 隔离执行不再截断大输出：超过旧 1 MiB 上限的文本应完整回传。
#[test]
fn isolated_output_is_not_truncated() {
    let _serial = serial();
    init();
    let program = worker_program();
    let long = "x".repeat(1_200_000);
    let source = format!("\n[f]main\n{long}\n");
    let out = run_isolated(&inline_request(&source, 10_000), &program).expect("隔离执行应成功");
    let text = out.trim_end_matches(['\r', '\n']);
    assert_eq!(text.len(), 1_200_000, "输出被截断，长度={}", text.len());
    assert!(text.chars().all(|c| c == 'x'), "输出内容被改写");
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

/// 池模式会复用同一个常驻 worker：第二次执行不再新建进程。
#[test]
fn pool_reuses_worker_process() {
    let _serial = serial();
    init();
    let program = worker_program();
    shutdown_pool();
    assert!(pool_enabled(), "默认应启用常驻 worker 池");
    let first = inline_request("\n[f]main\n第一次\n", 5_000);
    assert_eq!(run_pooled(&first, &program).unwrap(), "第一次");
    let after_first = pool_stats().expect("池模式执行后应有池");
    assert_eq!(
        after_first.spawned, 1,
        "第一个请求应新建进程：{after_first:?}"
    );
    assert_eq!(after_first.reused, 0);
    assert_eq!(after_first.idle, 1, "用完应归还空闲队列：{after_first:?}");

    let second = inline_request("\n[f]main\n第二次\n", 5_000);
    assert_eq!(run_pooled(&second, &program).unwrap(), "第二次");
    let after_second = pool_stats().expect("池应还在");
    assert_eq!(
        after_second.spawned, 1,
        "第二个请求应复用同一进程：{after_second:?}"
    );
    assert_eq!(after_second.reused, 1);
    shutdown_pool();
    assert!(pool_stats().is_none(), "关闭后池应被移除");
}

/// 并发请求：池内成员按 id 一一匹配响应，不串输出；并发量超过容量时排队等空闲。
#[test]
fn pool_serves_concurrent_requests_without_cross_talk() {
    let _serial = serial();
    init();
    let program = worker_program();
    let _guard = use_pool(4, 60_000, 5_000);
    let mut handles = Vec::new();
    for index in 0..8 {
        let program = program.clone();
        handles.push(std::thread::spawn(move || {
            // 加一点延迟让 8 个请求真正同时在飞；每人的输出都不同，串响应会被断言抓到。
            let source = format!("\n[f]main\n$延迟 120$\n并发{index}\n");
            let request = inline_request(&source, 5_000);
            run_pooled(&request, &program)
        }));
    }
    let mut outputs = Vec::new();
    for handle in handles {
        outputs.push(handle.join().unwrap().expect("并发请求不应失败"));
    }
    outputs.sort();
    let mut expected: Vec<String> = (0..8).map(|i| format!("并发{i}")).collect();
    expected.sort();
    assert_eq!(outputs, expected, "每个请求都应拿到自己的输出");
    let stats = pool_stats().expect("并发执行后应有池");
    assert_eq!(stats.size, 4, "容量应为配置的 4：{stats:?}");
    assert!(stats.spawned <= 4, "不应超过池容量创建进程：{stats:?}");
    assert_eq!(
        stats.spawned + stats.reused,
        8,
        "每个请求都应有对应成员：{stats:?}"
    );
    assert!(stats.reused >= 4, "排队请求应复用完成的成员：{stats:?}");
}

/// 超时的成员必须丢弃：下一次执行重新拉起进程，而不是复用卡死的 worker。
#[test]
fn pool_discards_timed_out_worker_and_rebuilds() {
    let _serial = serial();
    init();
    let program = worker_program();
    let _guard = use_pool(1, 60_000, 5_000);
    let slow = inline_request("\n[f]main\n$延迟 5000$\n太慢\n", 300);
    let start = Instant::now();
    let err = run_pooled(&slow, &program).expect_err("池模式也应超时");
    assert!(err.contains("执行超时"), "错误应说明超时：{err}");
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "超时不应挂死，实际用时 {:?}",
        start.elapsed()
    );
    let after_timeout = pool_stats().expect("池应还在");
    assert_eq!(after_timeout.busy, 0, "超时成员不应继续占位：{after_timeout:?}");
    assert_eq!(
        after_timeout.idle, 0,
        "超时成员不应回到空闲队列：{after_timeout:?}"
    );

    let ok = inline_request("\n[f]main\n恢复\n", 5_000);
    assert_eq!(run_pooled(&ok, &program).unwrap(), "恢复");
    let rebuilt = pool_stats().expect("池应还在");
    assert_eq!(
        rebuilt.spawned,
        after_timeout.spawned + 1,
        "应重建进程：{rebuilt:?}"
    );
}

/// 池满时第二个请求等待空闲，超过等待时间报「执行器繁忙」，不会无限阻塞。
#[test]
fn pool_reports_busy_when_full() {
    let _serial = serial();
    init();
    let program = worker_program();
    let _guard = use_pool(1, 60_000, 200);
    let slow_program = program.clone();
    let slow = std::thread::spawn(move || {
        let request = inline_request("\n[f]main\n$延迟 1200$\n慢请求\n", 5_000);
        run_pooled(&request, &slow_program)
    });
    let start = Instant::now();
    while pool_stats().map(|s| s.busy).unwrap_or(0) == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "慢请求没有占用池成员"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let fast = inline_request("\n[f]main\n快请求\n", 5_000);
    let busy_start = Instant::now();
    let err = run_pooled(&fast, &program).expect_err("池满时第二个请求应报繁忙");
    assert!(err.contains("执行器繁忙"), "错误应说明繁忙：{err}");
    assert!(
        busy_start.elapsed() < Duration::from_secs(2),
        "繁忙应尽快返回"
    );
    assert_eq!(slow.join().unwrap().unwrap(), "慢请求", "慢请求本身应正常完成");
}

/// 空闲超时的成员由回收线程关闭，下次执行按需重建。
#[test]
fn pool_recycles_idle_worker() {
    let _serial = serial();
    init();
    let program = worker_program();
    let _guard = use_pool(1, 100, 5_000);
    let first = inline_request("\n[f]main\n一\n", 5_000);
    assert_eq!(run_pooled(&first, &program).unwrap(), "一");
    assert_eq!(pool_stats().unwrap().idle, 1, "执行完应有一个空闲成员");

    let start = Instant::now();
    while pool_stats().map(|s| s.idle).unwrap_or(0) > 0 {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "空闲成员没有被回收"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let second = inline_request("\n[f]main\n二\n", 5_000);
    assert_eq!(run_pooled(&second, &program).unwrap(), "二");
    let stats = pool_stats().unwrap();
    assert_eq!(stats.spawned, 2, "回收后应重建进程：{stats:?}");
}

/// 常驻模式：一个进程连续处理多条请求，响应按 id 对应请求，读完 EOF 正常退出。
#[test]
fn resident_worker_handles_multiple_requests_with_ids() {
    init();
    let program = worker_program();
    let mut child = Command::new(&program)
        .arg(WORKER_FLAG)
        .arg(POOL_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("常驻 worker 应该能启动");
    {
        let mut stdin = child.stdin.take().unwrap();
        for (id, text) in [(7_u64, "甲"), (8_u64, "乙")] {
            let mut request = inline_request(&format!("\n[f]main\n{text}\n"), 5_000);
            request.id = id;
            stdin
                .write_all(&serde_json::to_vec(&request).unwrap())
                .unwrap();
            stdin.write_all(b"\n").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "worker stderr：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let responses: Vec<WorkerResponse> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), 2, "每个请求都应有一行响应");
    assert_eq!((responses[0].id, responses[0].output.as_str()), (7, "甲"));
    assert_eq!((responses[1].id, responses[1].output.as_str()), (8, "乙"));
}

/// 单次模式保持兼容：一个进程只处理一条请求，响应照旧不带 id。
#[test]
fn single_shot_mode_still_works() {
    init();
    let program = worker_program();
    let request = inline_request("\n[f]main\n单次\n", 5_000);
    assert_eq!(run_isolated(&request, &program).unwrap(), "单次");
}

/// 走「执行器」的隔离执行同样进常驻池：两次执行复用同一进程，标量变量照常注入。
#[test]
fn isolated_executor_reuses_pooled_worker() {
    let _serial = serial();
    init();
    worker_program();
    shutdown_pool();
    let dir = temp_dir("pool-reuse");
    let child = dir.join("child.n");
    std::fs::write(&child, "\n[f]main\n%名字%:池\n").unwrap();
    let child_s = child.to_string_lossy().replace('\\', "/");
    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置隔离 true$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        child_s
    );
    let d = NebulaDic::from_text("main-pool-reuse.n", &src);
    assert_eq!(dic_run(&d, "main"), "张三:池");
    assert_eq!(dic_run(&d, "main"), "张三:池");
    let stats = pool_stats().expect("执行器隔离后应有 worker 池");
    assert_eq!(
        stats.spawned, 1,
        "两次隔离执行应复用同一 worker：{stats:?}"
    );
    assert!(stats.reused >= 1, "第二次执行应复用空闲成员：{stats:?}");
    shutdown_pool();
    let _ = std::fs::remove_dir_all(&dir);
}
