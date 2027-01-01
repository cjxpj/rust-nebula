//! 面板「断点调试」的 WS→DAP 桥。
//!
//! `debug::enable()` 是进程级全局开关，直接在本进程开调试会拦停面板里其它并发请求。
//! 所以每个调试会话 spawn 一个当前可执行文件的 `--dap-stdio` 子进程，DAP 协议在
//! 子进程里跑；这里只做「WS 请求 ↔ DAP 帧」的翻译，并把事件攒起来给前端轮询。
//!
//! 前端把命令 JSON 转成十六进制字符串放进 `data.h`（`$...$` 参数按空格切分，
//! 直接传 JSON 会被拆坏），本模块解码后执行。

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};

use crate::runtime::core::value::Value;

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_EVENTS: usize = 200;
const MAX_VARS_DEPTH: usize = 3;
const MAX_VARS_PER_LEVEL: usize = 100;
const MAX_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct Shared {
    responses: HashMap<i64, Json>,
    events: VecDeque<Json>,
    output: String,
    finished: bool,
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    next_id: i64,
    shared: Arc<Mutex<Shared>>,
    program: PathBuf,
    source: String,
}

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
/// 默认用当前可执行文件（启动器已内置 `--dap-stdio`）；部署形态特殊或单测时可覆盖。
static ADAPTER_EXE: OnceLock<String> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Session>> {
    SESSION.get_or_init(|| Mutex::new(None))
}

pub fn set_adapter_exe(path: impl Into<String>) {
    let _ = ADAPTER_EXE.set(path.into());
}

fn adapter_exe() -> Result<PathBuf, String> {
    if let Some(path) = ADAPTER_EXE.get() {
        return Ok(PathBuf::from(path));
    }
    std::env::current_exe().map_err(|e| format!("取当前程序路径失败：{e}"))
}

fn mark_finished(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.finished = true;
    }
}

fn reader_loop(mut reader: BufReader<ChildStdout>, shared: Arc<Mutex<Shared>>) {
    loop {
        let mut length: Option<usize> = None;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    mark_finished(&shared);
                    return;
                }
                Ok(_) => {}
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                if length.is_some() {
                    break;
                }
                continue;
            }
            if let Some((name, value)) = trimmed.split_once(':') {
                if name.trim().eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse::<usize>().ok();
                }
            }
        }
        let Some(len) = length else {
            continue;
        };
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            mark_finished(&shared);
            return;
        }
        let Ok(message) = serde_json::from_slice::<Json>(&body) else {
            continue;
        };
        let kind = message.get("type").and_then(Json::as_str).unwrap_or("");
        let Ok(mut state) = shared.lock() else {
            return;
        };
        match kind {
            "response" => {
                if let Some(id) = message.get("request_seq").and_then(Json::as_i64) {
                    state.responses.insert(id, message);
                }
            }
            "event" => {
                let event = message.get("event").and_then(Json::as_str).unwrap_or("");
                if event == "output" {
                    if let Some(text) = message.pointer("/body/output").and_then(Json::as_str) {
                        state.output.push_str(text);
                    }
                }
                if event == "terminated" || event == "exited" {
                    state.finished = true;
                }
                state.events.push_back(message);
                while state.events.len() > MAX_EVENTS {
                    state.events.pop_front();
                }
            }
            _ => {}
        }
    }
}

fn write_frame(stdin: &mut ChildStdin, message: &Json) -> Result<(), String> {
    let body = serde_json::to_vec(message).map_err(|e| format!("DAP 帧序列化失败：{e}"))?;
    write!(stdin, "Content-Length: {}\r\n\r\n", body.len())
        .map_err(|e| format!("写 DAP 头失败：{e}"))?;
    stdin
        .write_all(&body)
        .map_err(|e| format!("写 DAP 正文失败：{e}"))?;
    stdin.flush().map_err(|e| format!("刷新 DAP 输出失败：{e}"))
}

fn send(session: &mut Session, command: &str, arguments: Json) -> Result<i64, String> {
    let id = session.next_id;
    session.next_id += 1;
    write_frame(
        &mut session.stdin,
        &json!({
            "seq": id,
            "id": id,
            "type": "request",
            "command": command,
            "arguments": arguments,
        }),
    )?;
    Ok(id)
}

