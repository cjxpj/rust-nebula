use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nebula::{dic_list_tests, dic_run_test, NebulaDic};
use serde::Serialize;

/// Nebula 命令行工具。当前提供：
///   nebula-cli fmt [--check] [--web] <文件或目录>...
///   nebula-cli lint [--json] [--deny CODE[,CODE]] [--max-warnings N] [--web] <文件或目录>...
///   nebula-cli lsp
///   nebula-cli ext-sign <扩展文件> --key <私钥文件> [--force]
///   nebula-cli ext-verify <扩展文件> [--root <库根>]
/// 后续检查等子命令也放在这个入口。
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("nebula: {e}");
            2
        }
    };
    std::process::exit(code);
}

fn run(args: &[String]) -> Result<i32, String> {
    let Some(cmd) = args.first() else {
        print_help();
        return Ok(2);
    };
    match cmd.as_str() {
        "fmt" | "format" => cmd_fmt(&args[1..]),
        "lint" => cmd_lint(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "lsp" => {
            nebula::init();
            nebula::lsp::run_stdio().map(|_| 0)
        }
        "audit" => cmd_audit(&args[1..]),
        "ext-sign" => cmd_ext_sign(&args[1..]),
        "ext-verify" => cmd_ext_verify(&args[1..]),
        "-h" | "--help" | "help" => {
            print_help();
            Ok(0)
        }
        other => Err(format!("未知子命令：{other}（nebula --help 查看用法）")),
    }
}

fn print_help() {
    println!("Nebula 命令行工具");
    println!("用法：nebula-cli fmt [--check] [--web] <文件或目录>...");
    println!("      nebula-cli lint [--json] [--deny CODE[,CODE]] [--max-warnings N] [--web] <文件或目录>...");
    println!("      nebula-cli test [--filter REGEX] [--timeout MS] [--retries N] [--jobs N] [--coverage] [--lcov FILE] [--min-coverage PCT] [--json] <文件或目录>...");
    println!("      nebula-cli lsp");
    println!("      nebula-cli audit verify <日志文件> [--json]");
    println!("      nebula-cli ext-sign <扩展文件> --key <私钥文件> [--force]");
    println!("      nebula-cli ext-verify <扩展文件> [--root <库根>]");
    println!("  --check        只检查，不写回；有文件需要格式化时退出码为 1");
    println!("  --web          把所有文件按网页词库（.wn）处理");
    println!("  --json         lint/test 输出 JSON");
    println!("  --deny CODE    把指定 lint 规则提升为错误（可重复，T3-001,T3-002）");
    println!("  --max-warnings N  lint 警告数超过 N 时退出码为 1");
    println!("  --filter REGEX 只运行名称匹配正则的测试");
    println!("  --timeout MS   单条测试超时，默认 30000，0 表示不限");
    println!("  --retries N    失败后重试次数，默认 0");
    println!("  --jobs N       并行子进程数，默认 1");
    println!("  --coverage     收集主词库行覆盖率");
    println!("  --lcov FILE    写 lcov 覆盖率文件（隐含 --coverage）");
    println!("  --min-coverage PCT  覆盖率低于百分比时退出码为 1");
    println!("  lsp            在标准输入输出上启动语言服务器（LSP）");
    println!("  ext-sign       为 .dll/.so 生成同名 .sig 旁签（需要 np keygen 生成的私钥）");
    println!("  ext-verify     验证扩展旁签；--root 指定库根（默认向上查找 trusted-keys.json）");
    println!("默认处理 .n（词库）与 .wn（网页词库），递归处理目录，跳过 .git/target/vendor。");
}

fn cmd_audit(args: &[String]) -> Result<i32, String> {
    let Some(sub) = args.first() else {
        return Err("用法：nebula-cli audit verify <日志文件> [--json]".to_string());
    };
    if sub != "verify" {
        return Err(format!("未知 audit 子命令：{sub}（可用：verify）"));
    }
    let mut json = false;
    let mut path: Option<PathBuf> = None;
    for a in &args[1..] {
        match a.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => {
                if path.is_some() {
                    return Err("audit verify 只接受一个日志文件".to_string());
                }
                path = Some(PathBuf::from(s));
            }
        }
    }
    let path = path.ok_or_else(|| "缺少日志文件".to_string())?;
    match nebula::audit::verify(&path) {
        Ok(report) => {
            if json {
                println!("{}", report.to_json());
            } else {
                println!(
                    "审计链有效：{} 条记录 / {} 字节 / {} 个文件",
                    report.records, report.bytes, report.files
                );
                if report.truncated {
                    println!("起点：seq={}（历史已轮转，仅校验保留段）", report.first_seq);
                } else {
                    println!("起点：seq=1（完整链）");
                }
                if let (Some(first), Some(last)) = (&report.first_ts, &report.last_ts) {
                    println!("首条：{first}");
                    println!("末条：{last}");
                }
            }
            Ok(0)
        }
        Err(e) => {
            eprintln!("审计链校验失败：{e}");
            Ok(1)
        }
    }
}

