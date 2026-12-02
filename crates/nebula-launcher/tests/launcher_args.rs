//! 启动器自身参数（`--help` / 未知参数）的输出可见性。
//!
//! 启动器把 stdout 重定向进捕获管道（喂管理面板的「在线终端」），转发是异步的：
//! `--help` 这类短命输出曾经在转发线程醒来之前就 `exit`，终端上一个字都看不到。
//! 这里锁住「退出前排空管道」的行为。

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nebula-launcher"))
        .args(args)
        .output()
        .expect("启动器无法执行")
}

#[test]
fn help_prints_usage_to_stdout() {
    for flag in ["--help", "-h"] {
        let out = run(&[flag]);
        assert!(out.status.success(), "{flag} 退出码非 0");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("Nebula 启动器"), "{flag} 没有输出帮助：{stdout:?}");
        assert!(stdout.contains("--runpath"), "{flag} 帮助缺参数说明：{stdout:?}");
    }
}

#[test]
fn unknown_flag_reports_error() {
    let out = run(&["--h"]);
    assert!(!out.status.success(), "--h 应当失败");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("未知参数"), "缺少报错：{stderr:?}");
}
