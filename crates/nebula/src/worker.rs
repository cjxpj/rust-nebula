//! 执行器子进程隔离 worker：把子词库的加载与执行放进独立进程，父进程只收发放行过的 JSON。
//!
//! 协议（stdin / stdout 各一行 JSON）：
//! - 请求：`{ id, source, path, trigger, args, timeout_ms, allow_paths }`，source 与 path 二选一；
//! - 响应：`{ id, ok, output, error }`，id 原样回显，便于父进程把响应匹配回请求。
//!
//! 同一协议支持两种运行方式：
//! - 单次模式（默认）：父进程写一行请求并关闭 stdin，worker 执行一次后退出；
//! - 常驻模式（额外带参数 POOL_FLAG）：逐行读请求、逐行写响应，直到 stdin 关闭才退出，
//!   供父进程的 worker 池复用。常驻进程同一时刻只执行一个请求，请求之间重置沙箱
//!   允许路径、不保留变量表；进程级的库缓存/全局状态则会被后续请求看到。
//!
//! 任何错误都以响应文本返回，不让 panic 冒泡到 stdout 之外；请求上限 8 MiB，输出上限 1 MiB。
//! 隔离只解决「执行器把词库放进新进程」，不等价于能力代理：文件与网络仍由 worker 自身
//! 沙箱与操作系统账户约束（详见 docs/1-内置函数/22-词库执行器.md）。
//!
//! 本模块只在非 wasm 目标编译：wasm 没有真实子进程与标准输入输出。

use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::value::{Val, Value};

/// 隐藏命令行参数：父进程用它把同一个可执行文件切换成 worker 模式（不是面向用户的子命令）。
pub const WORKER_FLAG: &str = "--nebula-internal=exec-worker";
/// 隐藏命令行参数：与 WORKER_FLAG 同时出现时进入常驻（池）模式，逐行收发直到 stdin 关闭。
pub const POOL_FLAG: &str = "--pool";
/// 请求（含结尾换行）最大字节数。
pub const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;
/// 响应中输出文本的最大字节数，超出部分截断并追加提示。
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// 请求未给出超时（0）时使用的默认值，与父进程默认超时一致。
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// 单次执行的状态：执行中。
const RUN_RUNNING: u8 = 0;
/// 单次执行的状态：看门狗已置取消。
const RUN_CANCELLED: u8 = 1;
/// 单次执行的状态：词库已返回。
const RUN_FINISHED: u8 = 2;

/// 一条执行请求。source / path 二选一，其余字段都可省略。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerRequest {
    /// 请求编号：池模式由父进程分配，worker 在响应里原样回显；单次模式恒为 0。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub id: u64,
    /// 内联源码；与 path 二选一。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// 词库文件路径；与 source 二选一。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// 触发词；空表示 main。
    #[serde(default)]
    pub trigger: String,
    /// 变量名 → 标量值，对应执行器「设置变量」；只接受字符串/整数/浮点/布尔。
    #[serde(default)]
    pub args: serde_json::Map<String, serde_json::Value>,
    /// 执行超时毫秒数；0 表示使用默认值。
    #[serde(default)]
    pub timeout_ms: u64,
    /// 允许访问的文件路径前缀；空表示不额外限制。
    #[serde(default)]
    pub allow_paths: Vec<String>,
    /// 是否启用路径/网络沙箱；缺省（旧协议）视为 true。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_sandbox: Option<bool>,
    /// 是否启用函数黑白名单；缺省（旧协议）视为 true。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub func_sandbox: Option<bool>,
    /// 函数黑名单；None 表示不覆盖 worker 侧默认值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub func_block: Option<Vec<String>>,
    /// 函数白名单；None 表示不覆盖 worker 侧默认值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub func_allow: Option<Vec<String>>,
}

/// 一条执行响应。ok 为 false 时 output 为空、error 为中文错误文本。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerResponse {
    /// 对应请求的编号；单次模式恒为 0，不写进 JSON。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub id: u64,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub error: String,
}

impl WorkerResponse {
    fn success(output: String) -> WorkerResponse {
        WorkerResponse {
            id: 0,
            ok: true,
            output,
            error: String::new(),
        }
    }

    fn failure(error: impl Into<String>) -> WorkerResponse {
        WorkerResponse {
            id: 0,
            ok: false,
            output: String::new(),
            error: error.into(),
        }
    }
}