#[derive(Default)]
struct FmtOptions {
    check: bool,
    web: bool,
}

fn cmd_fmt(args: &[String]) -> Result<i32, String> {
    let mut opts = FmtOptions::default();
    let mut targets: Vec<PathBuf> = Vec::new();
    for a in args {
        match a.as_str() {
            "--check" => opts.check = true,
            "--web" => opts.web = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => targets.push(PathBuf::from(s)),
        }
    }
    if targets.is_empty() {
        return Err("至少需要一个文件或目录".to_string());
    }

    let mut files = Vec::new();
    for t in &targets {
        collect_files(t, &mut files)?;
    }
    if files.is_empty() {
        return Err("没有找到 .n 或 .wn 文件".to_string());
    }
    files.sort();
    files.dedup();

    let mut changed = 0usize;
    let mut failed = 0usize;
    for path in &files {
        match fmt_one(path, &opts) {
            Ok(true) => changed += 1,
            Ok(false) => {}
            Err(e) => {
                failed += 1;
                eprintln!("{}：{e}", path.display());
            }
        }
    }

    if failed > 0 {
        eprintln!("格式化完成：{changed} 个文件需要修改，{failed} 个失败");
        return Ok(2);
    }
    if opts.check {
        if changed > 0 {
            eprintln!("需要格式化：{changed} 个文件");
            return Ok(1);
        }
        println!("格式检查通过：{} 个文件", files.len());
    } else if changed > 0 {
        println!("已格式化：{changed} 个文件");
    } else {
        println!("无需修改：{} 个文件", files.len());
    }
    Ok(0)
}

#[derive(Default)]
struct LintOptions {
    json: bool,
    web: bool,
    deny: HashSet<String>,
    max_warnings: Option<usize>,
}

