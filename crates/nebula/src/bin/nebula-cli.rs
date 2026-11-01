use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nebula::{dic_list_tests, dic_run_test, NebulaDic};
use serde::Serialize;

/// 可选的内存统计分配器：默认只多一次原子读，开启 MEM_TRACK_ALLOCS 后才记账。
#[global_allocator]
static GLOBAL: nebula::memtrack::TrackingAllocator = nebula::memtrack::TrackingAllocator;

/// Nebula 命令行工具。当前提供：
///   nebula-cli fmt [--check] [--web] <文件或目录>...
///   nebula-cli lint [--json] [--deny CODE[,CODE]] [--max-warnings N] [--web] <文件或目录>...
///   nebula-cli doc [--check] [--json] [路径...]
///   nebula-cli doc --index [--json] [路径...]
///   nebula-cli lsp
///   nebula-cli dap --stdio
///   nebula-cli ext-sign <扩展文件> --key <私钥文件> [--include <依赖文件>]... [--force]
///   nebula-cli ext-verify <扩展文件> [--root <库根>]
///   nebula-cli repl [--history <文件>] [--no-history] [--sandbox]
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
        "doc" => cmd_doc(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "lsp" => {
            nebula::init();
            nebula::lsp::run_stdio().map(|_| 0)
        }
        "dap" => cmd_dap(&args[1..]),
        "audit" => cmd_audit(&args[1..]),
        "ext-sign" => cmd_ext_sign(&args[1..]),
        "ext-verify" => cmd_ext_verify(&args[1..]),
        "types" | "ts-type" => cmd_types(&args[1..]),
        "repl" => cmd_repl(&args[1..]),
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
    println!("      nebula-cli doc [--check] [--json] [路径...]");
    println!("      nebula-cli doc --index [--json] [路径...]");
    println!("      nebula-cli test [--filter REGEX] [--timeout MS] [--retries N] [--jobs N] [--coverage] [--lcov FILE] [--min-coverage PCT] [--json] <文件或目录>...");
    println!("      nebula-cli lsp");
    println!("      nebula-cli dap --stdio");
    println!("      nebula-cli audit verify <日志文件> [--json]");
    println!(
        "      nebula-cli ext-sign <扩展文件> --key <私钥文件> [--include <依赖文件>]... [--force]"
    );
    println!("      nebula-cli ext-verify <扩展文件> [--root <库根>]");
    println!("      nebula-cli types [--name 名称] '<类型表达式>'");
    println!("      nebula-cli repl [--history <文件>] [--no-history] [--sandbox]");
    println!("  --check        只检查，不写回（fmt）；doc 下发现漂移时退出码为 1");
    println!("  --web          把所有文件按网页词库（.wn）处理");
    println!("  --json         lint/test/doc 输出 JSON");
    println!("  --index        doc：输出函数名到文档文件/标题的映射");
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
    println!("  dap --stdio    在标准输入输出上启动调试适配器（DAP），供编辑器调试词库");
    println!("  ext-sign       为 .dll/.so 生成同名 .sig 旁签（需要 np keygen 生成的私钥）；");
    println!(
        "                 --include 把旁加载依赖写进 v2 签名的 files（可重复，需与主文件同目录）"
    );
    println!("  ext-verify     验证扩展旁签；--root 指定库根（默认向上查找 trusted-keys.json）");
    println!("  types          把 Nebula 类型表达式转成 TypeScript 类型，--name 生成 export type");
    println!("  repl           交互式执行 Nebula 代码：空行执行整段输入，:help 查看命令");
    println!("默认处理 .n（词库）与 .wn（网页词库），递归处理目录，跳过 .git/target/vendor。");
}

/// DAP 调试适配器：MVP 只支持标准输入输出，不监听端口、不做鉴权。
fn cmd_dap(args: &[String]) -> Result<i32, String> {
    let mut stdio = false;
    for arg in args {
        match arg.as_str() {
            "--stdio" => stdio = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            other => return Err(format!("dap 只支持 --stdio，未知参数：{other}")),
        }
    }
    if !stdio {
        return Err("用法：nebula-cli dap --stdio".to_string());
    }
    nebula::init();
    nebula::dap::run_stdio().map(|_| 0)
}

