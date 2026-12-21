//! DAP 断点增强的端到端测试：spawn 真正的 `nebula-cli dap --stdio`，覆盖
//! 条件断点、命中条件、日志点、异常断点、导入模块断点与旧 `lines` 请求。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{json, Value};

/// 单帧等待上限，超过就认为适配器卡死。
const TIMEOUT: Duration = Duration::from_secs(30);

/// 调试适配器共用进程级 `debug` 状态（断点表、暂停现场）；同进程并行用例会互相清空
/// 断点，因此每个用例独占一个适配器。
static SERIAL: Mutex<()> = Mutex::new(());

struct Adapter {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<Value>,
    seq: u64,
    /// 用例期间持有，保证同进程内只有一个调试会话。
    _serial: MutexGuard<'static, ()>,
}

impl Adapter {
    fn spawn(cwd: &std::path::Path) -> Adapter {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = Command::new(env!("CARGO_BIN_EXE_nebula-launcher"))
            .arg("dap")
            .arg("--stdio")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("启动 nebula-cli dap --stdio");
        let stdin = child.stdin.take().expect("子进程 stdin");
        let stdout = child.stdout.take().expect("子进程 stdout");
        let (sender, frames) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(frame) = read_frame(&mut reader) {
                if sender.send(frame).is_err() {
                    break;
                }
            }
        });
        Adapter {
            child,
            stdin,
            frames,
            seq: 0,
            _serial: serial,
        }
    }

    fn request(&mut self, command: &str, arguments: Value) -> (Value, Vec<Value>) {
        self.seq += 1;
        let message = json!({
            "seq": self.seq,
            "id": self.seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        });
        let body = serde_json::to_vec(&message).expect("序列化请求");
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len()).expect("写请求头");
        self.stdin.write_all(&body).expect("写请求体");
        self.stdin.flush().expect("发送请求");
        let mut events = Vec::new();
        loop {
            let frame = self.next_frame();
            let kind = frame.get("type").and_then(Value::as_str);
            if kind == Some("response")
                && frame.get("command").and_then(Value::as_str) == Some(command)
            {
                return (frame, events);
            }
            if kind == Some("event") {
                events.push(frame);
            }
        }
    }

    fn next_frame(&self) -> Value {
        match self.frames.recv_timeout(TIMEOUT) {
            Ok(frame) => frame,
            Err(RecvTimeoutError::Timeout) => panic!("等待 DAP 帧超时（{} 秒）", TIMEOUT.as_secs()),
            Err(RecvTimeoutError::Disconnected) => panic!("适配器提前关闭了输出"),
        }
    }

    fn wait_event(&mut self, name: &str) -> Value {
        loop {
            let frame = self.next_frame();
            if frame.get("type").and_then(Value::as_str) == Some("event")
                && frame.get("event").and_then(Value::as_str) == Some(name)
            {
                return frame;
            }
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_frame<R: BufRead>(reader: &mut R) -> Option<Value> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok();
            }
        }
    }
    let mut body = vec![0u8; length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn fixture_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula-dap-bp-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

fn write_source(dir: &std::path::Path, name: &str, source: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, source).expect("写词库文件");
    path.to_string_lossy().into_owned()
}

/// initialize + launch，返回已就绪的适配器。
fn start(tag: &str, source: &str) -> (Adapter, std::path::PathBuf, String) {
    let dir = fixture_dir(tag);
    let program = write_source(&dir, "词库.n", source);
    let mut adapter = Adapter::spawn(&dir);
    let (response, _) = adapter.request("initialize", json!({}));
    assert_eq!(response["success"], json!(true), "initialize 失败：{response}");
    let body = &response["body"];
    assert_eq!(body["supportsConditionalBreakpoints"], json!(true));
    assert_eq!(body["supportsHitConditionalBreakpoints"], json!(true));
    assert_eq!(body["supportsLogPoints"], json!(true));
    assert_eq!(
        body["exceptionBreakpointFilters"][0]["filter"],
        json!("all"),
        "应暴露全部异常过滤器：{response}"
    );
    adapter.wait_event("initialized");
    let (response, _) = adapter.request(
        "launch",
        json!({"program": program.clone(), "trigger": "main", "stopOnEntry": false}),
    );
    assert_eq!(response["success"], json!(true), "launch 失败：{response}");
    (adapter, dir, program)
}

