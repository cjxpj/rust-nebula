//! 运行监听集成测试：开启后拦截运行中的词库，记录当前行、变量、CPU 与内存。

use std::sync::Mutex;
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

fn run_builtin(name: &str) -> String {
    let src = format!("\n[f]main\n结果:${name}$\n%结果%\n");
    let d = nebula::NebulaDic::from_text(&format!("monitor_{name}.n"), &src);
    nebula::runtime::dict::runner::dic_run(&d, "main")
}

#[test]
fn monitor_records_running_dict_line_vars_and_resources() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    nebula::toolkit::monitor::set_enabled(false);

    let dir = std::env::temp_dir().join(format!("nebula-monitor-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("long_task.n");
    let source = "\n[f]main\n计数:0\n条件循环:%计数%<40\n    计数+:1\n    说明:执行第%计数%次\n    $延迟 25$\n结束\n";
    std::fs::write(&path, source).unwrap();

    let on: serde_json::Value = serde_json::from_str(&run_builtin("开启运行监听")).expect("状态 JSON");
    assert_eq!(on["enabled"], true, "{on}");
    assert!(nebula::toolkit::monitor::active());

    let dic = nebula::NebulaDic::from_file(&path.to_string_lossy()).expect("加载词库");
    let handle = std::thread::spawn(move || nebula::runtime::dict::runner::dic_run(&dic, "main"));

    let mut found = None;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let text = run_builtin("运行监听数据");
        let snap: serde_json::Value = serde_json::from_str(&text).expect("快照 JSON");
        if let Some(runs) = snap["runs"].as_array() {
            if let Some(run) = runs.iter().find(|r| {
                r["running"].as_bool() == Some(true)
                    && r["path"].as_str().unwrap_or("").replace('\\', "/").contains("long_task.n")
                    && r["line"].as_i64().unwrap_or(0) > 0
                    && r["vars"].to_string().contains("计数")
            }) {
                found = Some((snap.clone(), run.clone()));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    let (snap, run) = found.expect("未捕获到正在运行的词库");

    assert_eq!(run["function"].as_str(), Some("main"), "{run}");
    assert!(run["line"].as_i64().unwrap_or(0) > 0, "{run}");
    assert!(
        run["line_text"].as_str().unwrap_or("").contains("计数") || run["line_text"].as_str().unwrap_or("").contains("延迟"),
        "应记录当前源码行：{run}"
    );
    assert!(run["duration_ms"].as_f64().unwrap_or(0.0) >= 0.0, "{run}");
    assert!(run["cpu_ms"].as_f64().is_some(), "{run}");
    assert!(run["mem_bytes"].as_u64().unwrap_or(0) > 0, "内存估算应大于 0：{run}");
    assert_eq!(run["mem_source"].as_str(), Some("estimate"), "{run}");

    let vars_json = run["vars"].to_string();
    assert!(vars_json.contains("计数"), "应包含正在运行的变量：{vars_json}");
    assert!(vars_json.contains("说明"), "应包含正在运行的变量：{vars_json}");
    assert!(!run["line_text"].as_str().unwrap_or("").is_empty(), "{run}");

    let summary = &snap["summary"];
    assert!(summary["active_runs"].as_u64().unwrap_or(0) >= 1, "{snap}");
    let active_total = summary["active_runs"].as_u64().unwrap_or(0);
    assert!(active_total >= 1);

    let out = handle.join().expect("执行线程应正常结束");
    assert!(out.is_empty(), "延迟循环不应输出内容：{out}");

    let done: serde_json::Value =
        serde_json::from_str(&run_builtin("运行监听数据")).expect("结束快照 JSON");
    let finished = done["runs"]
        .as_array()
        .and_then(|runs| {
            runs.iter().find(|r| {
                r["path"].as_str().unwrap_or("").replace('\\', "/").contains("long_task.n")
                    && r["running"].as_bool() == Some(false)
            })
        })
        .unwrap_or_else(|| panic!("结束后应保留历史记录：{done}"));
    assert!(finished["ended_at"].as_i64().unwrap_or(0) > 0, "{finished}");

    let off: serde_json::Value =
        serde_json::from_str(&run_builtin("关闭运行监听")).expect("关闭状态 JSON");
    assert_eq!(off["enabled"], false, "{off}");
    assert!(!nebula::toolkit::monitor::active());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn monitor_enabled_mid_run_keeps_single_run_without_helper_explosion() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    nebula::toolkit::monitor::set_enabled(false);

    let dir = std::env::temp_dir().join(format!("nebula-monitor-mid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mid_run.n");
    let source = "\n[f]main\n计数:0\n条件循环:%计数%<80\n    计数+:1\n    $辅助 %计数%$\n    $延迟 15$\n结束\n\n[函数]辅助 序号\n临时:%序号%\n";
    std::fs::write(&path, source).unwrap();

    let dic = nebula::NebulaDic::from_file(&path.to_string_lossy()).expect("加载词库");
    let handle = std::thread::spawn(move || nebula::runtime::dict::runner::dic_run(&dic, "main"));
    std::thread::sleep(Duration::from_millis(80));

    let on: serde_json::Value = serde_json::from_str(&run_builtin("开启运行监听")).expect("状态 JSON");
    assert_eq!(on["enabled"], true, "{on}");

    let mut saw_active = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        let text = run_builtin("运行监听数据");
        let snap: serde_json::Value = serde_json::from_str(&text).expect("快照 JSON");
        let runs = snap["runs"].as_array().cloned().unwrap_or_default();
        let same_dict = runs
            .iter()
            .filter(|r| r["path"].as_str().unwrap_or("").replace('\\', "/").contains("mid_run.n"))
            .count();
        assert!(
            same_dict <= 3,
            "监听中途开启后不应为每次辅助函数调用新建运行实例：共 {} 条\n{}",
            same_dict,
            snap
        );
        if runs.iter().any(|r| {
            r["running"].as_bool() == Some(true)
                && r["path"].as_str().unwrap_or("").replace('\\', "/").contains("mid_run.n")
        }) {
            saw_active = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(saw_active, "监听中途开启后应能补挂到正在运行的外层实例");

    let out = handle.join().expect("执行线程应正常结束");
    assert!(out.is_empty(), "{out}");
    let done: serde_json::Value =
        serde_json::from_str(&run_builtin("运行监听数据")).expect("结束快照 JSON");
    for run in done["runs"].as_array().cloned().unwrap_or_default() {
        if run["running"].as_bool() == Some(false)
            && run["path"].as_str().unwrap_or("").replace('\\', "/").contains("mid_run.n")
        {
            assert_eq!(
                run["vars"].as_array().map(Vec::len),
                Some(0),
                "已结束实例不应保留整份变量快照：{run}"
            );
        }
    }
    nebula::toolkit::monitor::set_enabled(false);
    let _ = std::fs::remove_dir_all(&dir);
}
