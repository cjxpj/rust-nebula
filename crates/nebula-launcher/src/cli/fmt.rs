//! `fmt` 子命令：格式化 `.n` / `.wn`，支持 `--check` 与 `--web`。

use std::path::{Path, PathBuf};

use super::files::collect_files;
use super::print_help;

#[derive(Default)]
struct FmtOptions {
    check: bool,
    web: bool,
}

pub(super) fn cmd_fmt(args: &[String]) -> Result<i32, String> {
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
        nebula::toolkit::format::format_web_dic(&text)
    } else {
        nebula::toolkit::format::format_dic(&text)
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