/// 把 Nebula 类型表达式转成 TypeScript，供面板前端与接口文档直接复用。
fn cmd_types(args: &[String]) -> Result<i32, String> {
    let mut name: Option<String> = None;
    let mut exprs: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            "--name" => {
                i += 1;
                let Some(n) = args.get(i) else {
                    return Err("--name 缺少名称".to_string());
                };
                name = Some(n.clone());
            }
            other => exprs.push(other),
        }
        i += 1;
    }
    if exprs.is_empty() {
        return Err("用法：nebula-cli types [--name 名称] '<类型表达式>'".to_string());
    }
    if let Some(n) = name {
        if exprs.len() != 1 {
            return Err("--name 只能配合一个类型表达式".to_string());
        }
        let ty = nebula::types::parse_type(exprs[0])?;
        println!("export type {n} = {};", ts_type(&ty));
        return Ok(0);
    }
    for raw in exprs {
        let ty = nebula::types::parse_type(raw)?;
        println!("{}", ts_type(&ty));
    }
    Ok(0)
}

/// Nebula 类型 → TypeScript 类型表达式。
fn ts_type(ty: &nebula::types::Type) -> String {
    use nebula::types::Type;
    match ty {
        Type::Any | Type::Json => "any".to_string(),
        Type::Text | Type::Bytes => "string".to_string(),
        Type::Int | Type::Float | Type::Time => "number".to_string(),
        Type::Decimal => "string".to_string(),
        Type::Bool => "boolean".to_string(),
        Type::Null => "null".to_string(),
        Type::List(t) => format!("Array<{}>", ts_type(t)),
        Type::Map(_, v) => format!("Record<string, {}>", ts_type(v)),
        Type::Record(fields) => {
            let body = fields
                .iter()
                .map(|(n, t)| format!("{}: {};", ts_key(n), ts_type(t)))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{{ {body} }}")
        }
        Type::Tuple(ts) => format!(
            "[{}]",
            ts.iter().map(ts_type).collect::<Vec<_>>().join(", ")
        ),
        Type::Optional(t) => format!("{} | null", ts_type(t)),
        Type::Union(ts) => ts.iter().map(ts_type).collect::<Vec<_>>().join(" | "),
        Type::Enum => "{ 枚举: string; 变体: string }".to_string(),
        // 泛型变量在 CLI 的单类型表达式里没有绑定上下文，按 any 导出。
        Type::Var(_) => "any".to_string(),
    }
}

/// 合法 TS 标识符原样输出，其余字段名按字符串字面量转义。
fn ts_key(name: &str) -> String {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$');
    let rest_ok = name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if first_ok && rest_ok {
        name.to_string()
    } else {
        format!("{:?}", name)
    }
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

fn cmd_doc(args: &[String]) -> Result<i32, String> {
    let mut check = false;
    let mut json = false;
    let mut index = false;
    let mut targets: Vec<PathBuf> = Vec::new();
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--json" => json = true,
            "--index" => index = true,
            "-h" | "--help" => {
                print_doc_help();
                return Ok(0);
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => targets.push(PathBuf::from(s)),
        }
    }
    if check && index {
        return Err("--check 与 --index 不能同时使用".to_string());
    }

    let report = nebula::doccheck::scan(&targets)?;
    if index {
        if json {
            let rendered = serde_json::to_string_pretty(&report.index_json())
                .map_err(|e| format!("生成 JSON 失败：{e}"))?;
            println!("{rendered}");
        } else {
            print!("{}", report.index_text());
        }
        return Ok(0);
    }

    if json {
        let rendered = serde_json::to_string_pretty(&report.to_json())
            .map_err(|e| format!("生成 JSON 失败：{e}"))?;
        println!("{rendered}");
    } else {
        print!("{}", report.text());
    }
    if check && report.has_drift() {
        Ok(1)
    } else {
        Ok(0)
    }
}

