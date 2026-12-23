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

    // 库版本文档一致性：只在源码仓库里跑（cwd 下有本地 cloud-pkg / assets/pkg）。
    // 与函数文档漂移一起决定 --check 的退出码。
    let libver = super::libver::scan(&std::env::current_dir().unwrap_or_default());
    let report = nebula::toolkit::precompile::doccheck::scan(&targets)?;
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
        let mut value = report.to_json();
        if libver.checked_libs > 0 {
            value["lib_versions"] = libver.to_json();
        }
        let rendered =
            serde_json::to_string_pretty(&value).map_err(|e| format!("生成 JSON 失败：{e}"))?;
        println!("{rendered}");
    } else {
        print!("{}", report.text());
        if libver.checked_libs > 0 {
            print!("\n{}", libver.text());
        }
    }
    if check && (report.has_drift() || libver.has_drift()) {
        Ok(1)
    } else {
        Ok(0)
    }
}

fn print_doc_help() {
    println!("用法：nebula doc [--check] [--json] [路径...]");
    println!("      nebula doc --index [--json] [路径...]");
    println!("  不带 --check 只报告，退出码 0；--check 发现漂移退出 1；IO/参数错误退出 2。");
    println!("  路径默认 pkg/管理面板/文档/函数（目录只扫描直接子文件里的 .md）。");
    println!("  --check 同时校验库版本文档（nebula.ini / README.md），源码仓库外自动跳过。");
    println!("  --check 还把文档内链接问题算作漂移：目标含空格（要写 %20）、锚点找不到同文件标题。");
    println!("  --index  输出函数名到文档文件/标题的映射，而不是漂移报告。");
}
