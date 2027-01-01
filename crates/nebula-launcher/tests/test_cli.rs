use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_test_cli_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_nebula-launcher")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(bin()).arg("test").args(args).output().unwrap()
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text.as_bytes()).unwrap();
}

#[test]
fn passes_and_reports_coverage_json() {
    let dir = temp_dir("json");
    let path = dir.join("ok.n");
    write(
        &path,
        "\n[测试]甲\n结果:$计算 1 + 1$\n\n[测试]乙\n结果:$计算 2 + 2$\n",
    );

    let out = run(&["--json", "--coverage", path.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let tests = value["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    assert!(tests.iter().all(|t| t["passed"] == true));
    assert_eq!(value["coverage"]["lines_found"], 2);
    assert_eq!(value["coverage"]["lines_hit"], 2);
    assert_eq!(value["coverage"]["percent"], 100.0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn filters_and_retries_failures() {
    let dir = temp_dir("filter");
    let path = dir.join("mixed.n");
    write(
        &path,
        "\n[测试]通过\n结果:$计算 1 + 1$\n\n[测试]失败\n$报错 期望「2」，实际「1」$\n",
    );

    let filtered = run(&["--filter", "通过", path.to_str().unwrap()]);
    assert_eq!(filtered.status.code(), Some(0));
    let text = String::from_utf8_lossy(&filtered.stdout);
    assert!(text.contains("通过"), "{text}");
    assert!(!text.contains("FAIL"), "{text}");
    assert!(text.contains("共 1 条"), "{text}");

    let retried = run(&["--filter", "失败", "--retries", "2", path.to_str().unwrap()]);
    assert_eq!(retried.status.code(), Some(1));
    let text = String::from_utf8_lossy(&retried.stdout);
    assert!(text.contains("FAIL"), "{text}");
    assert!(text.contains("共尝试 3 次"), "{text}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn timeout_kills_the_test_process() {
    let dir = temp_dir("timeout");
    let path = dir.join("slow.n");
    write(&path, "\n[测试]慢\n$延迟 5000$\n");

    let out = run(&["--json", "--timeout", "100", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["tests"][0]["timed_out"], true);
    assert!(value["tests"][0]["error"]
        .as_str()
        .unwrap_or_default()
        .contains("测试超时"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn writes_lcov_and_enforces_min_coverage() {
    let dir = temp_dir("lcov");
    let path = dir.join("cover.n");
    write(&path, "\n[测试]甲\n结果:$计算 1 + 1$\n结果:$计算 2 + 2$\n");
    let lcov = dir.join("coverage.info");

    let out = run(&[
        "--coverage",
        "--lcov",
        lcov.to_str().unwrap(),
        "--min-coverage",
        "100",
        path.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = std::fs::read_to_string(&lcov).unwrap();
    assert!(data.contains("TN:"), "{data}");
    assert!(data.contains("LF:2"), "{data}");
    assert!(data.contains("LH:2"), "{data}");
    assert!(data.contains("DA:3,1"), "{data}");

    let missing = run(&["--json", dir.join("missing.n").to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(2));

    let _ = std::fs::remove_dir_all(&dir);
}