fn wait_response(session: &Session, id: i64) -> Result<Json, String> {
    let deadline = Instant::now() + RESPONSE_TIMEOUT;
    loop {
        if let Ok(mut state) = session.shared.lock() {
            if let Some(response) = state.responses.remove(&id) {
                if !response
                    .get("success")
                    .and_then(Json::as_bool)
                    .unwrap_or(false)
                {
                    let message = response
                        .get("message")
                        .and_then(Json::as_str)
                        .or_else(|| {
                            response
                                .pointer("/body/error/format")
                                .and_then(Json::as_str)
                        })
                        .unwrap_or("DAP 请求失败");
                    return Err(message.to_string());
                }
                return Ok(response.get("body").cloned().unwrap_or_else(|| json!({})));
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("DAP 请求 {id} 超时"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn request(session: &mut Session, command: &str, arguments: Json) -> Result<Json, String> {
    let id = send(session, command, arguments)?;
    wait_response(session, id)
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "词库.n".to_string())
}

fn hex_decode(raw: &str) -> Result<Vec<u8>, String> {
    let text = raw.trim();
    if !text.len().is_multiple_of(2) || text.len() > MAX_PAYLOAD_BYTES {
        return Err("调试命令编码长度不合法".to_string());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let nib = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    for i in (0..bytes.len()).step_by(2) {
        let hi = nib(bytes[i]).ok_or("调试命令含非十六进制字符")?;
        let lo = nib(bytes[i + 1]).ok_or("调试命令含非十六进制字符")?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn start(args: &Json) -> Result<Json, String> {
    let mut guard = slot().lock().map_err(|_| "调试会话状态损坏".to_string())?;
    if guard.is_some() {
        return Err("已有调试会话在运行，请先停止".to_string());
    }
    let rel = args.get("path").and_then(Json::as_str).unwrap_or("").trim();
    if rel.is_empty() {
        return Err("缺少词库路径".to_string());
    }
    let full = super::debugrun::resolve_rel(rel)?;
    let content = match args.get("content").and_then(Json::as_str) {
        Some(text) => text.to_string(),
        None => std::fs::read_to_string(&full).map_err(|e| format!("词库读取失败：{e}"))?,
    };
    // 调试副本写到系统临时目录（exec_path 是真实文件路径），源码身份 sourcePath
    // 仍用请求里的 private/... 虚拟路径：`@/` 读写与相对引入都按数据目录解析，
    // 不往 private 下写临时文件，也不切进程工作目录。
    let source = full.to_string_lossy().to_string();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let temp =
        std::env::temp_dir().join(format!("nebula_debug_{}_{}.n", std::process::id(), stamp));
    std::fs::write(&temp, content.as_bytes()).map_err(|e| format!("写调试词库失败：{e}"))?;
    let program = temp.to_string_lossy().to_string();

    let exe = adapter_exe()?;
    let mut child = Command::new(exe)
        .arg("--dap-stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("启动 DAP 适配器失败：{e}")
        })?;
    let stdin = child.stdin.take().ok_or("DAP 适配器没有 stdin")?;
    let stdout = child.stdout.take().ok_or("DAP 适配器没有 stdout")?;
    let shared = Arc::new(Mutex::new(Shared::default()));
    let reader_shared = shared.clone();
    std::thread::spawn(move || reader_loop(BufReader::new(stdout), reader_shared));

    let mut session = Session {
        child,
        stdin,
        next_id: 1,
        shared,
        program: temp.clone(),
        source: source.clone(),
    };
    let boot = (|| -> Result<Json, String> {
        let _ = request(
            &mut session,
            "initialize",
            json!({ "clientID": "nebula-panel", "adapterID": "nebula" }),
        )?;
        let trigger = args
            .get("trigger")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("main");
        let stop_on_entry = args
            .get("stopOnEntry")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        request(
            &mut session,
            "launch",
            json!({
                "program": program,
                "sourcePath": source,
                "trigger": trigger,
                "stopOnEntry": stop_on_entry,
                "noDebug": false,
            }),
        )?;
        let lines: Vec<i64> = args
            .get("breakpoints")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Json::as_i64)
                    .filter(|n| *n > 0)
                    .collect()
            })
            .unwrap_or_default();
        if !lines.is_empty() {
            let specs: Vec<Json> = lines.iter().map(|line| json!({ "line": line })).collect();
            request(
                &mut session,
                "setBreakpoints",
                json!({
                    "source": { "name": file_name(&source), "path": source },
                    "lines": lines,
                    "breakpoints": specs,
                }),
            )?;
        }
        request(&mut session, "configurationDone", json!({}))?;
        Ok(json!({
            "ok": true,
            "program": program,
            "sourcePath": source,
            "trigger": trigger,
            "breakpoints": lines,
        }))
    })();
    if let Err(error) = boot {
        let _ = write_frame(
            &mut session.stdin,
            &json!({ "seq": session.next_id, "id": session.next_id, "type": "request", "command": "disconnect", "arguments": {} }),
        );
        let _ = session.child.kill();
        let _ = session.child.wait();
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    *guard = Some(session);
    boot
}

fn stop() -> Result<Json, String> {
    let mut guard = slot().lock().map_err(|_| "调试会话状态损坏".to_string())?;
    let Some(mut session) = guard.take() else {
        return Ok(json!({ "ok": true, "stopped": false }));
    };
    let id = session.next_id;
    let _ = write_frame(
        &mut session.stdin,
        &json!({
            "seq": id,
            "id": id,
            "type": "request",
            "command": "disconnect",
            "arguments": { "terminateDebuggee": true },
        }),
    );
    std::thread::sleep(Duration::from_millis(50));
    let _ = session.child.kill();
    let _ = session.child.wait();
    let _ = std::fs::remove_file(&session.program);
    Ok(json!({ "ok": true, "stopped": true }))
}

fn poll() -> Result<Json, String> {
    let guard = slot().lock().map_err(|_| "调试会话状态损坏".to_string())?;
    let Some(session) = guard.as_ref() else {
        return Ok(
            json!({ "ok": true, "active": false, "events": [], "finished": true, "output": "" }),
        );
    };
    let mut state = session
        .shared
        .lock()
        .map_err(|_| "调试会话状态损坏".to_string())?;
    let events: Vec<Json> = state.events.drain(..).collect();
    Ok(json!({
        "ok": true,
        "active": true,
        "events": events,
        "finished": state.finished,
        "output": state.output.clone(),
    }))
}

fn fetch_variables(
    session: &mut Session,
    reference: i64,
    depth: usize,
) -> Result<Vec<Json>, String> {
    if depth >= MAX_VARS_DEPTH || reference <= 0 {
        return Ok(Vec::new());
    }
    let body = request(
        session,
        "variables",
        json!({ "variablesReference": reference, "start": 0, "count": MAX_VARS_PER_LEVEL }),
    )?;
    let list = body
        .get("variables")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let child_ref = item
            .get("variablesReference")
            .and_then(Json::as_i64)
            .unwrap_or(0);
        let children = if child_ref > 0 && depth + 1 < MAX_VARS_DEPTH {
            fetch_variables(session, child_ref, depth + 1)?
        } else {
            Vec::new()
        };
        out.push(json!({
            "name": item.get("name").and_then(Json::as_str).unwrap_or(""),
            "v": item.get("value").and_then(Json::as_str).unwrap_or(""),
            "type": item.get("type").and_then(Json::as_str).unwrap_or(""),
            "children": children,
        }));
    }
    Ok(out)
}

/// 暂停时一次性取回「函数 / 文件作用域 / 库作用域」树 + 栈帧列表 + 当前行，前端调试侧栏直接用。
///
/// `frameId` 可选：侧栏点栈帧时带上，适配器目前所有帧共用同一份暂停现场，
/// 但仍然把选中的帧原样回传，前端据此高亮与显示行号。
fn scopes(args: &Json) -> Result<Json, String> {
    let mut guard = slot().lock().map_err(|_| "调试会话状态损坏".to_string())?;
    let Some(session) = guard.as_mut() else {
        return Err("没有活动的调试会话".to_string());
    };
    let stack = request(session, "stackTrace", json!({ "threadId": 1 }))?;
    let frames = stack
        .get("stackFrames")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let wanted = args.get("frameId").and_then(Json::as_i64);
    let selected = wanted
        .and_then(|id| {
            frames
                .iter()
                .find(|f| f.get("id").and_then(Json::as_i64) == Some(id))
        })
        .or_else(|| frames.first());
    let frame_id = selected
        .and_then(|f| f.get("id").and_then(Json::as_i64))
        .unwrap_or(1);
    let line = selected
        .and_then(|f| f.get("line").and_then(Json::as_i64))
        .unwrap_or(0);
    let summary: Vec<Json> = frames
        .iter()
        .map(|f| {
            json!({
                "id": f.get("id").and_then(Json::as_i64).unwrap_or(0),
                "name": f.get("name").and_then(Json::as_str).unwrap_or(""),
                "line": f.get("line").and_then(Json::as_i64).unwrap_or(0),
            })
        })
        .collect();
    let body = request(session, "scopes", json!({ "frameId": frame_id }))?;
    let raw = body
        .get("scopes")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let mut result = Vec::with_capacity(raw.len());
    for scope in raw {
        let reference = scope
            .get("variablesReference")
            .and_then(Json::as_i64)
            .unwrap_or(0);
        let vars = fetch_variables(session, reference, 0)?;
        result.push(json!({
            "key": scope.get("presentationHint").and_then(Json::as_str).unwrap_or(""),
            "name": scope.get("name").and_then(Json::as_str).unwrap_or(""),
            "note": Json::Null,
            "vars": vars,
        }));
    }
    Ok(json!({
        "ok": true,
        "scopes": result,
        "line": line,
        "frameId": frame_id,
        "frames": summary,
    }))
}

fn set_breakpoints(args: &Json) -> Result<Json, String> {
    let mut guard = slot().lock().map_err(|_| "调试会话状态损坏".to_string())?;
    let Some(session) = guard.as_mut() else {
        return Err("没有活动的调试会话".to_string());
    };
    let lines: Vec<i64> = args
        .get("breakpoints")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Json::as_i64)
                .filter(|n| *n > 0)
                .collect()
        })
        .unwrap_or_default();
    let specs: Vec<Json> = lines.iter().map(|line| json!({ "line": line })).collect();
    let source = session.source.clone();
    let body = request(
        session,
        "setBreakpoints",
        json!({
            "source": { "name": file_name(&source), "path": source },
            "lines": lines,
            "breakpoints": specs,
        }),
    )?;
    Ok(json!({ "ok": true, "body": body }))
}

