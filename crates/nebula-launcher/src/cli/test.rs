//! `test` 子命令：发现 `[测试]` 词条、子进程隔离执行、超时 / 重试 / 并行与覆盖率。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde::Serialize;

use nebula::{dic_list_tests, dic_run_test, NebulaDic};

use super::files::collect_files;
use super::print_help;

const CHILD_RESULT_PREFIX: &str = "NEBULA_TEST_RESULT ";

/// 库内测试文件的程序目录要指回其所属库根（`pkg/` 或 `cloud-pkg/` 的父目录），
/// 否则词库里的 `@/` 与短名库引入会按可执行文件旁的 pkg/ 解析而找不到源码。
fn set_program_dir_for(path: &std::path::Path) {
    if let Some(dir) = nebula::base::paths::program_dir_for_path(path) {
        nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    } else if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("pkg").is_dir() {
            nebula::base::paths::set_program_dir(&cwd.to_string_lossy());
        }
    }
}

#[derive(Clone)]
struct TestJob {
    file: PathBuf,
    display: String,
    name: String,
}

#[derive(Clone, Default)]
struct FileCoverage {
    executable: BTreeSet<i64>,
    hits: BTreeMap<i64, u64>,
}

#[derive(Clone)]
struct ChildOptions {
    timeout_ms: u64,
    retries: u32,
    coverage: bool,
}

#[derive(Clone)]
struct ChildOutcome {
    passed: bool,
    error: String,
    output: String,
    duration_ms: u64,
    timed_out: bool,
    lines: BTreeSet<i64>,
    hits: BTreeMap<i64, u64>,
}

#[derive(Clone, Serialize)]
struct TestRecord {
    file: String,
    name: String,
    passed: bool,
    error: String,
    output: String,
    duration_ms: u64,
    attempts: u32,
    timed_out: bool,
    #[serde(skip)]
    coverage_lines: BTreeSet<i64>,
    #[serde(skip)]
    coverage_hits: BTreeMap<i64, u64>,
}

