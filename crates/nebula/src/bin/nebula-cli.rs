use std::collections::HashSet;
use std::path::{Path, PathBuf};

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
    println!("      nebula-cli lsp");
    println!("      nebula-cli audit verify <日志文件> [--json]");
    println!("      nebula-cli ext-sign <扩展文件> --key <私钥文件> [--force]");
    println!("      nebula-cli ext-verify <扩展文件> [--root <库根>]");
    println!("  --check        只检查，不写回；有文件需要格式化时退出码为 1");
    println!("  --web          把所有文件按网页词库（.wn）处理");
    println!("  --json         lint 输出 JSON 数组");
    println!("  --deny CODE    把指定 lint 规则提升为错误（可重复，T3-001,T3-002）");
    println!("  --max-warnings N  lint 警告数超过 N 时退出码为 1");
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
