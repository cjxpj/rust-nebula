//! `run` 子命令：执行单个词库文件的一个触发词。
//!
//! 这条入口让词库能作为**独立可执行程序**被别的东西拉起——典型用途是原生扩展：
//! 宿主按 `plugin.json` 启动 `nebula.exe run ext.n`，再追加 `--nebula-plugin-port`
//! 等参数；词库用 `$读参数$` 取端口、`$创建TCP服务$` 监听，从而实现「扩展本身
//! 也用词库写」。

use std::path::Path;

use nebula::NebulaDic;

/// 缺省触发词：`[f]main`。
const DEFAULT_TRIGGER: &str = "main";

pub(super) fn cmd_run(args: &[String]) -> Result<i32, String> {
    let mut file: Option<String> = None;
    let mut trigger: Option<String> = None;

    for a in args {
        let a = a.as_str();
        if a == "-h" || a == "--help" {
            print_run_help();
            return Ok(0);
        }
        // 以 -- 开头的一律留给词库：宿主追加的 --nebula-plugin-port / --nebula-lib-name
        // 等参数不能被本子命令吞掉，词库要靠 $读参数$ 自己取。
        if a.starts_with("--") {
            break;
        }
        if file.is_none() {
            file = Some(a.to_string());
        } else if trigger.is_none() {
            trigger = Some(a.to_string());
        } else {
            return Err(format!("run 只接受 <文件> [触发词]，多余参数：{a}"));
        }
    }

    let file = file.ok_or_else(|| "run 需要词库文件路径（nebula run <文件.n> [触发词]）".to_string())?;
    if !Path::new(&file).is_file() {
        return Err(format!("找不到词库文件：{file}"));
    }

    nebula::init();
    let dic = NebulaDic::from_file(&file).map_err(|e| format!("{file}：{e}"))?;
    let trigger = trigger.unwrap_or_else(|| DEFAULT_TRIGGER.to_string());
    let out = nebula::dic_run(&dic, &trigger);
    if !out.is_empty() {
        println!("{out}");
    }
    Ok(0)
}

fn print_run_help() {
    println!("用法：nebula run <文件.n> [触发词]");
    println!("  执行一个词库文件的触发词，缺省 main（[f]main）。");
    println!("  以 -- 开头的参数不在本命令解析范围内，留给词库用 $读参数$ 读取。");
    println!("  例：nebula run ext.n 启动 --nebula-plugin-port 38571");
}
