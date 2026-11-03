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
    code: String,
    severity: nebula::lint::Severity,
    message: String,
    snippet: String,
    help: String,
}

#[derive(Default)]
struct LintOptions {
    json: bool,
    web: bool,
    deny: HashSet<String>,
    max_warnings: Option<usize>,
}

pub(super) fn cmd_lint(args: &[String]) -> Result<i32, String> {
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
        let mut items: Vec<Item> = nebula::lint::lint_text(&text, opts.web)
            .into_iter()
            .map(|mut finding| {
                if opts.deny.contains(finding.code) {
                    finding.severity = nebula::lint::Severity::Error;
                }
                Item {
                    file: path_text.clone(),
                    line: finding.line as i64,
                    column: finding.column as i64,
                    code: finding.code.to_string(),
                    severity: finding.severity,
                    message: finding.message,
                    snippet: finding.snippet,
                    help: nebula::lint::rule(finding.code)
                        .map(|r| r.help.to_string())
                        .unwrap_or_default(),
                }
            })
            .collect();
        items.extend(compile_items(path, &text, opts.web));
        items.sort_by(|a, b| {
            a.line
                .cmp(&b.line)
                .then(a.column.cmp(&b.column))
                .then(a.code.cmp(&b.code))
        });

        for item in items {
            let key = (
                item.file.clone(),
                item.line,
                item.column,
                item.code.clone(),
                item.message.clone(),
            );
            if !seen.insert(key) {
                continue;
            }
            match item.severity {
                nebula::lint::Severity::Error => errors += 1,
                nebula::lint::Severity::Warning => warnings += 1,
            }
            total += 1;
            if opts.json {
                json_items.push(serde_json::json!({
                    "file": item.file,
                    "line": item.line,
                    "column": item.column,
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

/// 与「库 / 扩展 / 资源是否装好」相关的诊断：lint 可能在任意目录、脱离库根运行，
/// 这类失败不代表源码有错（例如单独 lint 一个库内文件时 `$引入 导航$` 解析不到）。
const ENV_CODES: &[&str] = &[
    nebula::diagnostic::code::IMPORT_FAILED,
    nebula::diagnostic::code::IMPORT_ERROR,
    nebula::diagnostic::code::RESOURCE_LOAD_FAILED,
    nebula::diagnostic::code::EXT_LOAD_FAILED,
];

/// 编译期 error 级诊断（语法错误 / 旧语法 / 类型不匹配等）。
///
/// 只收 `error`：NEB0015 / NEB0019 这类风格告警仍交给规则体系，避免 lint 被刷屏。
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
    let Ok(warnings) = nebula::runner::check_dic(&path_text, text) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    warnings
        .into_iter()
        .filter(|w| w.level == "error" && !ENV_CODES.contains(&w.code.as_str()))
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
            let help = nebula::diagnostic::CODES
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
                code: w.code,
                severity: nebula::lint::Severity::Error,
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
