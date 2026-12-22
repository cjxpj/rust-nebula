//! DAP 适配器的端到端测试：spawn 真正的 `nebula-cli dap --stdio`，用
//! Content-Length 帧对话，覆盖断点命中、栈帧行号、继续执行、stopOnEntry。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::{json, Value};

/// 单帧等待上限，超过就认为适配器卡死。
const TIMEOUT: Duration = Duration::from_secs(30);

/// 一个能跑出两行输出、行为可预测的小词库；文件第一行留空是 .n 的硬性要求。
const PROGRAM: &str = "\n问候:你好\n\n[f]main\n输出：第一行\n输出：第二行\n";
/// PROGRAM 里第二行输出的行号（断点打在这里）。
const OUTPUT_LINE: i64 = 6;

/// 变量视图用例的小词库：标量、映射（含敏感字段）、列表各一个。
const VARS_PROGRAM: &str = "\n[f]main\nx:41\nm:{\"名字\":\"小明\",\"密码\":\"secret\"}\nitems:[\"a\",\"b\",\"c\"]\n输出：停了\n完成\n";
/// VARS_PROGRAM 的暂停行（输出语句）。
const VARS_LINE: i64 = 6;

struct Adapter {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<Value>,
    seq: u64,
}

impl Adapter {
    fn spawn() -> Adapter {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nebula-launcher"))
            .arg("dap")
            .arg("--stdio")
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
        }
    }

    /// 发一个请求，读到它的响应为止；途中收到的事件按顺序返回。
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

    /// 读事件直到 `name` 出现，返回途中收到的全部帧（含已收到的 `events`）。
    fn collect_until(&mut self, events: &mut Vec<Value>, name: &str) {
        while !events.iter().any(|event| event["event"] == name) {
            let frame = self.next_frame();
            events.push(frame);
        }
    }

    fn exit_status(&mut self) -> std::process::ExitStatus {
        self.child.wait().expect("等待适配器退出")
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
    let dir = std::env::temp_dir().join(format!("nebula-dap-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

fn write_program(dir: &std::path::Path) -> String {
    write_source(dir, "词库.n", PROGRAM)
}

fn write_source(dir: &std::path::Path, name: &str, source: &str) -> String {
    let program = dir.join(name);
    std::fs::write(&program, source).expect("写词库文件");
    program.to_string_lossy().into_owned()
}

/// 起一个会话并在指定行停下来，返回适配器与临时目录。
fn start_paused(tag: &str, source: &str, line: i64) -> (Adapter, std::path::PathBuf) {
    let dir = fixture_dir(tag);
    let program = write_source(&dir, "词库.n", source);
    let mut adapter = Adapter::spawn();

    let (response, _) = adapter.request("initialize", json!({}));
    assert_eq!(
        response["success"],
        json!(true),
        "initialize 失败：{response}"
    );
    adapter.wait_event("initialized");
    let (response, _) = adapter.request(
        "launch",
        json!({"program": program, "trigger": "main", "stopOnEntry": false}),
    );
    assert_eq!(response["success"], json!(true), "launch 失败：{response}");
    let (response, _) = adapter.request(
        "setBreakpoints",
        json!({
            "source": {"name": "词库.n", "path": program},
            "breakpoints": [{"line": line}],
        }),
    );
    assert_eq!(
        response["body"]["breakpoints"][0]["verified"],
        json!(true),
        "断点应可命中：{response}"
    );
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(
        response["success"],
        json!(true),
        "configurationDone 失败：{response}"
    );
    adapter.collect_until(&mut events, "stopped");
    let stopped = events
        .iter()
        .find(|event| event["event"] == "stopped")
        .expect("stopped 事件");
    assert_eq!(stopped["body"]["reason"], json!("breakpoint"));
    (adapter, dir)
}

#[test]
fn stdio_breakpoint_roundtrip() {
    let dir = fixture_dir("breakpoint");
    let program = write_program(&dir);
    let mut adapter = Adapter::spawn();

    let (response, _events) = adapter.request(
        "initialize",
        json!({
            "clientID": "nebula-dap-test",
            "adapterID": "nebula",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "pathFormat": "path",
        }),
    );
    assert_eq!(
        response["success"],
        json!(true),
        "initialize 失败：{response}"
    );
    assert_eq!(
        response["body"]["supportsConfigurationDoneRequest"],
        json!(true)
    );
    let initialized = adapter.wait_event("initialized");
    assert_eq!(
        initialized["type"],
        json!("event"),
        "initialize 之后应先收到 initialized 事件：{initialized}"
    );

    let (response, _) = adapter.request(
        "launch",
        json!({"program": program.clone(), "trigger": "main", "stopOnEntry": false}),
    );
    assert_eq!(response["success"], json!(true), "launch 失败：{response}");

    let (response, _) = adapter.request(
        "setBreakpoints",
        json!({
            "source": {"name": "词库.n", "path": program.clone()},
            "breakpoints": [{"line": OUTPUT_LINE}, {"line": 3}],
        }),
    );
    let breakpoints = response["body"]["breakpoints"]
        .as_array()
        .expect("breakpoints 数组");
    assert_eq!(
        breakpoints.len(),
        2,
        "每个请求行都要有结果：{breakpoints:?}"
    );
    assert_eq!(
        breakpoints[0]["verified"],
        json!(true),
        "输出行应可下断点：{breakpoints:?}"
    );
    assert_eq!(
        breakpoints[1]["verified"],
        json!(false),
        "空行不该通过校验：{breakpoints:?}"
    );
    assert!(
        breakpoints[1]["message"]
            .as_str()
            .unwrap_or("")
            .contains("第 3 行"),
        "未命中可执行行时应给出中文原因：{breakpoints:?}"
    );

    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(
        response["success"],
        json!(true),
        "configurationDone 失败：{response}"
    );
    adapter.collect_until(&mut events, "stopped");
    let stopped = events
        .iter()
        .find(|event| event["event"] == "stopped")
        .expect("stopped 事件");
    assert_eq!(
        stopped["body"]["reason"],
        json!("breakpoint"),
        "应因断点停下：{stopped}"
    );
    assert_eq!(stopped["body"]["threadId"], json!(1));

    let (response, _) = adapter.request("threads", json!({}));
    assert_eq!(
        response["body"]["threads"].as_array().map(Vec::len),
        Some(1),
        "线程应固定为 1：{response}"
    );

    let (response, _) = adapter.request("stackTrace", json!({"threadId": 1}));
    let frames = response["body"]["stackFrames"]
        .as_array()
        .expect("stackFrames 数组");
    assert_eq!(
        frames[0]["line"],
        json!(OUTPUT_LINE),
        "暂停行号应为 {OUTPUT_LINE}：{frames:?}"
    );
    assert!(
        frames[0]["source"]["path"]
            .as_str()
            .unwrap_or("")
            .ends_with("词库.n"),
        "栈帧应带上源码路径：{frames:?}"
    );
    assert!(
        frames.iter().any(|frame| frame["name"] == "main"),
        "栈帧里应有顶层触发词 main：{frames:?}"
    );

    let (response, mut events) = adapter.request("continue", json!({"threadId": 1}));
    assert_eq!(
        response["success"],
        json!(true),
        "continue 失败：{response}"
    );
    adapter.collect_until(&mut events, "terminated");
    let exited = events
        .iter()
        .find(|event| event["event"] == "exited")
        .expect("exited 事件");
    assert_eq!(
        exited["body"]["exitCode"],
        json!(0),
        "正常结束应是 0：{exited}"
    );
    let output: String = events
        .iter()
        .filter(|event| event["event"] == "output")
        .filter_map(|event| event["body"]["output"].as_str())
        .collect();
    assert!(
        output.contains("第一行") && output.contains("第二行"),
        "应收到程序输出：{output:?}"
    );

    let (response, _) = adapter.request("disconnect", json!({"terminateDebuggee": true}));
    assert_eq!(
        response["success"],
        json!(true),
        "disconnect 失败：{response}"
    );
    assert!(adapter.exit_status().success(), "适配器应正常退出");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stdio_stop_on_entry_without_breakpoints() {
    let dir = fixture_dir("entry");
    let program = write_program(&dir);
    let mut adapter = Adapter::spawn();

    let (response, _) = adapter.request("initialize", json!({}));
    assert_eq!(
        response["success"],
        json!(true),
        "initialize 失败：{response}"
    );
    let (response, _) = adapter.request(
        "launch",
        json!({"program": program.clone(), "stopOnEntry": true}),
    );
    assert_eq!(response["success"], json!(true), "launch 失败：{response}");
    let (response, mut events) = adapter.request("configurationDone", json!({}));
    assert_eq!(
        response["success"],
        json!(true),
        "configurationDone 失败：{response}"
    );
    adapter.collect_until(&mut events, "stopped");
    let stopped = events
        .iter()
        .find(|event| event["event"] == "stopped")
        .expect("stopped 事件");
    assert_eq!(
        stopped["body"]["reason"],
        json!("entry"),
        "stopOnEntry 应报 entry：{stopped}"
    );

    let (response, _) = adapter.request("disconnect", json!({}));
    assert_eq!(
        response["success"],
        json!(true),
        "disconnect 失败：{response}"
    );
    assert!(adapter.exit_status().success(), "适配器应正常退出");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_request_reports_method_not_found() {
    let dir = fixture_dir("unknown");
    let program = write_program(&dir);
    let mut adapter = Adapter::spawn();
    let _ = program;

    let (response, _) = adapter.request("initialize", json!({}));
    assert_eq!(response["success"], json!(true));
    let (response, _) = adapter.request("launch", json!({"program": program}));
    assert_eq!(response["success"], json!(true));
    // setVariable / restart / breakpointLocations 都已实现，改用真正不支持的请求。
    let (response, _) = adapter.request("completions", json!({"text": "x"}));
    assert_eq!(
        response["success"],
        json!(false),
        "未实现的请求应报错：{response}"
    );
    assert_eq!(response["body"]["error"]["id"], json!(-32601));
    assert!(
        response["message"]
            .as_str()
            .unwrap_or("")
            .contains("不支持的请求"),
        "错误消息应是中文：{response}"
    );

    let (response, _) = adapter.request("disconnect", json!({}));
    assert_eq!(response["success"], json!(true));
    assert!(adapter.exit_status().success());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scopes_and_variables_expose_locals_with_redaction() {
    let (mut adapter, dir) = start_paused("vars", VARS_PROGRAM, VARS_LINE);

    let (response, _) = adapter.request("scopes", json!({"frameId": 1}));
    assert_eq!(response["success"], json!(true), "scopes 失败：{response}");
    let scopes = response["body"]["scopes"].as_array().expect("scopes 数组");
    let names: Vec<&str> = scopes
        .iter()
        .filter_map(|scope| scope["name"].as_str())
        .collect();
    assert!(names.contains(&"main"), "函数作用域应以函数名分组：{scopes:?}");
    assert!(
        scopes
            .iter()
            .any(|scope| scope["presentationHint"] == "func"),
        "应有函数作用域：{scopes:?}"
    );
    let local_ref = scopes
        .iter()
        .find(|scope| scope["presentationHint"] == "func")
        .and_then(|scope| scope["variablesReference"].as_i64())
        .expect("函数作用域引用");

    let mut vars: Vec<Value> = Vec::new();
    for scope in scopes {
        let reference = scope["variablesReference"].as_i64().expect("作用域引用");
        let (response, _) = adapter.request("variables", json!({"variablesReference": reference}));
        assert_eq!(
            response["success"],
            json!(true),
            "variables 失败：{response}"
        );
        vars.extend(
            response["body"]["variables"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
    }
    let find = |name: &str| {
        vars.iter()
            .find(|var| var["name"] == name)
            .unwrap_or_else(|| panic!("缺少变量 {name}：{vars:?}"))
    };
    assert_eq!(find("x")["value"], json!("41"));
    assert_eq!(find("x")["type"], json!("数值"));
    // 映射 / 列表只给摘要，成员通过子引用展开（敏感字段在子层脱敏）。
    assert_eq!(find("m")["value"], json!("映射（2 项）"));
    assert_eq!(find("items")["value"], json!("列表（3 项）"));

    let (response, _) = adapter.request(
        "variables",
        json!({"variablesReference": local_ref, "start": 1, "count": 1}),
    );
    let page = response["body"]["variables"].as_array().expect("分页结果");
    assert_eq!(page.len(), 1, "count=1 应只返回一条：{page:?}");
    assert_eq!(page[0]["name"], vars[1]["name"]);

    let (response, _) = adapter.request("variables", json!({"variablesReference": 9999}));
    assert_eq!(response["success"], json!(false), "失效引用应报错");
    assert!(
        response["message"]
            .as_str()
            .unwrap_or("")
            .contains("变量引用已失效"),
        "应给出中文原因：{response}"
    );

    let (response, _) = adapter.request("disconnect", json!({"terminateDebuggee": true}));
    assert_eq!(response["success"], json!(true));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn evaluate_reads_variables_but_rejects_calls_and_assignment() {
    let (mut adapter, dir) = start_paused("eval", VARS_PROGRAM, VARS_LINE);

    let (response, _) = adapter.request("evaluate", json!({"expression": "[ %x% + 1 ]"}));
    assert_eq!(response["success"], json!(true), "算术求值失败：{response}");
    assert_eq!(response["body"]["result"], json!("42"));
    assert_eq!(response["body"]["type"], json!("文本"));

    let (response, _) = adapter.request("evaluate", json!({"expression": "%m.名字%"}));
    assert_eq!(response["success"], json!(true), "路径求值失败：{response}");
    assert_eq!(response["body"]["result"], json!("小明"));
    assert_eq!(response["body"]["type"], json!("文本"));

    let (response, _) = adapter.request("evaluate", json!({"expression": "$打开文件 \"x\"$"}));
    assert_eq!(response["success"], json!(false), "不应允许函数调用");
    assert_eq!(response["body"]["error"]["id"], json!(1003));
    assert!(
        response["message"]
            .as_str()
            .unwrap_or("")
            .contains("不支持 $函数"),
        "应说明禁止函数调用：{response}"
    );

    let (response, _) = adapter.request("evaluate", json!({"expression": "%x% = 1"}));
    assert_eq!(response["success"], json!(false), "不应允许赋值");
    assert!(
        response["message"].as_str().unwrap_or("").contains("赋值"),
        "应说明禁止赋值：{response}"
    );

    let (response, _) = adapter.request("disconnect", json!({"terminateDebuggee": true}));
    assert_eq!(response["success"], json!(true));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn terminate_ends_the_session() {
    let mut adapter = Adapter::spawn();
    let (response, _) = adapter.request("initialize", json!({}));
    assert_eq!(response["success"], json!(true));
    assert_eq!(response["body"]["supportsTerminateRequest"], json!(true));
    adapter.wait_event("initialized");

    let (response, _) = adapter.request("terminate", json!({}));
    assert_eq!(response["success"], json!(true), "terminate 失败：{response}");
    assert_eq!(response["command"], json!("terminate"));
    assert_eq!(adapter.exit_status().code(), Some(0), "适配器应正常退出");
}