fn cmd_lint(args: &[String]) -> Result<i32, String> {
    let mut opts = LintOptions::default();
    let mut targets: Vec<PathBuf> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--json" => opts.json = true,
            "--web" => opts.web = true,
            "--deny" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--deny 需要一个规则编号".to_string());
                };
                add_deny(value, &mut opts.deny)?;
            }
            "--max-warnings" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--max-warnings 需要一个整数".to_string());
                };
                opts.max_warnings = Some(parse_max_warnings(value)?);
            }
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            s if s.starts_with("--deny=") => {
                add_deny(&s["--deny=".len()..], &mut opts.deny)?;
            }
            s if s.starts_with("--max-warnings=") => {
                opts.max_warnings = Some(parse_max_warnings(&s["--max-warnings=".len()..])?);
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => targets.push(PathBuf::from(s)),
        }
        i += 1;
    }
    if targets.is_empty() {
        return Err("至少需要一个文件或目录".to_string());
    }

    let mut files = Vec::new();
    for target in &targets {
        collect_files(target, &mut files)?;
    }
    if files.is_empty() {
        return Err("没有找到 .n 或 .wn 文件".to_string());
    }
    files.sort();
    files.dedup();

    let mut total = 0usize;
    let mut warnings = 0usize;
    let mut errors = 0usize;
    let mut failed = 0usize;
    let mut json_items: Vec<serde_json::Value> = Vec::new();
    for path in &files {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("{}：读取失败：{e}", path.display());
                failed += 1;
                continue;
            }
        };
        let mut findings = nebula::lint::lint_text(&text, opts.web);
        for finding in &mut findings {
            if opts.deny.contains(finding.code) {
                finding.severity = nebula::lint::Severity::Error;
            }
            match finding.severity {
                nebula::lint::Severity::Error => errors += 1,
                nebula::lint::Severity::Warning => warnings += 1,
            }
            total += 1;
            if opts.json {
                json_items.push(serde_json::json!({
                    "file": path.display().to_string(),
                    "line": finding.line,
                    "column": finding.column,
                    "code": finding.code,
                    "severity": finding.severity.as_str(),
                    "message": finding.message,
                    "help": nebula::lint::rule(finding.code).map(|r| r.help).unwrap_or(""),
                    "snippet": finding.snippet,
                }));
            } else {
                println!(
                    "{}:{}:{}: {}[{}]: {}",
                    path.display(),
                    finding.line,
                    finding.column,
                    finding.severity.as_str(),
                    finding.code,
                    finding.message
                );
                if !finding.snippet.is_empty() {
                    println!("    {}", finding.snippet);
                }
                if let Some(rule) = nebula::lint::rule(finding.code) {
                    println!("    帮助：{}", rule.help);
                }
            }
        }
    }

    if opts.json {
        let rendered = serde_json::to_string_pretty(&json_items)
            .map_err(|e| format!("生成 JSON 失败：{e}"))?;
        println!("{rendered}");
    } else if total == 0 && failed == 0 {
        println!("检查通过：{} 个文件", files.len());
    } else {
        eprintln!(
            "检查完成：{} 个文件，{} 个错误，{} 个警告",
            files.len(),
            errors,
            warnings
        );
    }

    if failed > 0 {
        return Ok(2);
    }
    if errors > 0 {
        return Ok(1);
    }
    if let Some(limit) = opts.max_warnings {
        if warnings > limit {
            return Ok(1);
        }
    }
    Ok(0)
}

fn add_deny(raw: &str, set: &mut HashSet<String>) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("--deny 需要一个规则编号".to_string());
    }
    for part in raw.split(',') {
        let code = part.trim().to_ascii_uppercase();
        if code == "ALL" {
            for rule in nebula::lint::RULES {
                set.insert(rule.code.to_string());
            }
        } else if nebula::lint::rule(&code).is_some() {
            set.insert(code);
        } else {
            return Err(format!("未知 lint 规则：{code}"));
        }
    }
    Ok(())
}

fn parse_max_warnings(raw: &str) -> Result<usize, String> {
    raw.trim()
        .parse::<usize>()
        .map_err(|_| format!("--max-warnings 需要非负整数，收到：{raw}"))
}

fn fmt_one(path: &Path, opts: &FmtOptions) -> Result<bool, String> {
    let is_web = opts.web
        || path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("wn"))
            .unwrap_or(false);
    let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let formatted = if is_web {
        nebula::format::format_web_dic(&text)
    } else {
        nebula::format::format_dic(&text)
    };
    let changed = formatted.as_bytes() != raw.as_slice();
    if !changed {
        return Ok(false);
    }
    if opts.check {
        println!("需要格式化：{}", path.display());
        return Ok(true);
    }
    std::fs::write(path, formatted.as_bytes()).map_err(|e| format!("写入失败：{e}"))?;
    println!("已格式化：{}", path.display());
    Ok(true)
}