pub(super) fn cmd_test(args: &[String]) -> Result<i32, String> {
    if args.first().map(|s| s.as_str()) == Some("--run-one") {
        return cmd_test_run_one(&args[1..]);
    }

    let mut filter: Option<String> = None;
    let mut timeout_ms: u64 = 30_000;
    let mut retries: u32 = 0;
    let mut jobs: usize = 1;
    let mut coverage = false;
    let mut lcov: Option<PathBuf> = None;
    let mut min_coverage: Option<f64> = None;
    let mut json = false;
    let mut targets: Vec<PathBuf> = Vec::new();

    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--filter" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| "--filter 缺少参数".to_string())?;
                filter = Some(v.clone());
            }
            "--timeout" | "--timeout-ms" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--timeout 缺少参数".to_string())?;
                timeout_ms = v
                    .parse::<u64>()
                    .map_err(|_| format!("--timeout 需要整数毫秒：{v}"))?;
                if timeout_ms > 3_600_000 {
                    return Err("--timeout 不能超过 3600000 毫秒".to_string());
                }
            }
            "--retries" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--retries 缺少参数".to_string())?;
                retries = v
                    .parse::<u32>()
                    .map_err(|_| format!("--retries 需要整数：{v}"))?;
                if retries > 10 {
                    return Err("--retries 不能超过 10".to_string());
                }
            }
            "--jobs" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| "--jobs 缺少参数".to_string())?;
                jobs = v
                    .parse::<usize>()
                    .map_err(|_| format!("--jobs 需要整数：{v}"))?;
                if !(1..=64).contains(&jobs) {
                    return Err("--jobs 需要在 1 到 64 之间".to_string());
                }
            }
            "--coverage" => coverage = true,
            "--lcov" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| "--lcov 缺少参数".to_string())?;
                lcov = Some(PathBuf::from(v));
                coverage = true;
            }
            "--min-coverage" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--min-coverage 缺少参数".to_string())?;
                let p = v
                    .parse::<f64>()
                    .map_err(|_| format!("--min-coverage 需要百分比：{v}"))?;
                if !(0.0..=100.0).contains(&p) {
                    return Err("--min-coverage 需要在 0 到 100 之间".to_string());
                }
                min_coverage = Some(p);
                coverage = true;
            }
            "--json" => json = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => targets.push(PathBuf::from(s)),
        }
        i += 1;
    }

    if targets.is_empty() {
        return Err("test 至少需要一个文件或目录".to_string());
    }

    let filter_re = match filter.as_deref() {
        Some(s) => Some(regex::Regex::new(s).map_err(|e| format!("无效的 --filter 正则：{e}"))?),
        None => None,
    };

    let mut files = Vec::new();
    for t in &targets {
        // 库根下的 `_测试` 是约定的模块测试目录：直接跑库时优先只收集它，
        // 不重复编译发布用的兄弟词库；没有该目录时仍按原方式递归收集。
        let test_dir = t.join("_测试");
        if t.is_dir() && test_dir.is_dir() {
            collect_files(&test_dir, &mut files)?;
        } else {
            collect_files(t, &mut files)?;
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err("没有找到 .n 或 .wn 文件".to_string());
    }

    nebula::init();
    let mut test_jobs: Vec<TestJob> = Vec::new();
    for path in &files {
        set_program_dir_for(path);
        let display = path.display().to_string();
        let text = path.to_string_lossy().to_string();
        let dic = NebulaDic::from_file_with_tests(&text).map_err(|e| format!("{display}：{e}"))?;
        for name in dic_list_tests(&dic) {
            if let Some(re) = &filter_re {
                if !re.is_match(&name) {
                    continue;
                }
            }
            // 保留原路径交给子进程：Windows 的 canonicalize 会带 `\\?\` 前缀，
            // lib_root_of / `@/` 解析按普通绝对路径比对时会失去库根。
            test_jobs.push(TestJob {
                file: path.clone(),
                display: display.clone(),
                name,
            });
        }
    }
    if test_jobs.is_empty() {
        return Err("没有匹配的 [测试] 词条".to_string());
    }

    let total = test_jobs.len();
    let workers = jobs.min(total);
    let options = Arc::new(ChildOptions {
        timeout_ms,
        retries,
        coverage,
    });
    let jobs = Arc::new(test_jobs);
    let next = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel::<(usize, TestRecord)>();
    let mut handles = Vec::new();
    for _ in 0..workers {
        let jobs = jobs.clone();
        let options = options.clone();
        let next = next.clone();
        let tx = tx.clone();
        handles.push(std::thread::spawn(move || loop {
            let index = next.fetch_add(1, Ordering::SeqCst);
            if index >= jobs.len() {
                break;
            }
            let record = run_test_job(&jobs[index], &options);
            if tx.send((index, record)).is_err() {
                break;
            }
        }));
    }
    drop(tx);

    let mut collected: Vec<Option<TestRecord>> = vec![None; total];
    for _ in 0..total {
        match rx.recv() {
            Ok((index, record)) => collected[index] = Some(record),
            Err(_) => break,
        }
    }
    for handle in handles {
        if handle.join().is_err() {
            return Err("测试工作线程异常退出".to_string());
        }
    }
    if collected.iter().any(|r| r.is_none()) {
        return Err("部分测试没有返回结果".to_string());
    }
    let records: Vec<TestRecord> = collected.into_iter().flatten().collect();
    let mut coverage_by_file: HashMap<String, FileCoverage> = HashMap::new();
    if coverage {
        for rec in &records {
            let entry = coverage_by_file.entry(rec.file.clone()).or_default();
            entry.executable.extend(rec.coverage_lines.iter().copied());
            for (line, count) in &rec.coverage_hits {
                *entry.hits.entry(*line).or_insert(0) += *count;
            }
        }
    }

    let (covered, executable) = coverage_totals(&coverage_by_file);
    let percent = if executable == 0 {
        0.0
    } else {
        covered as f64 * 100.0 / executable as f64
    };

    let failed = records.iter().filter(|r| !r.passed).count();
    let passed = total - failed;

    if let Some(path) = &lcov {
        let text = render_lcov(&coverage_by_file);
        std::fs::write(path, text).map_err(|e| format!("写入 lcov 失败：{e}"))?;
    }

    if json {
        let value = serde_json::json!({
            "tests": records,
            "coverage": {
                "lines_found": executable,
                "lines_hit": covered,
                "percent": percent,
                "files": coverage_by_file.iter().map(|(file, cov)| {
                    let (hit, total) = file_totals(cov);
                    serde_json::json!({
                        "file": file,
                        "lines_found": total,
                        "lines_hit": hit,
                    })
                }).collect::<Vec<_>>(),
            }
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
        );
    } else {
        for rec in &records {
            if rec.passed {
                println!(
                    "ok   {}::{} ({}ms, {} 次)",
                    rec.file, rec.name, rec.duration_ms, rec.attempts
                );
            } else {
                println!("FAIL {}::{}：{}", rec.file, rec.name, rec.error);
                if !rec.output.is_empty() {
                    println!("{}", rec.output);
                }
                if rec.attempts > 1 {
                    println!("（共尝试 {} 次）", rec.attempts);
                }
            }
        }
        println!("测试：{passed} 通过，{failed} 失败（共 {total} 条）");
        if coverage {
            for (file, cov) in &coverage_by_file {
                let (hit, total) = file_totals(cov);
                println!("覆盖率 {file}：{hit}/{total}");
            }
            println!("覆盖率：{covered}/{executable}（{percent:.1}%）");
        }
    }

    let below = min_coverage
        .map(|min| percent + 0.000_1 < min)
        .unwrap_or(false);
    if below {
        let min = min_coverage.unwrap_or(0.0);
        eprintln!("覆盖率 {percent:.1}% 低于要求的 {min:.1}%");
    }
    if failed > 0 || below {
        Ok(1)
    } else {
        Ok(0)
    }
}

fn cmd_test_run_one(args: &[String]) -> Result<i32, String> {
    let file = args
        .first()
        .ok_or_else(|| "--run-one 缺少文件".to_string())?;
    let name = args
        .get(1)
        .ok_or_else(|| "--run-one 缺少测试名".to_string())?;
    let coverage = args.iter().any(|a| a == "--coverage");
    nebula::init();
    set_program_dir_for(std::path::Path::new(file));

    let dic = match NebulaDic::from_file_with_tests(file) {
        Ok(d) => d,
        Err(e) => {
            emit_child_result(
                false,
                &format!("读取词库失败：{e}"),
                "",
                0,
                &BTreeSet::new(),
                &BTreeMap::new(),
            );
            return Ok(0);
        }
    };

    let mut lines = BTreeSet::new();
    if coverage {
        let source = std::fs::read_to_string(file).unwrap_or_default();
        lines = nebula::toolkit::coverage::executable_lines(&dic.data, &source);
        nebula::toolkit::coverage::begin();
    }
    let result = dic_run_test(&dic, name);
    let hits = if coverage {
        nebula::toolkit::coverage::finish()
    } else {
        BTreeMap::new()
    };
    match result {
        Some(outcome) => {
            emit_child_result(
                outcome.passed,
                &outcome.error,
                &outcome.output,
                u64::try_from(outcome.duration_ms).unwrap_or(u64::MAX),
                &lines,
                &hits,
            );
        }
        None => {
            emit_child_result(
                false,
                &format!("未找到 [测试] 词条：{name}"),
                "",
                0,
                &lines,
                &hits,
            );
        }
    }
    Ok(0)
}

fn emit_child_result(
    passed: bool,
    error: &str,
    output: &str,
    duration_ms: u64,
    lines: &BTreeSet<i64>,
    hits: &BTreeMap<i64, u64>,
) {
    let hit_rows: Vec<(i64, u64)> = hits.iter().map(|(k, v)| (*k, *v)).collect();
    let value = serde_json::json!({
        "passed": passed,
        "error": error,
        "output": output,
        "duration_ms": duration_ms,
        "lines": lines,
        "hits": hit_rows,
    });
    match serde_json::to_string(&value) {
        Ok(text) => println!("{CHILD_RESULT_PREFIX}{text}"),
        Err(e) => {
            println!("{CHILD_RESULT_PREFIX}{{\"passed\":false,\"error\":\"编码结果失败：{e}\"}}")
        }
    }
}

fn run_test_job(job: &TestJob, opts: &ChildOptions) -> TestRecord {
    let mut attempts = 0u32;
    let mut last = None;
    for _ in 0..=opts.retries {
        attempts += 1;
        let outcome = run_test_child(job, opts);
        let done = outcome.passed;
        last = Some(outcome);
        if done {
            break;
        }
    }
    let outcome = last.unwrap_or_else(|| ChildOutcome {
        passed: false,
        error: "没有执行测试".to_string(),
        output: String::new(),
        duration_ms: 0,
        timed_out: false,
        lines: BTreeSet::new(),
        hits: BTreeMap::new(),
    });
    TestRecord {
        file: job.display.clone(),
        name: job.name.clone(),
        passed: outcome.passed,
        error: outcome.error,
        output: outcome.output,
        duration_ms: outcome.duration_ms,
        attempts,
        timed_out: outcome.timed_out,
        coverage_lines: outcome.lines,
        coverage_hits: outcome.hits,
    }
}

fn run_test_child(job: &TestJob, opts: &ChildOptions) -> ChildOutcome {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            return failed_outcome(format!("无法定位 nebula：{e}"), false);
        }
    };
    let mut cmd = Command::new(exe);
    cmd.arg("test")
        .arg("--run-one")
        .arg(&job.file)
        .arg(&job.name);
    if opts.coverage {
        cmd.arg("--coverage");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return failed_outcome(format!("启动测试子进程失败：{e}"), false),
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let (err_tx, err_rx) = mpsc::channel::<String>();
    if let Some(mut out) = stdout {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            let _ = out_tx.send(s);
        });
    }
    if let Some(mut err) = stderr {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            let _ = err_tx.send(s);
        });
    }

    let started = Instant::now();
    let mut timed_out = false;
    let mut status_code: Option<i32> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                status_code = status.code();
                break;
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return failed_outcome(format!("等待测试子进程失败：{e}"), false);
            }
        }
        if opts.timeout_ms > 0 && started.elapsed() >= Duration::from_millis(opts.timeout_ms) {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let stdout = out_rx
        .recv_timeout(Duration::from_millis(2_000))
        .unwrap_or_default();
    let stderr = err_rx
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or_default();

    if timed_out {
        let error = if opts.timeout_ms == 0 {
            "测试超时".to_string()
        } else {
            format!("测试超时（{} ms）", opts.timeout_ms)
        };
        return failed_outcome(error, true);
    }

    let Some(line) = stdout
        .lines()
        .rev()
        .find(|l| l.starts_with(CHILD_RESULT_PREFIX))
    else {
        let mut detail = String::new();
        if !stderr.trim().is_empty() {
            detail.push_str(stderr.trim());
            if detail.chars().count() > 2_000 {
                detail = detail.chars().take(2_000).collect();
            }
        }
        let code = status_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "无".to_string());
        let error = if detail.is_empty() {
            format!("子进程未返回结果（退出码 {code}）")
        } else {
            format!("子进程未返回结果（退出码 {code}）：{detail}")
        };
        return failed_outcome(error, false);
    };

    let raw = &line[CHILD_RESULT_PREFIX.len()..];
    let value: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => return failed_outcome(format!("解析测试结果失败：{e}"), false),
    };
    let mut lines = BTreeSet::new();
    if let Some(items) = value.get("lines").and_then(|v| v.as_array()) {
        for item in items {
            if let Some(n) = item.as_i64() {
                lines.insert(n);
            }
        }
    }
    let mut hits = BTreeMap::new();
    if let Some(items) = value.get("hits").and_then(|v| v.as_array()) {
        for item in items {
            let Some(pair) = item.as_array() else {
                continue;
            };
            let (Some(line), Some(count)) = (
                pair.first().and_then(|v| v.as_i64()),
                pair.get(1).and_then(|v| v.as_u64()),
            ) else {
                continue;
            };
            hits.insert(line, count);
        }
    }
    ChildOutcome {
        passed: value
            .get("passed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        error: value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        output: value
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        duration_ms: value
            .get("duration_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        timed_out: false,
        lines,
        hits,
    }
}

fn failed_outcome(error: String, timed_out: bool) -> ChildOutcome {
    ChildOutcome {
        passed: false,
        error,
        output: String::new(),
        duration_ms: 0,
        timed_out,
        lines: BTreeSet::new(),
        hits: BTreeMap::new(),
    }
}

fn file_totals(cov: &FileCoverage) -> (usize, usize) {
    let total = cov.executable.len();
    let hit = cov
        .executable
        .iter()
        .filter(|line| cov.hits.get(line).copied().unwrap_or(0) > 0)
        .count();
    (hit, total)
}

fn coverage_totals(files: &HashMap<String, FileCoverage>) -> (usize, usize) {
    let mut covered = 0usize;
    let mut executable = 0usize;
    for cov in files.values() {
        let (hit, total) = file_totals(cov);
        covered += hit;
        executable += total;
    }
    (covered, executable)
}

fn render_lcov(files: &HashMap<String, FileCoverage>) -> String {
    let mut out = String::new();
    let mut names: Vec<&String> = files.keys().collect();
    names.sort();
    for name in names {
        let cov = &files[name];
        let (hit, _) = file_totals(cov);
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("TN:\nSF:{name}\n"));
        for line in &cov.executable {
            let count = cov.hits.get(line).copied().unwrap_or(0);
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("DA:{line},{count}\n"));
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!("LF:{}\nLH:{hit}\nend_of_record\n", cov.executable.len()),
        );
    }
    out
}