fn set_breakpoints(adapter: &mut Adapter, path: &str, breakpoints: Value) -> Value {
    let (response, _) = adapter.request(
        "setBreakpoints",
        json!({"source": {"name": "词库.n", "path": path}, "breakpoints": breakpoints}),
    );
    assert_eq!(
        response["success"],
        json!(true),
        "setBreakpoints 失败：{response}"
    );
    response["body"]["breakpoints"].clone()
}

/// 直到 stopped 或 terminated，返回收到的全部事件。
fn wait_stop_or_exit(adapter: &mut Adapter) -> Vec<Value> {
    let mut events: Vec<Value> = Vec::new();
    loop {
        if events.iter().any(|event| event["event"] == "stopped") {
            return events;
        }
        if events.iter().any(|event| event["event"] == "terminated") {
            return events;
        }
        let frame = adapter.next_frame();
        events.push(frame);
    }
}

fn stopped_reason(events: &[Value]) -> Option<&str> {
    events
        .iter()
        .find(|event| event["event"] == "stopped")
        .and_then(|event| event["body"]["reason"].as_str())
}

fn continue_to_terminated(adapter: &mut Adapter, events: &mut Vec<Value>) {
    let (response, extra) = adapter.request("continue", json!({"threadId": 1}));
    assert_eq!(response["success"], json!(true), "continue 失败：{response}");
    events.extend(extra);
    while !events.iter().any(|event| event["event"] == "terminated") {
        let frame = adapter.next_frame();
        events.push(frame);
    }
}

fn finish(mut adapter: Adapter, dir: &std::path::Path) {
    let (response, _) = adapter.request("disconnect", json!({"terminateDebuggee": true}));
    assert_eq!(
        response["success"],
        json!(true),
        "disconnect 失败：{response}"
    );
    let _ = adapter.child.wait();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn conditional_breakpoint_stops_only_when_true() {
    let source = "\n[f]main\nx:2\n如果:%x%==2\n    条件命中\n结束\n尾\n";
    let (mut adapter, dir, program) = start("cond-true", source);
    let items = set_breakpoints(
        &mut adapter,
        &program,
        json!([{"line": 5, "condition": "%x% == 2"}]),
    );
    assert_eq!(items[0]["verified"], json!(true), "条件断点应有效：{items}");
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("breakpoint"), "应停下：{events:?}");
    continue_to_terminated(&mut adapter, &mut events);
    finish(adapter, &dir);
}

#[test]
fn false_condition_does_not_pause() {
    let source = "\n[f]main\nx:1\n如果:%x%==2\n    不该停\n结束\n尾\n";
    let (mut adapter, dir, program) = start("cond-false", source);
    let items = set_breakpoints(
        &mut adapter,
        &program,
        json!([{"line": 5, "condition": "%x% == 2"}]),
    );
    assert_eq!(items[0]["verified"], json!(true));
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), None, "条件为假不应暂停：{events:?}");
    finish(adapter, &dir);
}

#[test]
fn hit_condition_counts_matches() {
    let source = "\n[f]main\n$测试自增$\n$测试自增$\n$测试自增$\n尾\n\n[函数]测试自增\n自增命中\n";
    let (mut adapter, dir, program) = start("hit", source);
    let items = set_breakpoints(
        &mut adapter,
        &program,
        json!([{"line": 9, "hitCondition": "2"}]),
    );
    assert_eq!(items[0]["verified"], json!(true), "{items}");
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("breakpoint"), "第 2 次应停下：{events:?}");

    let (response, _) = adapter.request("stackTrace", json!({"threadId": 1}));
    let line = response["body"]["stackFrames"][0]["line"].as_i64();
    assert_eq!(line, Some(9), "应停在函数体：{response}");

    continue_to_terminated(&mut adapter, &mut events);
    assert_eq!(
        events.iter().filter(|event| event["event"] == "stopped").count(),
        1,
        "命中条件只应停一次：{events:?}"
    );
    finish(adapter, &dir);
}