fn collect_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}：{e}", path.display()))?;
    if meta.is_file() {
        if is_supported(path) {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    if !meta.is_dir() {
        return Ok(());
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if matches!(name, ".git" | "target" | "vendor") || name.starts_with("target-") {
        return Ok(());
    }
    let rd = std::fs::read_dir(path).map_err(|e| format!("{}：{e}", path.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("{}：{e}", path.display()))?;
        collect_files(&entry.path(), out)?;
    }
    Ok(())
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("n") || e.eq_ignore_ascii_case("wn"))
        .unwrap_or(false)
}

const CHILD_RESULT_PREFIX: &str = "NEBULA_TEST_RESULT ";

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

fn cmd_test(args: &[String]) -> Result<i32, String> {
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
        collect_files(t, &mut files)?;
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err("没有找到 .n 或 .wn 文件".to_string());
    }

    nebula::init();
    let mut test_jobs: Vec<TestJob> = Vec::new();
    for path in &files {
        let display = path.display().to_string();
        let text = path.to_string_lossy().to_string();
        let dic = NebulaDic::from_file_with_tests(&text).map_err(|e| format!("{display}：{e}"))?;
        for name in dic_list_tests(&dic) {
            if let Some(re) = &filter_re {
                if !re.is_match(&name) {
                    continue;
                }
            }
            let file = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            test_jobs.push(TestJob {
                file,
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
        lines = nebula::coverage::executable_lines(&dic.data, &source);
        nebula::coverage::begin();
    }
    let result = dic_run_test(&dic, name);
    let hits = if coverage {
        nebula::coverage::finish()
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
            return failed_outcome(format!("无法定位 nebula-cli：{e}"), false);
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

fn cmd_ext_sign(args: &[String]) -> Result<i32, String> {
    let mut key: Option<String> = None;
    let mut target: Option<String> = None;
    let mut force = false;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--force" => force = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            "--key" => {
                i += 1;
                key = Some(
                    args.get(i)
                        .ok_or_else(|| "--key 缺少参数".to_string())?
                        .clone(),
                );
            }
            s if s.starts_with("--key=") => {
                key = Some(s["--key=".len()..].to_string());
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => {
                if target.is_some() {
                    return Err("ext-sign 只接受一个扩展文件".to_string());
                }
                target = Some(s.to_string());
            }
        }
        i += 1;
    }
    let target = target.ok_or_else(|| "ext-sign 需要扩展文件路径".to_string())?;
    let key = key.ok_or_else(|| "ext-sign 需要 --key <私钥文件>".to_string())?;
    let path = Path::new(&target);
    let key = nebula::extsign::KeyPair::load(Path::new(&key), true)?;
    let sig = nebula::extsign::sign_file(path, &key)?;
    let sig_path = nebula::extsign::write_signature(path, &sig, force)?;
    println!("已签名：{}", sig_path.display());
    println!("发布者：{}", sig.publisher);
    println!("key_id：{}", sig.key_id);
    println!("内容哈希：{}", sig.sha256);
    Ok(0)
}

fn cmd_ext_verify(args: &[String]) -> Result<i32, String> {
    let mut root: Option<String> = None;
    let mut target: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            "--root" => {
                i += 1;
                root = Some(
                    args.get(i)
                        .ok_or_else(|| "--root 缺少参数".to_string())?
                        .clone(),
                );
            }
            s if s.starts_with("--root=") => {
                root = Some(s["--root=".len()..].to_string());
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => {
                if target.is_some() {
                    return Err("ext-verify 只接受一个扩展文件".to_string());
                }
                target = Some(s.to_string());
            }
        }
        i += 1;
    }
    let target = target.ok_or_else(|| "ext-verify 需要扩展文件路径".to_string())?;
    let path = Path::new(&target);
    let trust = if let Some(root) = root {
        nebula::extsign::TrustStore::load(Path::new(&root))?
    } else {
        let parent = path
            .parent()
            .ok_or_else(|| "无法确定扩展所在目录".to_string())?;
        // 扩展通常位于 <库目录>/扩展/；信任根从库目录的上一级开始找，
        // 不能把安装包自带的 trusted-keys.json 当作信任根。
        let lib_root = if parent
            .file_name()
            .is_some_and(|n| n == nebula::layout::EXT_DIR_NAME)
        {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        let file = nebula::extsign::trust_file_for(lib_root);
        nebula::extsign::TrustStore::load_file(&file)?
    };
    let verified = nebula::extsign::verify_file(path, &trust, None)?;
    if verified.unsigned {
        println!("未签名（已显式允许）");
    } else {
        println!("签名有效");
        println!("发布者：{}", verified.publisher);
        println!("key_id：{}", verified.key_id);
        println!("内容哈希：{}", verified.sha256);
    }
    Ok(0)
}
