//! `lint` 子命令：规则检查 + 编译期错误、`--deny` 提升与警告上限。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::files::collect_files;
use super::print_help;

/// 统一后的检查结果：lint 规则（T3-*）与编译诊断（NEB*）共用一套输出。
struct Item {
    file: String,
    line: i64,
    column: i64,
    /// 诊断覆盖的字符数；0 表示未知（编辑器按整行高亮）。
    length: i64,
    code: String,
    severity: nebula::toolkit::precompile::lint::Severity,
    message: String,
    snippet: String,
    help: String,
}

#[derive(Default)]
struct LintOptions {
    json: bool,
    web: bool,
    only_n: bool,
    only_wn: bool,
    strict: bool,
    /// 严格类型策略迁移审计：只报告严格档下会失败的隐式转换点，不改变运行行为。
    strict_types: bool,
    deny: HashSet<String>,
    max_warnings: Option<usize>,
}

pub(super) fn cmd_lint(args: &[String]) -> Result<i32, String> {
    // 预检与运行时的库解析必须一致：当前目录就是运行目录（含 pkg/）时，把它当作程序目录，
    // 否则短名库会落到启动器 exe 旁的旧 pkg/，和预检查到的源码树对不上。
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("pkg").is_dir() {
            nebula::base::paths::set_program_dir(&cwd.to_string_lossy());
        }
    }
    // 编译期诊断要认识内置函数；不 init 会把所有内置调用误报成 NEB0016。
    nebula::init();

    let mut opts = LintOptions::default();
    let mut targets: Vec<PathBuf> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--json" => opts.json = true,
            "--web" => opts.web = true,
            "--n" => opts.only_n = true,
            "--wn" => opts.only_wn = true,
            "--strict" => opts.strict = true,
            "--strict-types" => opts.strict_types = true,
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
    // 不给路径时从启动词库（start.n / start/main.n）出发，沿 `$引入` 索引整棵依赖树；
    // 启动目录里的路由 / 终端等同词典文件，以及自动引入的 lib/ 一并纳入。
    let files = if targets.is_empty() {
        let cwd = std::env::current_dir()
            .map_err(|e| format!("读取当前目录失败：{e}"))?;
        let mut found = nebula::dependency_files(&cwd);
        if found.is_empty() {
            return Err(
                "没有找到启动词库（start.n / start/main.n），请显式传入文件或目录".to_string(),
            );
        }
        found.sort();
        found
    } else {
        let mut files = Vec::new();
        for target in &targets {
            collect_files(target, &mut files)?;
        }
        files.sort();
        files
    };
    let mut files = files;
    if opts.only_n || opts.only_wn {
        files.retain(|path| {
            let is_web = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wn"));
            if is_web {
                opts.only_wn
            } else {
                opts.only_n
            }
        });
    }
    if files.is_empty() {
        return Err("没有找到符合条件的 .n 或 .wn 文件".to_string());
    }
    files.dedup();

    let mut total = 0usize;
    let mut warnings = 0usize;
    let mut errors = 0usize;
    let mut failed = 0usize;
    let mut json_items: Vec<serde_json::Value> = Vec::new();
    // 同一份库被多个词库引入时，编译诊断会重复出现；按（文件, 行, 列, 码, 文案）去重。
    let mut seen: HashSet<(String, i64, i64, String, String)> = HashSet::new();
    for path in &files {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("{}：读取失败：{e}", path.display());
                failed += 1;
                continue;
            }
        };
        let path_text = path.display().to_string();
        let findings = if opts.strict {
            nebula::toolkit::precompile::lint::lint_text_strict(&text, opts.web)
        } else {
            nebula::toolkit::precompile::lint::lint_text(&text, opts.web)
        };
        let mut items: Vec<Item> = findings
            .into_iter()
            .map(|mut finding| {
                if opts.deny.contains(finding.code) {
                    finding.severity = nebula::toolkit::precompile::lint::Severity::Error;
                }
                Item {
                    file: path_text.clone(),
                    line: finding.line as i64,
                    column: finding.column as i64,
                    length: finding.length as i64,
                    code: finding.code.to_string(),
                    severity: finding.severity,
                    message: finding.message,
                    snippet: finding.snippet,
                    help: nebula::toolkit::precompile::lint::rule(finding.code)
                        .map(|r| r.help.to_string())
                        .unwrap_or_default(),
                }
            })
            .collect();
        if opts.strict_types && !opts.web {
            items.extend(strict_type_items(path, &text));
        }
        items.extend(compile_items(path, &text, opts.web));
        items.sort_by(|a, b| {
            a.line
                .cmp(&b.line)
                .then(a.column.cmp(&b.column))
                .then(a.code.cmp(&b.code))
        });

        for item in items {
            let key = (
                dedup_path(&item.file),
                item.line,
                item.column,
                item.code.clone(),
                item.message.clone(),
            );
            if !seen.insert(key) {
                continue;
            }
            match item.severity {
                nebula::toolkit::precompile::lint::Severity::Error => errors += 1,
                nebula::toolkit::precompile::lint::Severity::Warning => warnings += 1,
            }
            total += 1;
            if opts.json {
                json_items.push(serde_json::json!({
                    "file": item.file,
                    "line": item.line,
                    "column": item.column,
                    "length": item.length,
                    "code": item.code,
                    "severity": item.severity.as_str(),
                    "message": item.message,
                    "help": item.help,
                    "snippet": item.snippet,
                }));
            } else {
                println!(
                    "{}:{}:{}: {}[{}]: {}",
                    item.file,
                    item.line,
                    item.column,
                    item.severity.as_str(),
                    item.code,
                    item.message
                );
                if !item.snippet.is_empty() {
                    println!("    {}", item.snippet);
                }
                if !item.help.is_empty() {
                    println!("    帮助：{}", item.help);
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

/// 严格类型策略迁移审计：列出严格档下会因隐式转换失败的诊断点（不改变运行行为）。
fn strict_type_items(path: &Path, text: &str) -> Vec<Item> {
    let path_text = path.to_string_lossy().to_string();
    let lines: Vec<&str> = text.lines().collect();
    nebula::toolkit::precompile::typecheck::audit_strict_text(&path_text, text)
        .into_iter()
        .map(|w| {
            let snippet = lines
                .get(w.line.max(1) as usize - 1)
                .map(|l| l.trim().to_string())
                .unwrap_or_default();
            let help = nebula::lang::diagnostic::info(&w.code)
                .map(|c| c.hint.to_string())
                .unwrap_or_default();
            Item {
                file: if w.file.is_empty() {
                    path_text.clone()
                } else {
                    w.file
                },
                line: w.line,
                column: w.column,
                length: w.length,
                code: w.code,
                severity: nebula::toolkit::precompile::lint::Severity::Warning,
                message: format!("[严格类型审计] {}", w.text),
                snippet,
                help,
            }
        })
        .collect()
}

/// 两条路径是否指向同一个文件（编译诊断可能给相对 / 绝对 / 规范化三种写法）。
fn same_file(a: &str, b: &str) -> bool {
    fn norm(p: &str) -> String {
        std::fs::canonicalize(p)
            .map(|x| x.display().to_string())
            .unwrap_or_else(|_| p.replace('\\', "/"))
    }
    norm(a) == norm(b)
}

/// 去重用的规范化路径：同一条诊断可能以相对路径和绝对路径各出现一次。
fn dedup_path(file: &str) -> String {
    std::fs::canonicalize(file)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| file.to_string())
}

/// 与「库 / 扩展 / 资源是否装好」相关的诊断：lint 可能在任意目录、脱离库根运行，
/// 这类失败不代表源码有错（例如单独 lint 一个库内文件时 `$引入 导航$` 解析不到）。
const ENV_CODES: &[&str] = &[
    nebula::lang::diagnostic::code::IMPORT_FAILED,
    nebula::lang::diagnostic::code::IMPORT_ERROR,
    nebula::lang::diagnostic::code::RESOURCE_LOAD_FAILED,
    nebula::lang::diagnostic::code::EXT_LOAD_FAILED,
];

/// 编译期诊断（错误 + 警告）。
///
/// 预检要能看到「有警告没解决」的情况（如 NEB0098 `==true`），因此 warning 也一并输出；
/// 警告不阻断退出码，交给 `--max-warnings` 控制。
/// 网页词库（`.wn` / `--web`）不跑：HTML 缩进会被 Nebula2 的缩进规则误判。
fn compile_items(path: &Path, text: &str, web: bool) -> Vec<Item> {
    let is_web = web
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wn"));
    if is_web {
        return Vec::new();
    }
    let path_text = path.to_string_lossy().to_string();
    // 库根按被检查文件定位：单独 lint 库内文件（pkg / cloud-pkg）时，
    // 程序目录要跟到它的父目录，否则 `$引入 兄弟库` 会误报「库不存在」。
    if let Some(dir) = nebula::base::paths::program_dir_for_path(path) {
        nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    }
    let Ok(warnings) = nebula::runtime::dict::runner::check_dic(&path_text, text) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    warnings
        .into_iter()
        .filter(|w| {
            (w.level == "error" || w.level == "warning")
                && !ENV_CODES.contains(&w.code.as_str())
                // 单文件预检只报本文件：被引入库的诊断由它自己的文件承担，避免误判成关联子词库。
                && (w.file.is_empty() || same_file(&w.file, &path_text))
        })
        .map(|w| {
            // 引入库的诊断可能指向别的文件：只在本文件时取源码片段，避免贴错行。
            let same_file = w.file.is_empty() || w.file == path_text;
            let snippet = if same_file {
                lines
                    .get(w.line.max(1) as usize - 1)
                    .map(|l| l.trim().to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let help = nebula::lang::diagnostic::CODES
                .iter()
                .find(|c| c.code == w.code.as_str())
                .map(|c| c.hint.to_string())
                .unwrap_or_default();
            Item {
                file: if w.file.is_empty() {
                    path_text.clone()
                } else {
                    w.file
                },
                line: w.line,
                column: w.column,
                length: w.length,
                code: w.code,
                severity: if w.level == "error" {
                    nebula::toolkit::precompile::lint::Severity::Error
                } else {
                    nebula::toolkit::precompile::lint::Severity::Warning
                },
                message: w.text,
                snippet,
                help,
            }
        })
        .collect()
}

fn add_deny(raw: &str, set: &mut HashSet<String>) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("--deny 需要一个规则编号".to_string());
    }
    for part in raw.split(',') {
        let code = part.trim().to_ascii_uppercase();
        if code == "ALL" {
            for rule in nebula::toolkit::precompile::lint::RULES {
                set.insert(rule.code.to_string());
            }
        } else if nebula::toolkit::precompile::lint::rule(&code).is_some() {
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