fn print_doc_help() {
    println!("用法：nebula-cli doc [--check] [--json] [路径...]");
    println!("      nebula-cli doc --index [--json] [路径...]");
    println!("  不带 --check 只报告，退出码 0；--check 发现漂移退出 1；IO/参数错误退出 2。");
    println!("  路径默认 docs/1-内置函数（目录只扫描直接子文件里的 .md）。");
    println!("  --index  输出函数名到文档文件/标题的映射，而不是漂移报告。");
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
    let mut includes: Vec<PathBuf> = Vec::new();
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
            "--include" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| "--include 缺少参数".to_string())?;
                includes.push(PathBuf::from(p));
            }
            s if s.starts_with("--include=") => {
                let p = &s["--include=".len()..];
                if p.is_empty() {
                    return Err("--include 缺少参数".to_string());
                }
                includes.push(PathBuf::from(p));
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
    // 只给主文件时保持 v1（兼容旧旁签）；给了 --include 才生成覆盖依赖列表的 v2。
    let sig = if includes.is_empty() {
        nebula::extsign::sign_file(path, &key)?
    } else {
        nebula::extsign::sign_files(path, &includes, &key)?
    };
    let sig_path = nebula::extsign::write_signature(path, &sig, force)?;
    println!("已签名：{}", sig_path.display());
    if sig.version() == 2 {
        println!(
            "格式：{}（含 {} 个文件）",
            nebula::extsign::SIG_FORMAT_V2,
            sig.files.len()
        );
    } else {
        println!("格式：{}", nebula::extsign::SIG_FORMAT);
    }
    println!("发布者：{}", sig.publisher);
    println!("key_id：{}", sig.key_id);
    println!("内容哈希：{}", sig.sha256);
    for f in &sig.files {
        println!("文件：{} {}", f.path, f.sha256);
    }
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
        if !verified.files.is_empty() {
            println!(
                "格式：{}（含 {} 个文件）",
                nebula::extsign::SIG_FORMAT_V2,
                verified.files.len()
            );
            for f in &verified.files {
                println!("文件：{} {}", f.path, f.sha256);
            }
        } else {
            println!("格式：{}", nebula::extsign::SIG_FORMAT);
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// repl：交互式执行
//
// 取舍：每次执行都用「累积定义 + 本次语句」重新编译一份词库，语句只执行一次，
// 变量放在同一个持久 P（Val）上，因此定义、赋值都能跨执行保留，也不会重放历史输出。
// 代价：每次执行都要重新编译累积的定义（定义通常只有几十行，编译在毫秒级），
// 且 :load 进来的定义是源码内联，库归属/相对路径按 REPL 当前工作目录处理。
// ---------------------------------------------------------------------------

/// REPL 虚拟词库路径前缀；后缀是词库代数（定义每变一次 +1，避免命中旧的初始化快照）。
const REPL_PATH_PREFIX: &str = "<repl#";
/// 历史文件默认文件名（位于应用私有目录下）。
const REPL_HISTORY_FILE: &str = "repl-history.txt";
/// 历史文件最多保留的行数。
const REPL_HISTORY_MAX: usize = 1000;

fn cmd_repl(args: &[String]) -> Result<i32, String> {
    let mut history: Option<PathBuf> = None;
    let mut enabled_history = true;
    let mut sandbox = false;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" => {
                print_repl_help();
                return Ok(0);
            }
            "--no-history" => enabled_history = false,
            "--sandbox" => sandbox = true,
            "--history" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| "--history 缺少参数".to_string())?;
                history = Some(PathBuf::from(p));
            }
            s if s.starts_with("--history=") => {
                let p = &s["--history=".len()..];
                if p.is_empty() {
                    return Err("--history 缺少参数".to_string());
                }
                history = Some(PathBuf::from(p));
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => return Err(format!("repl 不接受位置参数：{s}（用 :load 载入文件）")),
        }
        i += 1;
    }
    if sandbox {
        enable_repl_sandbox();
    }
    nebula::init();
    let history = if enabled_history {
        Some(history.unwrap_or_else(default_repl_history))
    } else {
        None
    };
    ReplSession::new(history).run()
}

/// 与 Engine 一致的默认沙箱：默认拒绝内网/回环地址，白名单来自 settings.rs。
fn enable_repl_sandbox() {
    let mut sb = nebula::sandbox::Sandbox::default();
    sb.enable();
    for p in nebula::settings::ALLOW_PATHS.iter().map(|p| p.trim()) {
        if !p.is_empty() {
            sb.allow_paths.push(p.to_string());
        }
    }
    for h in nebula::settings::ALLOW_NET.iter().map(|h| h.trim()) {
        if !h.is_empty() {
            sb.allow_net.push(h.to_string());
        }
    }
    nebula::sandbox::set_sandbox(sb);
}