#[test]
fn log_point_outputs_and_continues() {
    let source = "\n[f]main\nx:7\n日志点\n尾\n";
    let (mut adapter, dir, program) = start("log", source);
    let items = set_breakpoints(
        &mut adapter,
        &program,
        json!([{"line": 4, "logMessage": "x={x}"}]),
    );
    assert_eq!(items[0]["verified"], json!(true), "{items}");
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), None, "日志点不应暂停：{events:?}");
    let logs: String = events
        .iter()
        .filter(|event| event["event"] == "output")
        .filter(|event| event["body"]["category"] == "console")
        .filter_map(|event| event["body"]["output"].as_str())
        .collect();
    assert!(logs.contains("x=7"), "日志点应输出求值结果：{logs:?}");
    finish(adapter, &dir);
}

#[test]
fn exception_breakpoint_stops_with_text() {
    let source = "\n[f]main\n$选择通道 \"通道#9999\" 0$\n尾\n";
    let (mut adapter, dir, _program) = start("exc", source);
    let (response, _) = adapter.request(
        "setExceptionBreakpoints",
        json!({"filters": ["all"]}),
    );
    assert_eq!(response["success"], json!(true), "异常过滤器失败：{response}");
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("exception"), "应异常暂停：{events:?}");
    let stopped = events
        .iter()
        .find(|event| event["event"] == "stopped")
        .expect("stopped 事件");
    assert!(
        stopped["body"]["text"].as_str().is_some_and(|text| !text.is_empty()),
        "异常暂停应带异常文本：{stopped}"
    );
    continue_to_terminated(&mut adapter, &mut events);
    finish(adapter, &dir);
}

#[test]
fn uncaught_filter_ignores_caught_errors() {
    let source = "\n[f]main\ntry=错:\n    $选择通道 \"通道#9999\" 0$\n结束\n尾\n";
    let (mut adapter, dir, _program) = start("uncaught", source);
    let (response, _) = adapter.request(
        "setExceptionBreakpoints",
        json!({"filters": ["uncaught"]}),
    );
    assert_eq!(response["success"], json!(true));
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(
        stopped_reason(&events),
        None,
        "try 捕获的异常不应在 uncaught 过滤器下暂停：{events:?}"
    );
    finish(adapter, &dir);
}

#[test]
fn import_module_breakpoint_stops_in_library() {
    let dir = fixture_dir("import");
    // 普通引入只在程序目录 `<cwd>/pkg/` 下解析：库放在 fixture 的 pkg/ 下，launch 传 cwd。
    std::fs::create_dir_all(dir.join("pkg").join("库")).expect("创建库目录");
    std::fs::create_dir_all(dir.join("private")).expect("创建数据目录");
    let library = write_source(
        &dir.join("pkg").join("库"),
        "main.n",
        "\n[公开函数]导入函数\n库内命中\n",
    );
    let program = write_source(
        &dir.join("private"),
        "词库.n",
        "*:$引入 库$\n\n[f]main\n$导入函数$\n",
    );

    let mut adapter = Adapter::spawn(&dir);
    let (response, _) = adapter.request("initialize", json!({}));
    assert_eq!(response["success"], json!(true));
    adapter.wait_event("initialized");
    let (response, _) = adapter.request(
        "launch",
        json!({"program": program.clone(), "trigger": "main", "stopOnEntry": false, "cwd": dir.to_string_lossy()}),
    );
    assert_eq!(response["success"], json!(true), "launch 失败：{response}");

    let (response, _) = adapter.request(
        "setBreakpoints",
        json!({
            "source": {"name": "库.n", "path": library},
            "breakpoints": [{"line": 3}],
        }),
    );
    assert_eq!(
        response["body"]["breakpoints"][0]["verified"],
        json!(true),
        "导入模块断点应有效：{response}"
    );
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("breakpoint"), "{events:?}");
    let (response, _) = adapter.request("stackTrace", json!({"threadId": 1}));
    let frame = &response["body"]["stackFrames"][0];
    assert_eq!(frame["line"], json!(3));
    assert!(
        frame["source"]["path"]
            .as_str()
            .unwrap_or("")
            .replace('\\', "/")
            .ends_with("pkg/库/main.n"),
        "栈帧应指向导入模块：{response}"
    );
    continue_to_terminated(&mut adapter, &mut events);
    finish(adapter, &dir);
}