fn simple(command: &str, args: &Json) -> Result<Json, String> {
    let mut guard = slot().lock().map_err(|_| "调试会话状态损坏".to_string())?;
    let Some(session) = guard.as_mut() else {
        return Err("没有活动的调试会话".to_string());
    };
    let mut params = args.clone();
    if let Some(object) = params.as_object_mut() {
        object.remove("action");
    }
    if matches!(
        command,
        "continue" | "pause" | "next" | "stepIn" | "stepOut"
    ) {
        if let Some(object) = params.as_object_mut() {
            object.entry("threadId").or_insert(json!(1));
        }
    }
    let body = request(session, command, params)?;
    Ok(json!({ "ok": true, "body": body }))
}

fn dispatch(action: &str, args: &Json) -> Result<Json, String> {
    match action {
        "start" => start(args),
        "stop" => stop(),
        "poll" => poll(),
        "scopes" => scopes(args),
        "setBreakpoints" => set_breakpoints(args),
        "continue" | "next" | "stepIn" | "stepOut" | "pause" | "evaluate" => simple(action, args),
        other => Err(format!("未知的调试命令：{other}")),
    }
}

/// 处理一条 WS 调试命令（入参是十六进制编码的 JSON），统一返回 JSON。
pub fn handle(raw: &str) -> Json {
    let result = hex_decode(raw)
        .map_err(|e| e.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
        .and_then(|text| {
            serde_json::from_str::<Json>(&text).map_err(|e| format!("调试命令不是合法 JSON：{e}"))
        })
        .and_then(|args| {
            let action = args
                .get("action")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            dispatch(&action, &args)
        });
    match result {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// 内置函数「调试会话」实现。
pub(crate) fn debug_session(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw = d.inputs.string(1);
    Ok(Value::Str(handle(&raw).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_decode_roundtrip_and_rejects_bad_input() {
        assert_eq!(
            hex_decode("7b2261223a317d").unwrap(),
            br#"{"a":1}"#.to_vec()
        );
        assert!(hex_decode("7b2261223a317").is_err());
        assert!(hex_decode("zz").is_err());
        assert!(hex_decode("").unwrap().is_empty());
    }

    #[test]
    fn unknown_action_is_reported() {
        let error = dispatch("nope", &json!({})).unwrap_err();
        assert!(error.contains("未知的调试命令"), "{error}");
    }
}