/// worker 进程入口：校验隐藏参数，按单次或常驻模式读请求、写响应，返回进程退出码。
///
/// 退出码只表示「协议有没有正常收尾」：0 表示响应都已写出（即使 ok 为 false）或
/// 常驻模式读到 EOF，非 0 表示连协议响应都无法写，父进程按协议错误处理。
pub fn worker_main() -> i32 {
    if !std::env::args().any(|a| a == WORKER_FLAG) {
        // 直接运行 worker 二进制不是受支持的用法：不读 stdin，避免被误当服务。
        eprintln!("nebula-worker：执行器隔离子进程，由引擎以 {WORKER_FLAG} 启动，请勿直接运行。");
        return 2;
    }
    if std::env::args().any(|a| a == POOL_FLAG) {
        return resident_main();
    }
    let payload = match read_request_line() {
        Ok(p) => p,
        Err(e) => return write_response(&WorkerResponse::failure(e)),
    };
    let request: WorkerRequest = match serde_json::from_str(&payload) {
        Ok(r) => r,
        Err(e) => return write_response(&WorkerResponse::failure(format!("请求解析失败：{e}"))),
    };
    let response = execute(&request);
    write_response(&response)
}

/// 常驻模式：逐行读请求、逐行写响应，直到 stdin 关闭（父进程回收）。
///
/// 请求按到达顺序串行执行，响应 id 与请求一致；空行忽略，超长或非 UTF-8 请求
/// 视为协议失配，写一条错误响应后退出，避免后续字节流继续错位。
fn resident_main() -> i32 {
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    loop {
        let payload = match read_pool_line(&mut reader) {
            Ok(Some(text)) => text,
            Ok(None) => return 0,
            Err(e) => return write_response(&WorkerResponse::failure(e)),
        };
        let response = match serde_json::from_str::<WorkerRequest>(&payload) {
            Ok(request) => {
                let mut response = execute(&request);
                response.id = request.id;
                response
            }
            // 请求无法解析时不带 id：父进程会按协议错误丢弃这个 worker。
            Err(e) => WorkerResponse::failure(format!("请求解析失败：{e}")),
        };
        if write_response(&response) != 0 {
            return 1;
        }
    }
}

/// 从 stdin 读第一行 JSON；超过上限、非 UTF-8、空请求都转为中文错误文本。
fn read_request_line() -> Result<String, String> {
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    let mut limited = (&mut lock).take((MAX_REQUEST_BYTES + 1) as u64);
    let mut buf = Vec::new();
    limited
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取请求失败：{e}"))?;
    if buf.len() > MAX_REQUEST_BYTES {
        return Err(request_too_large());
    }
    // 父进程写完一行后关闭 stdin；只取第一行，忽略尾随内容。
    let text = decode_request_line(&buf)?;
    if text.is_empty() {
        return Err("请求为空".to_string());
    }
    Ok(text)
}

/// 常驻模式读一行请求：EOF 返回 None，空行跳过，超长/非 UTF-8 报错。
fn read_pool_line(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    loop {
        let mut buf = Vec::new();
        let n = reader
            .by_ref()
            .take((MAX_REQUEST_BYTES + 1) as u64)
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("读取请求失败：{e}"))?;
        if n == 0 {
            return Ok(None);
        }
        if buf.len() > MAX_REQUEST_BYTES {
            return Err(request_too_large());
        }
        let text = decode_request_line(&buf)?;
        if text.is_empty() {
            // 空行不是请求：常驻进程继续等下一行。
            continue;
        }
        return Ok(Some(text));
    }
}

/// 一行原始字节 → UTF-8 请求文本（去掉换行与首尾空白）。
fn decode_request_line(buf: &[u8]) -> Result<String, String> {
    let end = buf.iter().position(|b| *b == b'\n').unwrap_or(buf.len());
    let text =
        String::from_utf8(buf[..end].to_vec()).map_err(|_| "请求不是 UTF-8 文本".to_string())?;
    Ok(text.trim_end_matches('\r').trim().to_string())
}

fn request_too_large() -> String {
    format!(
        "请求超过上限（{} MiB）",
        MAX_REQUEST_BYTES / (1024 * 1024)
    )
}

