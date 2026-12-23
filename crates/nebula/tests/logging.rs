//! S8 结构化日志回归：级别过滤、JSON Lines、trace/span 上下文、按大小轮转。

mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use nebula::{dic_run, init, NebulaDic};
use nebula::host::logger;

/// 日志状态是进程级全局的，测试之间必须串行。
static GATE: Mutex<()> = Mutex::new(());

fn run(src: &str) -> String {
    common::init_app_dir();
    init();
    let d = NebulaDic::from_text("logging.n", src);
    dic_run(&d, "main")
}

fn gate() -> std::sync::MutexGuard<'static, ()> {
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn work_dir(tag: &str) -> PathBuf {
    let out = run(&format!(
        "[f]main\n目录:$创建临时目录 {tag}$\n%目录%\n"
    ));
    PathBuf::from(out.trim())
}

#[test]
fn json_lines_carry_level_tr_fields_and_trace_context() {
    let _g = gate();
    let dir = work_dir("日志json");
    let src = format!(
        "[f]main\n文件:$设置日志文件 {dir}/app.log 1048576 3$\n格式:$设置日志格式 json$\n级别:$设置日志级别 info$\n追踪:$开始追踪 请求$\n片段:$开始Span 查询$\n写:$写日志 info 用户登录$\n结束:$结束Span$\n%追踪%|%片段%\n",
        dir = dir.display()
    );
    let out = run(&src);
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 2, "输出={out:?}");
    assert_eq!(parts[0].len(), 32, "trace_id 应为 32 位十六进制：{out:?}");
    assert_eq!(parts[1].len(), 16, "span_id 应为 16 位十六进制：{out:?}");

    let text = fs::read_to_string(dir.join("app.log")).expect("日志文件应存在");
    let line = text.lines().last().expect("至少一行日志");
    let v: serde_json::Value = serde_json::from_str(line).expect("每行必须是合法 JSON");
    assert_eq!(v["level"], "info");
    assert_eq!(v["msg"], "用户登录");
    assert_eq!(v["trace_id"], parts[0]);
    assert_eq!(v["span"], "查询");
    assert_eq!(v["span_id"], parts[1]);
    assert!(v["ts"].as_str().map(|s| s.len() >= 19).unwrap_or(false));
}

#[test]
fn level_threshold_drops_lower_records() {
    let _g = gate();
    let dir = work_dir("日志级别");
    let src = format!(
        "[f]main\n文件:$设置日志文件 {dir}/f.log 1048576 3$\n格式:$设置日志格式 text$\n旧:$设置日志级别 error$\n$写日志 info 不该出现$\n$写日志 trace 也不该出现$\n$写日志 error 该出现$\n当前:$日志级别$\n%旧%|%当前%\n",
        dir = dir.display()
    );
    let out = run(&src);
    assert_eq!(out.trim(), "info|error", "输出={out:?}");
    let text = fs::read_to_string(dir.join("f.log")).expect("日志文件应存在");
    assert!(text.contains("该出现"), "输出={text:?}");
    assert!(!text.contains("不该出现"), "输出={text:?}");
    assert!(text.contains(" ERROR "), "文本格式应包含级别：{text:?}");
}

#[test]
fn rotation_keeps_bounded_number_of_files() {
    let _g = gate();
    let dir = work_dir("日志轮转");
    let path = dir.join("app.log");
    // 级别是全局状态，前一个用例可能把它抬到 error。
    logger::set_level(logger::Level::Info);
    logger::set_format(logger::Format::Json);
    logger::set_stdout(false);
    logger::set_file(&path, 400, 2).expect("配置文件应成功");
    for i in 0..60 {
        logger::log(
            logger::Level::Info,
            "轮转",
            &format!("第 {} 条消息，填充内容让它占满 400 字节的窗口", i),
            &[],
        );
    }
    let base = path.to_string_lossy().to_string();
    assert!(path.exists(), "当前日志文件应存在");
    assert!(PathBuf::from(format!("{base}.1")).exists(), "应轮转到 .1");
    assert!(!PathBuf::from(format!("{base}.3")).exists(), "最多保留 .1/.2");
    logger::close_file();
    logger::set_stdout(true);
    logger::set_format(logger::Format::Text);
    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    assert!(size <= 400, "当前文件不应超过上限，实际 {size}");
}

#[test]
fn unknown_level_and_format_are_rejected() {
    let _g = gate();
    let out = run("[f]main\ntry=错:\n    $写日志 乱写 内容$\n    $报错 不应成功$\n结束\n%错%\n");
    assert!(out.contains("未知日志级别"), "输出={out:?}");
    let out = run("[f]main\ntry=错:\n    $设置日志格式 xml$\n    $报错 不应成功$\n结束\n%错%\n");
    assert!(out.contains("未知日志格式"), "输出={out:?}");
}

#[test]
fn trace_end_clears_context() {
    let _g = gate();
    let out = run("[f]main\n开:$开始追踪 任务$\n中:$追踪编号$\n结:$结束追踪$\n后:$追踪编号$\n%开%|%中%|%结%|%后%\n");
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 4, "输出={out:?}");
    assert_eq!(parts[0], parts[1]);
    assert_eq!(parts[2], parts[0]);
    assert_eq!(parts[3], "");
    logger::set_level(logger::Level::Info);
}
