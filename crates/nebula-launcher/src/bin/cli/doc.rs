//! `doc` 子命令：内置函数文档漂移检查与函数名索引。

use std::path::PathBuf;

pub(super) fn cmd_doc(args: &[String]) -> Result<i32, String> {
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
    println!("  路径默认 pkg/cjxpj/管理面板/文档/1-内置函数（目录只扫描直接子文件里的 .md）。");
    println!("  --index  输出函数名到文档文件/标题的映射，而不是漂移报告。");
}