/// 0 不写进 JSON：单次模式保持旧协议的字节形态，池模式才带 id。
fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// 把一条请求执行成响应：加载词库、注入变量、限时执行、截断输出。
fn execute(req: &WorkerRequest) -> WorkerResponse {
    let has_source = !req.source.is_empty();
    let has_path = !req.path.is_empty();
    if has_source == has_path {
        return WorkerResponse::failure("请求必须且只能提供 source 或 path");
    }
    // 每轮都重置 worker 的全局沙箱：常驻进程会连续处理多个请求，上一个请求的
    // 允许路径绝不能泄漏给下一个请求。空列表表示父进程没有可下发的策略，不额外收紧。
    let path_sandbox = req.path_sandbox.unwrap_or(true);
    let mut sb = crate::sandbox::Sandbox::default();
    if path_sandbox && !req.allow_paths.is_empty() {
        sb.enabled = true;
        sb.allow_paths = req.allow_paths.clone();
    }
    crate::sandbox::set_sandbox(sb);
    crate::init();
    let mut dic = if has_source {
        crate::runner::NebulaDic::from_text("执行", &req.source)
    } else {
        match crate::runner::NebulaDic::from_file(&req.path) {
            Ok(d) => d,
            Err(e) => return WorkerResponse::failure(format!("加载词库失败：{}", e.message)),
        }
    };
    {
        // 沙箱开关必须落在本次加载的编译产物上；共享产物无法安全改写，直接失败关闭。
        let Some(bv) = Arc::get_mut(&mut dic.data) else {
            return WorkerResponse::failure(
                "执行器：子词库编译产物被共享，无法应用沙箱与函数黑白名单",
            );
        };
        bv.sandbox = path_sandbox;
        bv.func_sandbox = req.func_sandbox.unwrap_or(true) && path_sandbox;
        if bv.func_sandbox {
            if let Some(block) = &req.func_block {
                bv.sandbox_funcs = block.iter().cloned().collect();
            }
            if let Some(allow) = &req.func_allow {
                bv.sandbox_allow = allow.iter().cloned().collect();
            }
        } else {
            bv.sandbox_funcs.clear();
            bv.sandbox_allow.clear();
        }
    }
    let p = Val::arc();
    for (name, value) in &req.args {
        let Some(v) = json_scalar_to_value(value) else {
            return WorkerResponse::failure(format!("参数 {name} 不是标量，无法跨进程传递"));
        };
        p.set(name, v);
    }
    let trigger = if req.trigger.trim().is_empty() {
        crate::model::MAIN_TRIGGER
    } else {
        req.trigger.trim()
    };
    let timeout_ms = if req.timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        req.timeout_ms
    };
    let cancel = crate::runner::RunCancel::new();
    // 看门狗只置取消标志，解释器在下一个检查点退出；父进程仍按同一超时 kill 兜底。
    // 常驻模式下执行结束就结束看门狗，不会给每个请求留下一个休眠到超时的线程。
    // 运行状态用一次原子交换裁决「谁先到」：看门狗先置取消才算超时，词库先返回
    // 就算成功，避免结束边界上偶发假超时。
    let state = Arc::new(AtomicU8::new(RUN_RUNNING));
    let watchdog = cancel.clone();
    let watcher_state = state.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            if watcher_state.load(Ordering::Relaxed) != RUN_RUNNING {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if watcher_state
            .compare_exchange(
                RUN_RUNNING,
                RUN_CANCELLED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            watchdog.cancel();
        }
    });
    let output = crate::runner::dic_run_with_p_cancel(&dic, trigger, p, &cancel);
    let cancelled = state.swap(RUN_FINISHED, Ordering::SeqCst) == RUN_CANCELLED;
    if cancelled {
        return WorkerResponse::failure(format!("执行超时（{timeout_ms} ms）"));
    }
    WorkerResponse::success(limit_output(output))
}

/// 输出超过 1 MiB 时按 UTF-8 边界截断并追加提示，避免父进程管道无限增长。
fn limit_output(mut text: String) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text;
    }
    let mut end = MAX_OUTPUT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n[执行器隔离：输出超过 1 MiB，已截断]");
    text
}

/// JSON 标量 → 词库值；数组/对象/类等复合值无法跨进程原样传递，返回 None。
fn json_scalar_to_value(value: &serde_json::Value) -> Option<Value> {
    match value {
        serde_json::Value::Null => Some(Value::Str(String::new())),
        serde_json::Value::Bool(b) => Some(Value::Bool(*b)),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(Value::Int)
            .or_else(|| n.as_f64().map(Value::Float)),
        serde_json::Value::String(s) => Some(Value::Str(s.clone())),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => None,
    }
}

/// 把响应写成一行 JSON 并刷新 stdout；返回进程退出码。
fn write_response(response: &WorkerResponse) -> i32 {
    let mut line = serde_json::to_string(response).unwrap_or_else(|_| {
        "{\"ok\":false,\"output\":\"\",\"error\":\"响应序列化失败\"}".to_string()
    });
    line.push('\n');
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    match lock.write_all(line.as_bytes()).and_then(|_| lock.flush()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}
