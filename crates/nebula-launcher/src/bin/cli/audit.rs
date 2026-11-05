//! `audit` 子命令：校验审计日志的 SHA-256 哈希链。

use std::path::PathBuf;

use super::print_help;

pub(super) fn cmd_audit(args: &[String]) -> Result<i32, String> {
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
    match nebula_pkg::audit::verify(&path) {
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
