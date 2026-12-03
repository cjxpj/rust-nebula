//! `fix` 子命令：把预编译警告里能确定等价写法的文本直接改掉。

use std::path::{Path, PathBuf};

use super::files::collect_files;
use super::print_help;

#[derive(Default)]
struct FixOptions {
    check: bool,
    json: bool,
}

pub(super) fn cmd_fix(args: &[String]) -> Result<i32, String> {
    let mut opts = FixOptions::default();
    let mut targets: Vec<PathBuf> = Vec::new();
    for a in args {
        match a.as_str() {
            "--check" => opts.check = true,
            "--json" => opts.json = true,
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
    files.retain(|p| {
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("n"))
            .unwrap_or(false)
    });
    if files.is_empty() {
        return Err("没有找到 .n 词库文件".to_string());
    }
    files.sort();
    files.dedup();

    let mut total = 0usize;
    let mut changed_files = 0usize;
    let mut failed = 0usize;
    let mut json_items: Vec<serde_json::Value> = Vec::new();
    for path in &files {
        match fix_one(path, &opts) {
            Ok(items) if items.is_empty() => {}
            Ok(items) => {
                total += items.len();
                changed_files += 1;
                if opts.json {
                    json_items.extend(items);
                }
            }
            Err(e) => {
                eprintln!("{}：{e}", path.display());
                failed += 1;
            }
        }
    }

    if opts.json {
        let rendered = serde_json::to_string_pretty(&json_items)
            .map_err(|e| format!("生成 JSON 失败：{e}"))?;
        println!("{rendered}");
    } else if failed == 0 {
        if opts.check {
            if total > 0 {
                eprintln!("需要自动修正：{changed_files} 个文件，{total} 处");
            } else {
                println!("无需修正：{} 个文件", files.len());
            }
        } else if total > 0 {
            println!("已自动修正：{changed_files} 个文件，{total} 处");
        } else {
            println!("无需修正：{} 个文件", files.len());
        }
    }

    if failed > 0 {
        return Ok(2);
    }
    if opts.check && total > 0 {
        return Ok(1);
    }
    Ok(0)
}

/// 修正单个文件；返回实际套用的修正。
fn fix_one(path: &Path, opts: &FixOptions) -> Result<Vec<serde_json::Value>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取失败：{e}"))?;
    let path_text = path.display().to_string();
    let fixes = nebula::fix::fixes(&path_text, &text)?;
    let (fixed, applied) = nebula::fix::apply(&text, &fixes);
    if applied.is_empty() {
        return Ok(Vec::new());
    }
    if !opts.check {
        std::fs::write(path, fixed.as_bytes()).map_err(|e| format!("写入失败：{e}"))?;
    }
    Ok(applied
        .into_iter()
        .map(|fix| {
            if !opts.json {
                println!(
                    "{}:{}: [{}] {} → {}",
                    path_text, fix.line, fix.code, fix.old, fix.new
                );
            }
            serde_json::json!({
                "file": path_text,
                "line": fix.line,
                "code": fix.code,
                "old": fix.old,
                "new": fix.new,
            })
        })
        .collect())
}