#[test]
fn legacy_lines_request_still_works() {
    let source = "\n[f]main\n旧接口命中\n尾\n";
    let (mut adapter, dir, program) = start("legacy", source);
    let (response, _) = adapter.request(
        "setBreakpoints",
        json!({"source": {"name": "词库.n", "path": program}, "lines": [3]}),
    );
    assert_eq!(
        response["body"]["breakpoints"][0]["verified"],
        json!(true),
        "旧 lines 请求应仍可用：{response}"
    );
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("breakpoint"), "{events:?}");
    continue_to_terminated(&mut adapter, &mut events);
    finish(adapter, &dir);
}

#[test]
fn function_breakpoint_resolves_to_first_executable_line() {
    let source = "\n[函数]目标 参数1\n输出：函数内%参数1%\n尾\n\n[f]main\n$目标 甲$\n输出：结束\n";
    let (mut adapter, dir, _program) = start("func", source);
    let (response, _) = adapter.request(
        "setFunctionBreakpoints",
        json!({"breakpoints": [{"name": "目标"}]}),
    );
    assert_eq!(
        response["success"],
        json!(true),
        "setFunctionBreakpoints 失败：{response}"
    );
    let items = response["body"]["breakpoints"].as_array().unwrap();
    assert_eq!(items[0]["verified"], json!(true), "函数断点应有效：{response}");
    assert_eq!(items[0]["line"], json!(3), "应落在函数体第一行：{response}");
    assert!(
        items[0]["source"]["path"]
            .as_str()
            .unwrap_or("")
            .contains("词库.n"),
        "应返回源文件路径：{response}"
    );

    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(
        stopped_reason(&events),
        Some("breakpoint"),
        "应停在函数内：{events:?}"
    );
    let (response, _) = adapter.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(
        response["body"]["stackFrames"][0]["line"],
        json!(3),
        "栈帧行号：{response}"
    );
    continue_to_terminated(&mut adapter, &mut events);
    finish(adapter, &dir);
}

#[test]
fn function_breakpoint_reports_missing_and_empty_names() {
    let source = "\n[f]main\n输出：没有目标\n";
    let (mut adapter, dir, _program) = start("func-missing", source);
    let (response, _) = adapter.request(
        "setFunctionBreakpoints",
        json!({"breakpoints": [{"name": "不存在"}, {"name": ""}]}),
    );
    assert_eq!(response["success"], json!(true), "{response}");
    let items = response["body"]["breakpoints"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{response}");
    assert_eq!(items[0]["verified"], json!(false));
    assert!(
        items[0]["message"].as_str().unwrap_or("").contains("找不到函数"),
        "{response}"
    );
    assert_eq!(items[1]["verified"], json!(false));
    assert!(
        items[1]["message"].as_str().unwrap_or("").contains("函数名不能为空"),
        "{response}"
    );

    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(
        stopped_reason(&events),
        None,
        "无效函数断点不应暂停：{events:?}"
    );
    finish(adapter, &dir);
}

#[test]
fn function_and_line_breakpoints_coexist() {
    let source = "\n[函数]目标 参数1\n输出：函数内%参数1%\n尾\n\n[f]main\n$目标 甲$\n输出：结束\n";
    let (mut adapter, dir, program) = start("func-merge", source);
    let (response, _) = adapter.request(
        "setFunctionBreakpoints",
        json!({"breakpoints": [{"name": "目标"}]}),
    );
    assert_eq!(response["body"]["breakpoints"][0]["verified"], json!(true), "{response}");

    let items = set_breakpoints(&mut adapter, &program, json!([{"line": 8}]));
    assert_eq!(items[0]["verified"], json!(true), "{items}");

    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(response["success"], json!(true));
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("breakpoint"), "先命中函数：{events:?}");
    let (response, _) = adapter.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(response["body"]["stackFrames"][0]["line"], json!(3), "{response}");

    let (response, extra) = adapter.request("continue", json!({"threadId": 1}));
    assert_eq!(response["success"], json!(true));
    events.extend(extra);
    events.extend(wait_stop_or_exit(&mut adapter));
    assert_eq!(stopped_reason(&events), Some("breakpoint"), "再命中行断点：{events:?}");
    let (response, _) = adapter.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(response["body"]["stackFrames"][0]["line"], json!(8), "{response}");

    continue_to_terminated(&mut adapter, &mut events);
    finish(adapter, &dir);
}