/// 默认历史文件：应用数据目录下的私有目录（settings::REPL_HISTORY 可覆盖）。
fn default_repl_history() -> PathBuf {
    if let Some(p) = nebula::settings::REPL_HISTORY {
        let p = p.trim();
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    nebula::layout::app_dir_path()
        .join(nebula::layout::private_dir_name())
        .join(REPL_HISTORY_FILE)
}

fn print_repl_help() {
    println!("Nebula 交互式执行（REPL）");
    println!("用法：nebula-cli repl [--history <文件>] [--no-history] [--sandbox]");
    println!("  --history <文件>  历史文件路径（默认：应用私有目录下的 {REPL_HISTORY_FILE}）");
    println!("  --no-history      不记录历史；历史是纯文本，含敏感信息时请关闭");
    println!("  --sandbox         启用运行时沙箱（默认只拒绝内网/回环地址，白名单见 settings.rs）");
    println!("输入规则：");
    println!("  空行执行已输入的整段代码；Ctrl-D 结束输入（缓冲非空时先执行）。");
    println!("  单行纯算术（如 2+2）按内联表达式 [2+2] 求值并打印结果；变量请写 [%a%+1]。");
    println!("  以词条头（[f]、[函数]、[公开函数] ...）开头的整段输入按定义载入会话。");
    println!("命令（缓冲为空时以 : 开头）：");
    println!("  :load <文件>  读取 UTF-8 的 .n 文件：定义文件并入会话，脚本直接执行");
    println!("  :time         显示上一次执行的耗时（毫秒）");
    println!("  :clear        清空累积的定义与变量");
    println!("  :help         显示本帮助");
    println!("  :quit         退出（:q 亦可）");
}

enum ReplStep {
    Continue,
    Exit,
}

struct ReplSession {
    /// 累积的词条定义片段：每次执行都拼到正文前面重新编译。
    defs: Vec<String>,
    /// 跨执行持久化的变量表：同一个 P 交给每次执行，赋值与函数变量都留在会话里。
    vars: Arc<nebula::value::Val>,
    /// 词库代数：定义变化时 +1，拼进虚拟路径以绕开初始化快照缓存。
    build: u64,
    /// 执行序号：每次执行生成新的合成触发词。
    seq: u64,
    /// 上一次执行的耗时（毫秒）。
    last_ms: Option<f64>,
    /// 当前定义集合下 初始化/头部 的输出前缀：执行语句时剥掉，避免重复打印。
    init_prefix: String,
    /// 历史文件（None 表示不记录）。
    history: Option<PathBuf>,
    /// 历史中的行（含启动时读到的旧行）。
    history_lines: Vec<String>,
    /// 标准输入是终端时打印提示符与欢迎语。
    interactive: bool,
}

impl ReplSession {
    fn new(history: Option<PathBuf>) -> ReplSession {
        let history_lines = match &history {
            Some(path) => read_history_lines(path),
            None => Vec::new(),
        };
        ReplSession {
            defs: Vec::new(),
            vars: nebula::value::Val::arc(),
            build: 0,
            seq: 0,
            last_ms: None,
            init_prefix: String::new(),
            history,
            history_lines,
            interactive: std::io::stdin().is_terminal(),
        }
    }

    fn dic_path(&self) -> String {
        format!("{}{}>", REPL_PATH_PREFIX, self.build)
    }

    /// 定义前缀：开头固定留一个空行，避免整段被当成「头部」脚本。
    fn defs_text(&self) -> String {
        let mut text = String::from("\n");
        for def in &self.defs {
            text.push_str(def);
            if !def.ends_with('\n') {
                text.push('\n');
            }
        }
        if !self.defs.is_empty() {
            text.push('\n');
        }
        text
    }

    /// 拼出完整源码；返回正文首行的 1-based 行号。
    fn build_source(&self, trigger: &str, body: &str) -> (String, usize) {
        let mut source = self.defs_text();
        let prefix_lines = source.matches('\n').count();
        source.push_str(trigger);
        source.push('\n');
        source.push_str(body);
        if !body.is_empty() && !body.ends_with('\n') {
            source.push('\n');
        }
        (source, prefix_lines + 2)
    }

    fn next_trigger(&mut self) -> String {
        self.seq += 1;
        format!("__repl_{}__", self.seq)
    }

    /// 编译诊断：行号相对本次输入的起点；语句只报错误，定义再报警告。
    fn report(&self, d: &NebulaDic, from_line: usize, warnings: bool) {
        for w in d.data.warnings.iter() {
            let line = w.line.max(1) as usize;
            if line < from_line {
                continue;
            }
            let rel = line - from_line + 1;
            if w.level == "error" {
                eprintln!("错误 {}（第{rel}行）：{}", w.code, w.text);
            } else if warnings {
                eprintln!("警告 {}（第{rel}行）：{}", w.code, w.text);
            }
        }
    }

    /// 载入定义：重建词库并跑一次空正文，把 初始化/头部 的输出记作前缀。
    fn add_definition(&mut self, source: &str) {
        let before = self.defs_text().matches('\n').count();
        self.defs.push(source.to_string());
        self.build += 1;
        let trigger = self.next_trigger();
        let (text, _) = self.build_source(&trigger, "");
        let d = NebulaDic::from_text(&self.dic_path(), &text);
        self.report(&d, before + 1, true);
        let warm = nebula::runner::dic_run_with_p(&d, &trigger, self.vars.clone());
        self.init_prefix = warm;
    }

    /// 执行一段正文（语句），返回剥掉初始化前缀后的输出。
    fn exec_body(&mut self, path: &str, body: &str) -> String {
        let trigger = self.next_trigger();
        let (source, first_line) = self.build_source(&trigger, body);
        let d = NebulaDic::from_text(path, &source);
        self.report(&d, first_line, false);
        let start = Instant::now();
        let raw = nebula::runner::dic_run_with_p(&d, &trigger, self.vars.clone());
        self.last_ms = Some(start.elapsed().as_secs_f64() * 1000.0);
        if self.init_prefix.is_empty() {
            return raw;
        }
        raw.strip_prefix(self.init_prefix.as_str())
            .map(str::to_string)
            .unwrap_or(raw)
    }

    /// 提交一段输入：定义并入会话，其余按语句执行一次。
    fn submit(&mut self, text: &str, origin: Option<&Path>) {
        let source = normalize_source(text);
        if source.trim().is_empty() {
            return;
        }
        if is_definition_source(&source) {
            self.add_definition(&source);
            let lines = source.lines().count();
            match origin {
                Some(p) => println!(
                    "已载入定义：{}（{lines} 行，会话累计 {} 个片段）",
                    p.display(),
                    self.defs.len()
                ),
                None => println!(
                    "已登记定义（{lines} 行，会话累计 {} 个片段）",
                    self.defs.len()
                ),
            }
            return;
        }
        let body = rewrite_inline_expr(&source);
        let path = match origin {
            Some(p) => p.display().to_string(),
            None => self.dic_path(),
        };
        let out = self.exec_body(&path, &body);
        emit(&out);
    }

    fn command(&mut self, text: &str) -> ReplStep {
        let (name, rest) = match text.split_once(char::is_whitespace) {
            Some((n, r)) => (n, r.trim()),
            None => (text, ""),
        };
        match name {
            ":help" | ":h" | ":?" => print_repl_help(),
            ":quit" | ":q" | ":exit" => return ReplStep::Exit,
            ":clear" => {
                self.defs.clear();
                self.vars = nebula::value::Val::arc();
                self.build += 1;
                self.init_prefix.clear();
                self.last_ms = None;
                println!("已清空会话：累积定义与变量都已丢弃");
            }
            ":time" => match self.last_ms {
                Some(ms) => println!("上次执行耗时：{ms:.3} ms"),
                None => println!("尚无执行记录"),
            },
            ":load" => {
                if rest.is_empty() {
                    eprintln!(":load 需要一个文件路径（用法：:load <文件>）");
                } else {
                    self.load(Path::new(rest));
                }
            }
            other => eprintln!("未知命令：{other}（:help 查看可用命令）"),
        }
        ReplStep::Continue
    }

    fn load(&mut self, path: &Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                eprintln!(":load 读取失败：{}：{e}", path.display());
                return;
            }
        };
        self.submit(&text, Some(path));
    }

    /// 历史只记源码行：空行与 : 命令不入档。
    fn record_history(&mut self, source: &str) {
        if self.history.is_none() {
            return;
        }
        let mut changed = false;
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(':') {
                continue;
            }
            self.history_lines.push(line.to_string());
            changed = true;
        }
        if !changed {
            return;
        }
        if self.history_lines.len() > REPL_HISTORY_MAX {
            let drop = self.history_lines.len() - REPL_HISTORY_MAX;
            self.history_lines.drain(0..drop);
        }
        self.flush_history();
    }

    /// 纯文本历史，整体原子重写（最多 REPL_HISTORY_MAX 行）。
    fn flush_history(&self) {
        let Some(path) = &self.history else {
            return;
        };
        let mut text = String::new();
        for line in &self.history_lines {
            text.push_str(line);
            text.push('\n');
        }
        if let Err(e) = nebula::atomic_fs::write_atomic(path, text.as_bytes()) {
            eprintln!("历史写入失败：{}：{e}", path.display());
        }
    }

    fn run(mut self) -> Result<i32, String> {
        if self.interactive {
            println!("Nebula REPL（空行执行整段输入；:help 查看命令，:quit 或 Ctrl-D 退出）");
        }
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        let mut buffer: Vec<String> = Vec::new();
        loop {
            if self.interactive {
                let prompt = if buffer.is_empty() {
                    "nebula> "
                } else {
                    "     ..> "
                };
                print!("{prompt}");
                let _ = std::io::stdout().flush();
            }
            let mut line = String::new();
            let read = reader
                .read_line(&mut line)
                .map_err(|e| format!("读取标准输入失败：{e}"))?;
            if read == 0 {
                break;
            }
            let text = line.trim_end_matches(['\r', '\n']).to_string();
            if text.trim().is_empty() {
                if !buffer.is_empty() {
                    let source = buffer.join("\n");
                    buffer.clear();
                    self.record_history(&source);
                    self.submit(&source, None);
                }
                continue;
            }
            if buffer.is_empty() && text.starts_with(':') {
                if let ReplStep::Exit = self.command(&text) {
                    self.flush_history();
                    return Ok(0);
                }
                continue;
            }
            buffer.push(text);
        }
        if !buffer.is_empty() {
            let source = buffer.join("\n");
            self.record_history(&source);
            self.submit(&source, None);
        }
        self.flush_history();
        Ok(0)
    }
}

