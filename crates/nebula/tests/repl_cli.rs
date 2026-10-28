//! nebula-cli repl 的端到端测试：把标准输入管道接给二进制，检查输出、历史文件与退出码。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nebula_repl_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_nebula-cli")
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Run {
    fn dump(&self) -> String {
        format!("exit={:?}\nstdout=\n{}\nstderr=\n{}", self.code, self.stdout, self.stderr)
    }
}

/// 用给定的参数启动 repl，把 input 全部写进标准输入后等待退出。
fn run_repl(args: &[&str], input: &str) -> Run {
    let mut child = Command::new(bin())
        .arg("repl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 nebula-cli repl");
    child
        .stdin
        .as_mut()
        .expect("标准输入管道")
        .write_all(input.as_bytes())
        .expect("写入标准输入");
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("等待 repl 退出");
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// 不带历史的默认调用：测试不应该碰用户的应用数据目录。
fn run_plain(input: &str) -> Run {
    run_repl(&["--no-history"], input)
}

fn history_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn repl_expression_output() {
    let r = run_plain("2+2\n\n:quit\n");
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(r.stdout.contains('4'), "表达式结果应打印 4：{}", r.dump());
    assert!(!r.stderr.contains("panicked"), "{}", r.dump());
}

#[test]
fn repl_multiline_definition_then_call() {
    let input = "\
        [函数]双倍(数字)\n\
        [%数字%*2]\n\
        \n\
        $双倍 21$\n\
        \n\
        :quit\n";
    let r = run_plain(input);
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(r.stdout.contains("42"), "多行定义后调用应输出 42：{}", r.dump());
}

#[test]
fn repl_assignment_persists_across_executions() {
    let input = "a:10\n\n[%a%+1]\n\n:quit\n";
    let r = run_plain(input);
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(
        r.stdout.contains("11"),
        "上一次执行的赋值应保留到下一次：{}",
        r.dump()
    );
}

#[test]
fn repl_load_file_executes_and_persists() {
    let dir = temp_dir("load");
    let script = dir.join("脚本.n");
    std::fs::write(&script, "[6*7]\n").expect("写脚本文件");
    let defs = dir.join("定义.n");
    std::fs::write(&defs, "[函数]三倍(数字)\n[%数字%*3]\n").expect("写定义文件");

    let input = format!(
        ":load {}\n\n:load {}\n\n$三倍 5$\n\n:time\n\n:quit\n",
        script.display(),
        defs.display()
    );
    let r = run_plain(&input);
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(r.stdout.contains("42"), ":load 脚本应输出 42：{}", r.dump());
    assert!(
        r.stdout.contains("15"),
        ":load 定义后调用应输出 15：{}",
        r.dump()
    );
    assert!(
        r.stdout.contains("上次执行耗时") && r.stdout.contains("ms"),
        ":time 应打印上次耗时：{}",
        r.dump()
    );

    let missing = dir.join("不存在.n");
    let r2 = run_plain(&format!(":load {}\n\n2+2\n\n:quit\n", missing.display()));
    assert_eq!(r2.code, Some(0), "{}", r2.dump());
    assert!(
        r2.stderr.contains("读取失败"),
        ":load 失败应报错：{}",
        r2.dump()
    );
    assert!(
        r2.stdout.contains('4'),
        ":load 失败后应继续执行：{}",
        r2.dump()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repl_error_then_continue() {
    let input = "$报错 炸了$\n\n2+2\n\n:quit\n";
    let r = run_plain(input);
    assert_eq!(r.code, Some(0), "运行时错误不应终止会话：{}", r.dump());
    assert!(
        r.stdout.contains("炸了"),
        "错误信息应可读：{}",
        r.dump()
    );
    assert!(
        r.stdout.contains('4'),
        "出错后应继续执行下一条输入：{}",
        r.dump()
    );
}

#[test]
fn repl_quit_exit_code_zero() {
    let r = run_plain(":quit\n");
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(!r.stderr.contains("未知命令"), "{}", r.dump());
}

#[test]
fn repl_help_and_unknown_command() {
    let r = run_plain(":help\n:bogus\n:quit\n");
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(r.stdout.contains("nebula-cli repl"), "{}", r.dump());
    assert!(
        r.stderr.contains("未知命令"),
        "未知命令应报错并继续：{}",
        r.dump()
    );
}

#[test]
fn repl_history_appends_lines() {
    let dir = temp_dir("history");
    let hist = dir.join("历史.txt");
    let r = run_repl(
        &["--history", &history_arg(&hist)],
        "2+2\n\n:quit\n",
    );
    assert_eq!(r.code, Some(0), "{}", r.dump());
    let text = std::fs::read_to_string(&hist).expect("历史文件应存在");
    assert!(text.contains("2+2"), "历史应记录输入行：{text:?}");
    assert!(!text.contains(":quit"), "命令不应写入历史：{text:?}");

    let r2 = run_repl(
        &["--history", &history_arg(&hist)],
        "3*3\n\n:quit\n",
    );
    assert_eq!(r2.code, Some(0), "{}", r2.dump());
    let text = std::fs::read_to_string(&hist).expect("历史文件应存在");
    assert!(
        text.contains("2+2") && text.contains("3*3"),
        "历史应按会话追加：{text:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repl_no_history_does_not_create_file() {
    let dir = temp_dir("nohist");
    let hist = dir.join("历史.txt");
    let r = run_repl(
        &["--no-history", "--history", &history_arg(&hist)],
        "2+2\n\n:quit\n",
    );
    assert_eq!(r.code, Some(0), "{}", r.dump());
    assert!(!hist.exists(), "--no-history 不应创建历史文件");

    let dflt = dir.join("默认历史.txt");
    let mut child = Command::new(bin())
        .arg("repl")
        .arg("--no-history")
        .env("NEBULA_REPL_HISTORY", &dflt)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 nebula-cli repl");
    child
        .stdin
        .as_mut()
        .expect("标准输入管道")
        .write_all(b"2+2\n\n:quit\n")
        .expect("写入标准输入");
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("等待 repl 退出");
    assert_eq!(out.status.code(), Some(0));
    assert!(!dflt.exists(), "--no-history 不应写入默认历史路径");
    let _ = std::fs::remove_dir_all(&dir);
}