fn read_history_lines(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.len() > REPL_HISTORY_MAX {
        let drop = lines.len() - REPL_HISTORY_MAX;
        lines.drain(0..drop);
    }
    lines
}

fn emit(text: &str) {
    if text.is_empty() {
        return;
    }
    print!("{text}");
    if !text.ends_with('\n') {
        println!();
    }
    let _ = std::io::stdout().flush();
}

/// 统一换行（CRLF → LF）、去掉 BOM 与行尾空白。
fn normalize_source(text: &str) -> String {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = unified.strip_prefix('\u{feff}').unwrap_or(&unified);
    stripped.trim_end().to_string()
}

/// 第一行有效代码（跳过空行与 // 注释）。
fn first_code_line(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with("//"))
}

/// 以词条定义开头（列 0）的整段输入按定义载入会话。
fn is_definition_source(text: &str) -> bool {
    first_code_line(text).is_some_and(nebula::syntax::is_entry_definition_line)
}

/// 单行纯算术自动按内联表达式求值：2+2 → [2+2]。
fn rewrite_inline_expr(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    if lines.len() == 1 && is_arithmetic_line(lines[0]) {
        return format!("[{}]", lines[0].trim());
    }
    source.to_string()
}

fn is_arithmetic_line(line: &str) -> bool {
    let text = line.trim();
    if text.is_empty() || text.starts_with("//") || text.starts_with('#') {
        return false;
    }
    let mut digit = false;
    let mut op = false;
    for c in text.chars() {
        match c {
            '0'..='9' => digit = true,
            '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')' | '<' | '>' | '=' | '!' | '&' | '|'
            | '~' => op = true,
            '.' | ' ' | '\t' => {}
            _ => return false,
        }
    }
    digit && op
}
