//! DAP（Debug Adapter Protocol）调试适配器：只走标准输入输出。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{json, Value};

use crate::runtime::dict::runner;
use crate::toolkit::{coverage, debug};

/// 固定的线程 id：MVP 只调试一个执行线程。
const THREAD_ID: i64 = 1;
/// 事件线程轮询暂停现场的间隔。
const EVENT_POLL: Duration = Duration::from_millis(100);
/// launch 未给 trigger 时使用的默认触发词。
const DEFAULT_TRIGGER: &str = "main";
/// 请求失败但属于适配器内部错误。
const ERR_INTERNAL: i64 = -32603;
/// 不支持的请求。
const ERR_METHOD_NOT_FOUND: i64 = -32601;
/// 受限表达式求值失败（任务约定用 1003）。
const ERR_EVAL: i64 = 1003;

/// 从 stdin 读 DAP 帧、向 stdout 写 DAP 帧，直到客户端断开或发送 disconnect。
pub fn run_stdio() -> Result<(), String> {
    crate::init();
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let shared = Arc::new(Shared::new());
    loop {
        let Some(message) = read_message(&mut input)? else {
            break;
        };
        let outcome = handle(&shared, message);
        // 先写响应（含 initialized 事件），再启动执行线程，保证客户端先看到响应。
        shared.out.send_all(outcome.messages);
        if let Some(launch) = outcome.start {
            start_session(&shared, launch);
        }
        if outcome.exit {
            break;
        }
    }
    debug::disable();
    Ok(())
}

/// 一次请求处理的结果：要发送的帧、是否结束、是否启动调试会话。
#[derive(Default)]
struct Outcome {
    messages: Vec<Value>,
    exit: bool,
    start: Option<Launch>,
}

impl Outcome {
    fn reply(message: Value) -> Outcome {
        Outcome {
            messages: vec![message],
            ..Outcome::default()
        }
    }
}

/// 进程内共享状态：输出端（含 seq 分配）与协议状态。
struct Shared {
    out: Out,
    state: Mutex<State>,
}

impl Shared {
    fn new() -> Shared {
        Shared {
            out: Out::new(),
            state: Mutex::new(State::default()),
        }
    }
}

#[derive(Default)]
struct State {
    /// 当前调试会话（launch 成功后才有）。
    launch: Option<Launch>,
    /// 已登记但可能还没落到 debug 模块里的断点，按规范化路径索引。
    sources: std::collections::BTreeMap<String, PendingSource>,
    /// 函数断点：按名称解析到源文件的可执行行。
    function_breakpoints: Vec<FunctionBreakpoint>,
    /// 已经落到 debug 模块里的路径，用于增量清理不再需要的断点文件。
    applied_breakpoint_paths: BTreeSet<String>,
    /// configurationDone 是否已处理。
    configured: bool,
    /// 本会话的程序是否已结束。
    finished: bool,
    /// 客户端是否已断开。
    shutdown: bool,
    /// 最近一次暂停现场（栈帧只能从冻结的快照里取）。
    last_stop: Option<debug::StopEvent>,
    /// stopOnEntry 的首次暂停还没上报。
    entry_pending: bool,
    /// launch 之前 JIT 是否开启，用于会话结束后恢复。
    jit_prev: Option<bool>,
    /// 会话代数：每次 launch 自增，防止上一会话的线程往新会话里发事件。
    generation: u64,
    /// DAP 变量引用表：reference -> 该节点的子变量快照。
    var_refs: std::collections::HashMap<i64, Vec<debug::VarSnapshot>>,
    /// 变量引用归属的作用域（local / args / global）：只有作用域顶层可改写。
    var_scopes: std::collections::HashMap<i64, String>,
    /// 下一个可分配的变量引用；每次暂停或 launch 从 1 重新开始。
    next_var_ref: i64,
}

/// launch 解析出来的执行参数。
#[derive(Clone)]
struct Launch {
    /// 适配器实际读取的程序文件（系统临时目录里的调试副本，或真实词库文件）。
    exec_path: String,
    /// 源码身份路径：断点 key、`@/` 与相对导入都按它解析（可与 exec_path 不同）。
    source_path: String,
    /// 调试副本的源码文本；为 None 时按 exec_path 从磁盘读取。
    source_text: Option<String>,
    /// 主词库依赖的导入模块源文件（运行时登记路径，通常相对 app 目录），用于放行断点。
    imported_sources: Vec<String>,
    trigger: String,
    no_debug: bool,
    /// 首个可执行行前暂停；restart 时沿用。
    stop_on_entry: bool,
    generation: u64,
}

/// 一个源文件登记的断点（launch 之前登记的先放着，launch 时再落到 debug 里）。
#[derive(Clone)]
struct PendingSource {
    /// 客户端给的路径原文，用于 launch 时映射到实际执行路径。
    path: String,
    /// 通过可执行行校验与断点校验的规格。
    specs: Vec<debug::BreakpointSpec>,
}

/// 函数断点：名称在 launch 时解析到具体源文件与首个可执行行。
#[derive(Clone)]
struct FunctionBreakpoint {
    name: String,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
    /// 解析结果：(运行时路径, 行号)。launch 前为 None。
    target: Option<(String, i64)>,
}

/// 输出端：串行分配 seq 并写帧。
struct Out {
    seq: AtomicU64,
    writer: Mutex<io::Stdout>,
}

impl Out {
    fn new() -> Out {
        Out {
            seq: AtomicU64::new(0),
            writer: Mutex::new(io::stdout()),
        }
    }

    fn send_all(&self, messages: Vec<Value>) {
        if messages.is_empty() {
            return;
        }
        let mut writer = lock(&self.writer);
        for mut message in messages {
            let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(object) = message.as_object_mut() {
                object.insert("seq".to_string(), Value::from(seq));
            }
            // 写失败通常意味着客户端已经关掉管道，这里不再报错，读循环会跟着结束。
            let _ = write_message(&mut *writer, &message);
        }
    }

    fn event(&self, name: &str, body: Value) {
        self.send_all(vec![event_message(name, body)]);
    }
}

fn handle(shared: &Arc<Shared>, message: Value) -> Outcome {
    let Some(command) = message
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        // 客户端对我们事件的响应（没有 command）：忽略。
        return Outcome::default();
    };
    // DAP 规范里请求只有 `seq`，响应用 `request_seq` 回填它；面板 WS 桥额外带了 `id`。
    // 两者都接受，否则 VS Code 发来的请求会被当成通知丢弃，调试会话一直等到超时。
    let id = message
        .get("id")
        .filter(|id| !id.is_null())
        .or_else(|| message.get("seq").filter(|seq| !seq.is_null()))
        .cloned();
    let params = message.get("arguments").cloned().unwrap_or(Value::Null);
    let Some(id) = id else {
        // 通知：只关心 disconnect。
        if command == "disconnect" {
            shutdown(shared);
            return Outcome {
                exit: true,
                ..Outcome::default()
            };
        }
        return Outcome::default();
    };
    match command.as_str() {
        "initialize" => Outcome {
            messages: vec![
                response(&id, "initialize", initialize_capabilities()),
                event_message("initialized", json!({})),
            ],
            ..Outcome::default()
        },
        "launch" => handle_launch(shared, &id, &params),
        "restart" => handle_restart(shared, &id, &params),
        "setBreakpoints" => handle_set_breakpoints(shared, &id, &params),
        "setFunctionBreakpoints" => handle_set_function_breakpoints(shared, &id, &params),
        "breakpointLocations" => handle_breakpoint_locations(shared, &id, &params),
        "configurationDone" => handle_configuration_done(shared, &id),
        "threads" => Outcome::reply(response(
            &id,
            "threads",
            json!({
                "threads": [{"id": THREAD_ID, "name": "主线程"}],
            }),
        )),
        "stackTrace" => handle_stack_trace(shared, &id, &params),
        "scopes" => handle_scopes(shared, &id),
        "variables" => handle_variables(shared, &id, &params),
        "setVariable" => handle_set_variable(shared, &id, &params),
        "evaluate" => handle_evaluate(shared, &id, &params),
        "exceptionInfo" => handle_exception_info(shared, &id, &params),
        "continue" => {
            debug::resume();
            Outcome::reply(response(
                &id,
                "continue",
                json!({"allThreadsContinued": true}),
            ))
        }
        "next" | "stepIn" | "stepOut" => {
            let stepped = match command.as_str() {
                "next" => debug::step_over(),
                "stepIn" => debug::step_in(),
                _ => debug::step_out(),
            };
            if stepped {
                Outcome::reply(response(&id, command.as_str(), json!({})))
            } else {
                Outcome::reply(error_response(
                    &id,
                    command.as_str(),
                    ERR_INTERNAL,
                    "当前未暂停，无法单步；请先等待 stopped 事件",
                ))
            }
        }
        "pause" => {
            debug::pause();
            Outcome::reply(response(&id, "pause", json!({})))
        }
        "disconnect" => {
            shutdown(shared);
            Outcome {
                messages: vec![response(&id, "disconnect", json!({}))],
                exit: true,
                ..Outcome::default()
            }
        }
        "terminate" => {
            shutdown(shared);
            Outcome {
                messages: vec![response(&id, "terminate", json!({}))],
                exit: true,
                ..Outcome::default()
            }
        }
        "setExceptionBreakpoints" => handle_set_exception_breakpoints(&id, &params),
        other => Outcome::reply(error_response(
            &id,
            other,
            ERR_METHOD_NOT_FOUND,
            &format!("不支持的请求：{other}"),
        )),
    }
}

/// 解析并装载一次执行参数：launch 与 restart 共用。
///
/// 负责 debug 状态复位、异常过滤器保留、当前 launch 记录与断点重放；不产生任何
/// 协议响应，由调用方决定回 launch 还是 restart。
fn begin_launch(shared: &Arc<Shared>, params: &Value) -> Result<Launch, String> {
    let program = params
        .get("program")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|program| !program.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "launch 缺少 program 参数（.n 词库文件路径）".to_string())?;
    let trigger = params
        .get("trigger")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|trigger| !trigger.is_empty())
        .unwrap_or(DEFAULT_TRIGGER)
        .to_string();
    let stop_on_entry = params
        .get("stopOnEntry")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let no_debug = params
        .get("noDebug")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
        .map(PathBuf::from);
    // 普通引入只在程序目录的 `pkg/` 下解析：显式给 `cwd` 时把它当程序目录，便于从项目根调试。
    if let Some(cwd) = cwd.as_deref() {
        crate::base::paths::set_program_dir(&cwd.to_string_lossy());
    }
    let exec_path = resolve_program(&program, cwd.as_deref())?;
    // 调试副本在系统临时目录时，客户端额外传 sourcePath：适配器只从 program
    // 指向的真实副本读文本，源码身份仍按 private/... 解析，`@/` 与相对引入不变。
    let source_path = params
        .get("sourcePath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(display_path)
        .unwrap_or_else(|| exec_path.clone());
    let source_text = if source_path != exec_path {
        std::fs::read_to_string(&exec_path).ok()
    } else {
        None
    };
    // 预编译一次只为拿到导入模块路径，用于放行这些源文件上的断点；失败时由
    // 执行线程给出正式错误，这里不拦截 launch。
    let imported_sources = if no_debug {
        Vec::new()
    } else {
        match &source_text {
            Some(text) => runner::NebulaDic::from_text(&source_path, text)
                .data
                .deps
                .keys()
                .cloned()
                .collect(),
            None => runner::NebulaDic::from_file(&exec_path)
                .map(|dic| dic.data.deps.keys().cloned().collect())
                .unwrap_or_default(),
        }
    };

    // reset 会清掉断点与异常过滤器：断点由 reapply_breakpoints 恢复，过滤器必须自己留住，
    // 否则 restart / 二次 launch 之后异常断点会静默失效。
    let filters = debug::exception_filters();
    debug::reset();
    debug::set_exception_filters(filters);
    let generation = {
        let mut state = lock(&shared.state);
        state.generation += 1;
        state.generation
    };
    let launch = Launch {
        exec_path,
        source_path,
        source_text,
        imported_sources,
        trigger,
        no_debug,
        stop_on_entry,
        generation,
    };
    {
        let mut state = lock(&shared.state);
        state.launch = Some(launch.clone());
        state.configured = false;
        state.finished = false;
        state.last_stop = None;
        state.var_refs.clear();
        state.var_scopes.clear();
        state.next_var_ref = 1;
        state.entry_pending = false;
        state.jit_prev = None;
        // 函数断点的目标路径属于上一次会话，重新解析。
        for bp in &mut state.function_breakpoints {
            bp.target = None;
        }
    }
    if !no_debug {
        let previous = jit_set_enabled(false);
        lock(&shared.state).jit_prev = Some(previous);
        debug::enable();
        if stop_on_entry {
            lock(&shared.state).entry_pending = true;
            debug::pause();
        }
    }
    reapply_breakpoints(shared);
    Ok(launch)
}

fn handle_launch(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    match begin_launch(shared, params) {
        Ok(_) => Outcome::reply(response(id, "launch", json!({}))),
        Err(message) => Outcome::reply(error_response(id, "launch", ERR_INTERNAL, &message)),
    }
}

/// DAP restart：沿用上次 launch 参数（可用 arguments 覆盖），换一代重新执行。
fn handle_restart(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let previous = lock(&shared.state).launch.clone();
    let Some(previous) = previous else {
        return Outcome::reply(error_response(
            id,
            "restart",
            ERR_INTERNAL,
            "尚未 launch，无法重启调试会话",
        ));
    };
    let mut config = json!({
        "program": previous.exec_path,
        "sourcePath": previous.source_path,
        "trigger": previous.trigger,
        "noDebug": previous.no_debug,
        "stopOnEntry": previous.stop_on_entry,
    });
    if let Some(arguments) = params.get("arguments").and_then(Value::as_object) {
        for (key, value) in arguments {
            config[key] = value.clone();
        }
    }
    match begin_launch(shared, &config) {
        Ok(launch) => {
            // restart 之后客户端不会再发 configurationDone。
            lock(&shared.state).configured = true;
            Outcome {
                messages: vec![response(id, "restart", json!({}))],
                exit: false,
                start: Some(launch),
            }
        }
        Err(message) => Outcome::reply(error_response(id, "restart", ERR_INTERNAL, &message)),
    }
}

fn handle_configuration_done(shared: &Arc<Shared>, id: &Value) -> Outcome {
    let launch = lock(&shared.state).launch.clone();
    let Some(launch) = launch else {
        return Outcome::reply(error_response(
            id,
            "configurationDone",
            ERR_INTERNAL,
            "尚未收到 launch 请求",
        ));
    };
    {
        let mut state = lock(&shared.state);
        if state.configured {
            return Outcome::reply(error_response(
                id,
                "configurationDone",
                ERR_INTERNAL,
                "configurationDone 重复发送",
            ));
        }
        state.configured = true;
    }
    Outcome {
        messages: vec![response(id, "configurationDone", json!({}))],
        exit: false,
        start: Some(launch),
    }
}

fn handle_set_breakpoints(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let source = params.get("source").cloned().unwrap_or_else(|| json!({}));
    let source_path = source
        .get("path")
        .and_then(Value::as_str)
        .or_else(|| source.get("name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string);
    let Some(source_path) = source_path else {
        return Outcome::reply(error_response(
            id,
            "setBreakpoints",
            ERR_INTERNAL,
            "setBreakpoints 缺少 source.path",
        ));
    };
    let requested = requested_breakpoints(params);
    let source_reply = json!({"name": file_name(&source_path), "path": source_path});
    let launch = lock(&shared.state).launch.clone();
    let mut items: Vec<Option<Value>> = Vec::with_capacity(requested.len());

    if let Some(launch) = launch.as_ref() {
        if !source_allowed(&source_path, launch) {
            let reason = format!("只支持主词库及其导入模块源文件（{source_path} 不在允许范围）");
            for spec in &requested {
                items.push(Some(json!({
                    "verified": false,
                    "line": spec.line,
                    "source": source_reply.clone(),
                    "message": reason.clone(),
                })));
            }
            return Outcome::reply(response(
                id,
                "setBreakpoints",
                json!({"breakpoints": collect_items(items)}),
            ));
        }
    }

    // 运行时行事件带的是词库登记路径（导入模块通常是 private/xxx.n 这样的
    // 相对路径），而客户端给的是绝对路径；登记断点前统一解析成运行时路径。
    let registered_path = launch
        .as_ref()
        .and_then(|launch| resolve_registered_path(&source_path, launch))
        .unwrap_or_else(|| source_path.clone());

    if requested.is_empty() {
        store_source(shared, &source_path, Vec::new());
        debug::set_breakpoint_specs(&registered_path, &[]);
        reapply_breakpoints(shared);
        return Outcome::reply(response(
            id,
            "setBreakpoints",
            json!({"breakpoints": collect_items(items)}),
        ));
    }

    let text_override = launch
        .as_ref()
        .filter(|launch| same_file(&source_path, &launch.source_path))
        .and_then(|launch| launch.source_text.as_deref());
    let executable = match source_executable_lines(&source_path, text_override) {
        Ok(executable) => executable,
        Err(error) => {
            for spec in &requested {
                items.push(Some(json!({
                    "verified": false,
                    "line": spec.line,
                    "source": source_reply.clone(),
                    "message": error.clone(),
                })));
            }
            return Outcome::reply(response(
                id,
                "setBreakpoints",
                json!({"breakpoints": collect_items(items)}),
            ));
        }
    };

    let mut valid_specs = Vec::new();
    let mut valid_indexes = Vec::new();
    for (index, spec) in requested.iter().enumerate() {
        if spec.line > 0 && executable.contains(&spec.line) {
            items.push(None);
            valid_indexes.push(index);
            valid_specs.push(spec.clone());
        } else {
            items.push(Some(json!({
                "verified": false,
                "line": spec.line,
                "source": source_reply.clone(),
                "message": format!("第 {} 行不是可执行行（空行、注释或导入库里的行）", spec.line),
            })));
        }
    }

    let results = debug::set_breakpoint_specs(&registered_path, &valid_specs);
    let mut verified_specs = Vec::new();
    for ((index, spec), result) in valid_indexes.into_iter().zip(valid_specs).zip(results) {
        match result {
            Ok(_) => {
                items[index] = Some(json!({
                    "verified": true,
                    "line": spec.line,
                    "source": source_reply.clone(),
                }));
                verified_specs.push(spec);
            }
            Err(message) => {
                items[index] = Some(json!({
                    "verified": false,
                    "line": spec.line,
                    "source": source_reply.clone(),
                    "message": message,
                }));
            }
        }
    }
    store_source(shared, &source_path, verified_specs);
    // 行断点要重新和函数断点合并，并清掉不再需要的文件。
    reapply_breakpoints(shared);

    Outcome::reply(response(
        id,
        "setBreakpoints",
        json!({"breakpoints": collect_items(items)}),
    ))
}

fn collect_items(items: Vec<Option<Value>>) -> Vec<Value> {
    items.into_iter().flatten().collect()
}

fn handle_set_exception_breakpoints(id: &Value, params: &Value) -> Outcome {
    let mut filters = debug::ExceptionFilters::default();
    if let Some(list) = params.get("filters").and_then(Value::as_array) {
        for filter in list.iter().filter_map(Value::as_str) {
            match filter {
                "all" => filters.all = true,
                "uncaught" => filters.uncaught = true,
                other => {
                    if let Some(kind) = other.strip_prefix("type:") {
                        if !kind.is_empty() {
                            filters.types.push(kind.to_string());
                        }
                    }
                }
            }
        }
    }
    debug::set_exception_filters(filters);
    Outcome::reply(response(
        id,
        "setExceptionBreakpoints",
        json!({"breakpoints": []}),
    ))
}

/// 已 launch 时限制断点只能下在主词库及其导入模块上；launch 前先不拦截。
fn source_allowed(source: &str, launch: &Launch) -> bool {
    same_file(source, &launch.source_path)
        || launch
            .imported_sources
            .iter()
            .any(|path| same_file(source, path))
        || same_parent(source, &launch.source_path)
}

fn same_parent(left: &str, right: &str) -> bool {
    match (Path::new(left).parent(), Path::new(right).parent()) {
        (Some(a), Some(b)) => {
            normalize_path(&a.to_string_lossy()) == normalize_path(&b.to_string_lossy())
        }
        _ => false,
    }
}

fn handle_stack_trace(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let thread_id = params
        .get("threadId")
        .and_then(Value::as_i64)
        .unwrap_or(THREAD_ID);
    if thread_id != THREAD_ID {
        return Outcome::reply(error_response(
            id,
            "stackTrace",
            ERR_INTERNAL,
            &format!("未知线程：{thread_id}（只支持线程 {THREAD_ID}）"),
        ));
    }
    let (stop, trigger) = {
        let state = lock(&shared.state);
        (
            state.last_stop.clone(),
            state
                .launch
                .as_ref()
                .map(|launch| launch.trigger.clone())
                .unwrap_or_else(|| DEFAULT_TRIGGER.to_string()),
        )
    };
    let frames = match stop {
        Some(stop) => stack_frames(&stop, &trigger),
        None => Vec::new(),
    };
    Outcome::reply(response(
        id,
        "stackTrace",
        json!({
            "stackFrames": frames,
            "totalFrames": frames.len(),
        }),
    ))
}

fn handle_scopes(shared: &Arc<Shared>, id: &Value) -> Outcome {
    let stop = lock(&shared.state).last_stop.clone();
    let Some(stop) = stop else {
        return Outcome::reply(error_response(
            id,
            "scopes",
            ERR_INTERNAL,
            "当前没有暂停现场：请先等到 stopped 事件",
        ));
    };
    let mut state = lock(&shared.state);
    state.var_refs.clear();
    state.var_scopes.clear();
    state.next_var_ref = 1;
    let mut scopes = Vec::new();
    for scope in &stop.scopes {
        let reference = state.next_var_ref;
        state.next_var_ref += 1;
        state.var_refs.insert(reference, scope.vars.clone());
        state.var_scopes.insert(reference, scope.key.clone());
        scopes.push(json!({
            "name": scope.name.clone(),
            "presentationHint": scope.key.clone(),
            "variablesReference": reference,
            "expensive": false,
        }));
    }
    Outcome::reply(response(id, "scopes", json!({"scopes": scopes})))
}

fn handle_variables(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let reference = params
        .get("variablesReference")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let start = params
        .get("start")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0) as usize;
    let count = params.get("count").and_then(Value::as_i64).unwrap_or(0);
    let per_level = crate::host::settings::dap_vars_max_per_level();
    let mut state = lock(&shared.state);
    let vars = match state.var_refs.get(&reference) {
        Some(vars) => vars.clone(),
        None => {
            return Outcome::reply(error_response(
                id,
                "variables",
                ERR_INTERNAL,
                "变量引用已失效：请重新请求 scopes，或继续运行后再次暂停",
            ))
        }
    };
    let total = vars.len();
    let limit = if count > 0 {
        (count as usize).min(per_level)
    } else {
        per_level
    };
    let end = start.saturating_add(limit).min(total);
    let mut variables = Vec::new();
    if start < total {
        for var in &vars[start..end] {
            let mut entry = json!({
                "name": var.name.clone(),
                "value": display_value(var),
                "type": var.type_name.clone(),
                "variablesReference": 0,
            });
            if var.has_children && !var.children.is_empty() {
                let child_ref = state.next_var_ref;
                state.next_var_ref += 1;
                state.var_refs.insert(child_ref, var.children.clone());
                entry["variablesReference"] = json!(child_ref);
            }
            variables.push(entry);
        }
    }
    Outcome::reply(response(id, "variables", json!({"variables": variables})))
}

/// 变量展示文本：把「脱敏 / 深度上限」等中文提示附在值后面，客户端无需另开字段。
fn display_value(var: &debug::VarSnapshot) -> String {
    match &var.note {
        Some(note) => format!("{}（{}）", var.shown, note),
        None => var.shown.clone(),
    }
}

fn handle_evaluate(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let expression = params
        .get("expression")
        .and_then(Value::as_str)
        .unwrap_or("");
    if lock(&shared.state).last_stop.is_none() {
        return Outcome::reply(error_response(
            id,
            "evaluate",
            ERR_EVAL,
            "当前没有暂停现场：请先等到 stopped 事件",
        ));
    }
    match debug::evaluate_on_paused(expression, Duration::from_secs(5)) {
        Ok(outcome) => Outcome::reply(response(
            id,
            "evaluate",
            json!({
                "result": outcome.text,
                "type": outcome.type_name,
                "variablesReference": 0,
            }),
        )),
        Err(message) => Outcome::reply(error_response(id, "evaluate", ERR_EVAL, &message)),
    }
}

/// 改写作用域里的变量。只支持「函数 / 文件作用域 / 库作用域」的顶层变量：展开后的成员
/// 没有独立作用域归属，跨线程按路径改写风险过高，明确报错比静默改错好。
fn handle_set_variable(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let reference = params
        .get("variablesReference")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let value = params.get("value").and_then(Value::as_str).unwrap_or("");
    let scope = lock(&shared.state).var_scopes.get(&reference).cloned();
    let Some(scope) = scope else {
        return Outcome::reply(error_response(
            id,
            "setVariable",
            ERR_INTERNAL,
            "这个变量不能直接改写：只能修改「函数 / 文件作用域 / 库作用域」里的顶层变量",
        ));
    };
    if lock(&shared.state).last_stop.is_none() {
        return Outcome::reply(error_response(
            id,
            "setVariable",
            ERR_INTERNAL,
            "当前没有暂停现场：请先等到 stopped 事件",
        ));
    }
    match debug::set_variable_on_paused(&scope, name, value, Duration::from_secs(5)) {
        Ok(snapshot) => {
            // 同步刷新快照，客户端紧接着重新拉 variables 时能立即看到新值。
            if let Some(list) = lock(&shared.state).var_refs.get_mut(&reference) {
                if let Some(entry) = list.iter_mut().find(|item| item.name.as_str() == name) {
                    *entry = snapshot.clone();
                }
            }
            Outcome::reply(response(
                id,
                "setVariable",
                json!({
                    "value": display_value(&snapshot),
                    "type": snapshot.type_name,
                    "variablesReference": 0,
                }),
            ))
        }
        Err(message) => Outcome::reply(error_response(id, "setVariable", ERR_INTERNAL, &message)),
    }
}

/// 异常断点命中后客户端的追问：给出异常类型、文本与捕获状态。
fn handle_exception_info(shared: &Arc<Shared>, id: &Value, _params: &Value) -> Outcome {
    let stop = lock(&shared.state).last_stop.clone();
    let Some(exception) = stop.and_then(|stop| stop.exception) else {
        return Outcome::reply(error_response(
            id,
            "exceptionInfo",
            ERR_INTERNAL,
            "当前暂停不是异常断点",
        ));
    };
    Outcome::reply(response(
        id,
        "exceptionInfo",
        json!({
            "exceptionId": exception.kind,
            "description": exception.text,
            "breakMode": if exception.caught { "always" } else { "unhandled" },
            "details": {
                "message": exception.text,
                "typeName": exception.kind,
                "stackTrace": exception.stack.iter().map(|frame| frame.text()).collect::<Vec<_>>(),
            },
        }),
    ))
}

/// 列出某段行区间里可下断点的位置（编辑器用它把断点吸附到可执行行）。
fn handle_breakpoint_locations(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let source = params.get("source").cloned().unwrap_or_else(|| json!({}));
    let path = source
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let Some(path) = path else {
        return Outcome::reply(error_response(
            id,
            "breakpointLocations",
            ERR_INTERNAL,
            "breakpointLocations 缺少 source.path",
        ));
    };
    let line = params.get("line").and_then(Value::as_i64).unwrap_or(1).max(1);
    let end_line = params
        .get("endLine")
        .and_then(Value::as_i64)
        .unwrap_or(line)
        .max(line);
    let launch = lock(&shared.state).launch.clone();
    let text_override = launch
        .as_ref()
        .filter(|launch| same_file(path, &launch.source_path))
        .and_then(|launch| launch.source_text.as_deref());
    match source_executable_lines(path, text_override) {
        Ok(lines) => {
            let breakpoints: Vec<Value> = lines
                .range(line..=end_line)
                .map(|line| json!({"line": line, "column": 1}))
                .collect();
            Outcome::reply(response(
                id,
                "breakpointLocations",
                json!({"breakpoints": breakpoints}),
            ))
        }
        Err(message) => {
            Outcome::reply(error_response(id, "breakpointLocations", ERR_INTERNAL, &message))
        }
    }
}

/// 把暂停现场翻译成 DAP 栈帧：内层函数帧在前，顶层触发词最后。
///
/// 解释器只记录“暂停在哪一行”，所以所有帧都指向暂停行；没有变量视图时选中外层
/// 帧除了高亮同一行之外没有别的效果。
fn stack_frames(stop: &debug::StopEvent, trigger: &str) -> Vec<Value> {
    let source = json!({"name": file_name(&stop.path), "path": display_path(&stop.path)});
    let mut frames = Vec::new();
    let mut next_id = 1i64;
    for frame in stop.frames.iter().rev() {
        frames.push(json!({
            "id": next_id,
            "name": frame.name,
            "source": source.clone(),
            "line": stop.line,
            "column": 1,
        }));
        next_id += 1;
    }
    frames.push(json!({
        "id": next_id,
        "name": trigger,
        "source": source,
        "line": stop.line,
        "column": 1,
    }));
    frames
}

/// 一次 setFunctionBreakpoints 请求里的函数名与可选条件。
struct RequestedFunction {
    name: String,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
}

fn optional_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn requested_breakpoints(params: &Value) -> Vec<debug::BreakpointSpec> {
    let mut specs = Vec::new();
    if let Some(breakpoints) = params.get("breakpoints").and_then(Value::as_array) {
        for breakpoint in breakpoints {
            specs.push(debug::BreakpointSpec {
                line: breakpoint.get("line").and_then(Value::as_i64).unwrap_or(0),
                condition: optional_text(breakpoint.get("condition")),
                hit_condition: optional_text(breakpoint.get("hitCondition")),
                log_message: optional_text(breakpoint.get("logMessage")),
            });
        }
        return specs;
    }
    if let Some(list) = params.get("lines").and_then(Value::as_array) {
        for line in list.iter().filter_map(Value::as_i64) {
            specs.push(debug::BreakpointSpec {
                line,
                condition: None,
                hit_condition: None,
                log_message: None,
            });
        }
    }
    specs
}

fn requested_function_breakpoints(params: &Value) -> Vec<RequestedFunction> {
    let mut out = Vec::new();
    if let Some(breakpoints) = params.get("breakpoints").and_then(Value::as_array) {
        for breakpoint in breakpoints {
            out.push(RequestedFunction {
                name: breakpoint
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                condition: optional_text(breakpoint.get("condition")),
                hit_condition: optional_text(breakpoint.get("hitCondition")),
                log_message: optional_text(breakpoint.get("logMessage")),
            });
        }
    }
    out
}

fn handle_set_function_breakpoints(shared: &Arc<Shared>, id: &Value, params: &Value) -> Outcome {
    let launch = lock(&shared.state).launch.clone();
    let requested = requested_function_breakpoints(params);
    let mut items = Vec::with_capacity(requested.len());
    let mut stored = Vec::with_capacity(requested.len());

    for req in requested {
        if req.name.is_empty() {
            items.push(json!({"verified": false, "message": "函数名不能为空"}));
            continue;
        }
        let Some(launch) = launch.as_ref() else {
            items.push(json!({
                "verified": false,
                "message": format!("尚未 launch，无法定位函数 {}", req.name),
            }));
            // launch 之后再解析；launch 时会重新计算 target。
            stored.push(FunctionBreakpoint {
                name: req.name,
                condition: req.condition,
                hit_condition: req.hit_condition,
                log_message: req.log_message,
                target: None,
            });
            continue;
        };
        match resolve_function_target(&req.name, launch) {
            Ok((path, line)) => {
                items.push(json!({
                    "verified": true,
                    "line": line,
                    "source": {"name": file_name(&path), "path": display_path(&path)},
                }));
                stored.push(FunctionBreakpoint {
                    name: req.name,
                    condition: req.condition,
                    hit_condition: req.hit_condition,
                    log_message: req.log_message,
                    target: Some((path, line)),
                });
            }
            Err(message) => {
                items.push(json!({"verified": false, "message": message}));
            }
        }
    }

    lock(&shared.state).function_breakpoints = stored;
    reapply_breakpoints(shared);

    Outcome::reply(response(
        id,
        "setFunctionBreakpoints",
        json!({"breakpoints": items}),
    ))
}

/// 用 coverage 的可执行行集合校验断点。词库要编译一次，失败时给出中文原因。
fn source_executable_lines(path: &str, text_override: Option<&str>) -> Result<BTreeSet<i64>, String> {
    let text = match text_override {
        Some(text) => text.to_string(),
        None => std::fs::read_to_string(path)
            .map_err(|error| format!("无法读取源码文件：{error}"))?,
    };
    // 编译失败（panic）时只回一句话：能下断点的行拿不到。
    let lines = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dic = runner::NebulaDic::from_text(path, &text);
        coverage::executable_lines(&dic.data, &text)
    }));
    lines.map_err(|_| "源码无法解析，断点暂时无法校验".to_string())
}

fn store_source(shared: &Arc<Shared>, path: &str, specs: Vec<debug::BreakpointSpec>) {
    lock(&shared.state).sources.insert(
        normalize_path(path),
        PendingSource {
            path: path.to_string(),
            specs,
        },
    );
}

/// 把所有已登记的断点（行断点 + 函数断点）合并后落到 debug 模块。
///
/// 行断点按源文件保存；函数断点在 launch 后解析到具体文件的第一个可执行行。
/// 每次重排都只重设本函数管理的路径，已被移除的文件用 `clear_breakpoints_for`
/// 清掉，避免误伤其它路径的命中计数。
fn reapply_breakpoints(shared: &Arc<Shared>) {
    let (launch, sources, mut functions, previous) = {
        let state = lock(&shared.state);
        (
            state.launch.clone(),
            state.sources.values().cloned().collect::<Vec<_>>(),
            state.function_breakpoints.clone(),
            state.applied_breakpoint_paths.clone(),
        )
    };

    let mut map: BTreeMap<String, Vec<debug::BreakpointSpec>> = BTreeMap::new();
    for source in sources {
        if source.specs.is_empty() {
            continue;
        }
        let path = launch
            .as_ref()
            .and_then(|launch| resolve_registered_path(&source.path, launch))
            .unwrap_or_else(|| source.path.clone());
        map.entry(path).or_default().extend(source.specs);
    }
    for bp in &mut functions {
        if bp.target.is_none() {
            bp.target = launch
                .as_ref()
                .and_then(|launch| resolve_function_target(&bp.name, launch).ok());
        }
        if let Some((path, line)) = &bp.target {
            map.entry(path.clone())
                .or_default()
                .push(debug::BreakpointSpec {
                    line: *line,
                    condition: bp.condition.clone(),
                    hit_condition: bp.hit_condition.clone(),
                    log_message: bp.log_message.clone(),
                });
        }
    }
    // 同一行只保留一条：显式行断点先入表，优先于函数断点。
    for specs in map.values_mut() {
        let mut seen = BTreeSet::new();
        specs.retain(|spec| seen.insert(spec.line));
    }

    for path in &previous {
        if !map.contains_key(path) {
            debug::clear_breakpoints_for(path);
        }
    }
    for (path, specs) in &map {
        debug::set_breakpoint_specs(path, specs);
    }
    lock(&shared.state).applied_breakpoint_paths = map.keys().cloned().collect();
}

/// 把函数名解析成 (运行时路径, 第一个可执行行)。
///
/// 只搜索主词库与 launch 时登记的导入模块；同名函数按主词库优先。
fn resolve_function_target(name: &str, launch: &Launch) -> Result<(String, i64), String> {
    let mut candidates = vec![launch.source_path.clone()];
    for source in &launch.imported_sources {
        if !candidates.iter().any(|path| same_file(path, source)) {
            candidates.push(source.clone());
        }
    }
    for path in candidates {
        let text = if same_file(&path, &launch.source_path) {
            match &launch.source_text {
                Some(text) => text.clone(),
                None => match std::fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(_) => continue,
                },
            }
        } else {
            match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(_) => continue,
            }
        };
        let Ok(executable) = source_executable_lines(&path, Some(&text)) else {
            continue;
        };
        let headers: Vec<i64> = text
            .lines()
            .enumerate()
            .filter(|(_, line)| crate::lang::syntax::parse_entry_head(line).is_some())
            .map(|(index, _)| index as i64 + 1)
            .collect();
        for (index, line) in text.lines().enumerate() {
            let Some(head) = crate::lang::syntax::parse_entry_head(line) else {
                continue;
            };
            let display = if head.class.is_empty() {
                head.name.clone()
            } else {
                format!("{}.{}", head.class, head.name)
            };
            if display != name && head.name != name {
                continue;
            }
            let header = index as i64 + 1;
            let next = headers
                .iter()
                .find(|&&line| line > header)
                .copied()
                .unwrap_or(i64::MAX);
            if let Some(found) = executable.range((header + 1)..next).next() {
                return Ok((path, *found));
            }
            return Err(format!("函数 {name} 没有可执行行（只有头部或空函数体）"));
        }
    }
    Err(format!("找不到函数 {name}（只搜索主词库与导入模块）"))
}

fn resolve_registered_path(path: &str, launch: &Launch) -> Option<String> {
    if same_file(path, &launch.source_path) {
        return Some(launch.source_path.clone());
    }
    launch
        .imported_sources
        .iter()
        .find(|candidate| same_file(path, candidate))
        .cloned()
}

fn resolve_program(program: &str, cwd: Option<&Path>) -> Result<String, String> {
    let raw = PathBuf::from(program);
    let candidate = if raw.is_absolute() {
        raw
    } else if let Some(cwd) = cwd {
        cwd.join(raw)
    } else {
        raw
    };
    if !candidate.is_file() {
        return Err(format!("找不到程序文件：{program}"));
    }
    let full = std::fs::canonicalize(&candidate)
        .map_err(|error| format!("无法解析程序路径 {program}：{error}"))?;
    // Windows canonicalize 会加 \\?\ 前缀；词库导入按 app 目录做相对化，带前缀会
    // 让 to_app_rel 失败，进而把同目录库判成绝对路径越界。这里统一去掉前缀。
    Ok(display_path(&full.to_string_lossy()))
}

/// 一次调试会话：事件线程 + 执行线程都从这里起来（都不在协议主线程上）。
fn start_session(shared: &Arc<Shared>, launch: Launch) {
    let generation = launch.generation;
    let events = shared.clone();
    let _ = std::thread::Builder::new()
        .name("nebula-dap-events".to_string())
        .spawn(move || event_loop(events, generation));
    let exec = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("nebula-dap-exec".to_string())
        .spawn(move || run_program(exec, launch));
    if spawned.is_err() {
        shared.out.event(
            "output",
            json!({"category": "stderr", "output": "无法创建执行线程\n"}),
        );
        shared.out.event("exited", json!({"exitCode": 1}));
        shared.out.event("terminated", json!({}));
    }
}

/// 每 100ms 看一眼有没有新的暂停现场，转成 stopped 事件。
///
/// debug::wait_stopped 在停止时立刻返回旧的 last_stop，所以用 stats().stops 当
/// 代数去重：只有停下的次数变化才上报。
fn event_loop(shared: Arc<Shared>, generation: u64) {
    let mut last_stops = 0;
    loop {
        // 日志点不暂停，命中后立即把消息送给编辑器。
        flush_logs(&shared);
        {
            let state = lock(&shared.state);
            if state.generation != generation || state.finished || state.shutdown {
                break;
            }
        }
        let Some(stop) = debug::wait_stopped(EVENT_POLL) else {
            continue;
        };
        // paused 之前的日志点消息要先于 stopped 事件到达客户端。
        flush_logs(&shared);
        let stops = debug::stats().stops;
        if stops == last_stops {
            continue;
        }
        last_stops = stops;
        let entry = {
            let mut state = lock(&shared.state);
            state.last_stop = Some(stop.clone());
            state.var_refs.clear();
            state.next_var_ref = 1;
            let entry = state.entry_pending;
            state.entry_pending = false;
            entry
        };
        let (reason, description) = if entry {
            (
                "entry",
                format!("暂停在 {}:{}", display_path(&stop.path), stop.line),
            )
        } else {
            match stop.reason {
                debug::StoppedReason::Breakpoint => (
                    "breakpoint",
                    format!("命中断点 {}:{}", display_path(&stop.path), stop.line),
                ),
                debug::StoppedReason::Step => (
                    "step",
                    format!("暂停在 {}:{}", display_path(&stop.path), stop.line),
                ),
                debug::StoppedReason::Pause => (
                    "pause",
                    format!("暂停在 {}:{}", display_path(&stop.path), stop.line),
                ),
                debug::StoppedReason::Exception => (
                    "exception",
                    format!("异常暂停在 {}:{}", display_path(&stop.path), stop.line),
                ),
            }
        };
        let mut body = json!({
            "reason": reason,
            "threadId": THREAD_ID,
            "allThreadsStopped": true,
            "description": description,
        });
        if let Some(exception) = stop.exception.as_ref() {
            // 自定义字段：编辑器不认也没关系，人能看到异常文本。
            body["text"] = json!(exception.text);
            body["exception"] = json!({
                "kind": exception.kind,
                "text": exception.text,
                "caught": exception.caught,
                "stack": exception.stack.iter().map(|f| f.text()).collect::<Vec<_>>(),
            });
        }
        shared.out.event("stopped", body);
    }
}

fn flush_logs(shared: &Arc<Shared>) {
    for log in debug::take_logs() {
        shared.out.event(
            "output",
            json!({
                "category": "console",
                "output": format!("{}\n", log.text),
                "source": {"name": file_name(&log.path), "path": log.path},
                "line": log.line,
            }),
        );
    }
}

/// 加载调试目标：系统临时副本用内存文本编译，源码身份仍走 source_path。
fn load_launch_dic(launch: &Launch) -> Result<runner::NebulaDic, String> {
    match &launch.source_text {
        Some(text) => Ok(runner::NebulaDic::from_text(&launch.source_path, text)),
        None => runner::NebulaDic::from_file(&launch.exec_path).map_err(|e| e.to_string()),
    }
}

/// 执行线程：加载词库、跑触发词、把输出与结束事件发回去。
fn run_program(shared: Arc<Shared>, launch: Launch) {
    let (output, exit_code) = match load_launch_dic(&launch) {
        Ok(dic) => (runner::dic_run(&dic, &launch.trigger), 0),
        Err(error) => (format!("无法加载词库：{error}"), 1),
    };
    {
        let state = lock(&shared.state);
        if state.generation != launch.generation || state.shutdown {
            return;
        }
    }
    // 日志点可能落在最后一行：必须在 finished/exited 之前送出。
    flush_logs(&shared);
    if !output.is_empty() {
        shared
            .out
            .event("output", json!({"category": "stdout", "output": output}));
    }
    // 触发词返回不等于进程结束：库启动的 HTTP / WS 服务还在监听时继续跑，等最后一个
    // 服务停止再收尾；否则调试会话立刻 terminated，编辑器会顺手把服务进程一起结束。
    if has_running_servers() {
        shared.out.event(
            "output",
            json!({
                "category": "console",
                "output": "触发词已执行完，服务器仍在运行；停止调试会话即结束服务。\n",
            }),
        );
        let monitor = shared.clone();
        let generation = launch.generation;
        let no_debug = launch.no_debug;
        let _ = std::thread::Builder::new()
            .name("nebula-dap-servers".to_string())
            .spawn(move || wait_servers_then_finish(monitor, generation, no_debug, exit_code));
        return;
    }
    finish_session(&shared, launch.generation, launch.no_debug, exit_code);
}

/// 当前进程里是否还有 HTTP / WS 服务在监听。
fn has_running_servers() -> bool {
    std::panic::catch_unwind(|| crate::net::http::all().iter().any(|server| server.is_running()))
        .unwrap_or(false)
}

/// 等服务器全部停止后收尾；会话被停掉（generation 变化 / shutdown）则直接退出。
fn wait_servers_then_finish(shared: Arc<Shared>, generation: u64, no_debug: bool, exit_code: i32) {
    let mut idle = 0;
    loop {
        {
            let state = lock(&shared.state);
            if state.generation != generation || state.shutdown {
                return;
            }
        }
        if has_running_servers() {
            idle = 0;
        } else {
            idle += 1;
            // 和启动器一致：连续几轮确认没有监听再退出，避免刚要启动的服务被误判。
            if idle >= 3 {
                finish_session(&shared, generation, no_debug, exit_code);
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// 结束调试会话：补发剩余日志、关闭调试钩子并上报 exited / terminated。
fn finish_session(shared: &Arc<Shared>, generation: u64, no_debug: bool, exit_code: i32) {
    {
        let mut state = lock(&shared.state);
        if state.generation != generation || state.shutdown {
            return;
        }
        state.finished = true;
    }
    flush_logs(shared);
    if !no_debug {
        debug::disable();
    }
    restore_jit(shared);
    shared.out.event("exited", json!({"exitCode": exit_code}));
    shared.out.event("terminated", json!({}));
}

fn restore_jit(shared: &Arc<Shared>) {
    let previous = lock(&shared.state).jit_prev.take();
    if let Some(previous) = previous {
        jit_set_enabled(previous);
    }
}

fn shutdown(shared: &Arc<Shared>) {
    let mut state = lock(&shared.state);
    state.shutdown = true;
    state.finished = true;
}

#[cfg(feature = "jit")]
fn jit_set_enabled(enabled: bool) -> bool {
    let previous = crate::runtime::exec::jit::enabled();
    crate::runtime::exec::jit::set_enabled(enabled);
    previous
}

#[cfg(not(feature = "jit"))]
fn jit_set_enabled(_enabled: bool) -> bool {
    // 没编译 jit 特性时解释器本来就不走 JIT，无需切换。
    false
}

fn initialize_capabilities() -> Value {
    json!({
        "supportsConfigurationDoneRequest": true,
        "supportsConditionalBreakpoints": true,
        "supportsHitConditionalBreakpoints": true,
        "supportsFunctionBreakpoints": true,
        "supportsEvaluateForHovers": true,
        "supportsSetVariable": true,
        "supportsRestartRequest": true,
        "supportsExceptionInfoRequest": true,
        "supportsBreakpointLocationsRequest": true,
        "supportsTerminateRequest": true,
        "supportsLoadedSourcesRequest": false,
        "supportsDelayedStackTraceLoading": false,
        "supportsSteppingGranularity": false,
        "supportsLogPoints": true,
        "exceptionBreakpointFilters": [
            {"filter": "all", "label": "全部异常", "description": "含 try 内已捕获的异常"},
            {"filter": "uncaught", "label": "未捕获异常", "description": "只暂停没有被捕获的异常"},
            {"filter": "type:运行时", "label": "运行时错误", "description": "按类型过滤：运行时"},
            {"filter": "type:类型", "label": "类型错误", "description": "按类型过滤：类型"}
        ],
    })
}

fn response(id: &Value, command: &str, body: Value) -> Value {
    json!({
        "type": "response",
        "request_seq": id,
        "success": true,
        "command": command,
        "body": body,
    })
}

fn error_response(id: &Value, command: &str, code: i64, message: &str) -> Value {
    json!({
        "type": "response",
        "request_seq": id,
        "success": false,
        "command": command,
        "message": message,
        "body": {"error": {"id": code, "format": message}},
    })
}

fn event_message(name: &str, body: Value) -> Value {
    json!({"type": "event", "event": name, "body": body})
}

/// 路径规范化：统一斜杠、去掉 Windows 扩展长度前缀、Windows 下忽略大小写。
fn normalize_path(path: &str) -> String {
    let mut normalized = path.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("//?/UNC/") {
        normalized = format!("//{rest}");
    } else if let Some(rest) = normalized.strip_prefix("//?/") {
        normalized = rest.to_string();
    } else if let Some(rest) = normalized.strip_prefix("//./") {
        normalized = rest.to_string();
    }
    while normalized.contains("//") {
        if normalized.starts_with("//") {
            let rest = normalized[2..].replace("//", "/");
            normalized = format!("//{rest}");
            break;
        }
        normalized = normalized.replace("//", "/");
    }
    if normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if cfg!(windows) {
        normalized = normalized.to_lowercase();
    }
    normalized
}

/// 展示给编辑器的路径：只去掉扩展长度前缀，保留原始大小写与分隔符。
fn display_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\\\?\\UNC\\") {
        return format!("\\\\{rest}");
    }
    if let Some(rest) = path.strip_prefix("\\\\?\\") {
        return rest.to_string();
    }
    path.to_string()
}

fn same_file(left: &str, right: &str) -> bool {
    if normalize_path(left) == normalize_path(right) {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => {
            normalize_path(&left.to_string_lossy()) == normalize_path(&right.to_string_lossy())
        }
        _ => false,
    }
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn read_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("读取 DAP 头失败：{error}"))?;
        if read == 0 {
            if content_length.is_some() {
                return Err("DAP 帧在头部之后意外结束".to_string());
            }
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| format!("DAP 头 Content-Length 无效：{value}"))?,
                );
            }
        }
    }
    let length = content_length.ok_or_else(|| "DAP 帧缺少 Content-Length 头".to_string())?;
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| format!("读取 DAP 正文失败：{error}"))?;
    let message =
        serde_json::from_slice(&body).map_err(|error| format!("DAP 正文不是合法 JSON：{error}"))?;
    Ok(Some(message))
}

fn write_message<W: Write>(writer: &mut W, message: &Value) -> Result<(), String> {
    let body =
        serde_json::to_vec(message).map_err(|error| format!("DAP 消息无法序列化：{error}"))?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())
        .map_err(|error| format!("写 DAP 头失败：{error}"))?;
    writer
        .write_all(&body)
        .map_err(|error| format!("写 DAP 正文失败：{error}"))?;
    writer
        .flush()
        .map_err(|error| format!("刷新 DAP 输出失败：{error}"))?;
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let message = json!({"seq": 7, "type": "request", "command": "initialize"});
        let mut buffer = Vec::new();
        write_message(&mut buffer, &message).expect("写帧");
        let mut reader = BufReader::new(buffer.as_slice());
        let decoded = read_message(&mut reader).expect("读帧").expect("有帧");
        assert_eq!(decoded, message);
        assert!(read_message(&mut reader).expect("读到结尾").is_none());
    }

    #[test]
    fn request_without_id_uses_seq() {
        let shared = Arc::new(Shared::new());
        let outcome = handle(
            &shared,
            json!({"seq": 42, "type": "request", "command": "initialize", "arguments": {}}),
        );
        let response = outcome
            .messages
            .iter()
            .find(|message| message.get("type") == Some(&json!("response")))
            .expect("应该有 initialize 响应");
        assert_eq!(response["request_seq"], json!(42));
        assert_eq!(response["command"], json!("initialize"));
    }

    #[test]
    fn normalize_strips_windows_prefix() {
        let normalized = normalize_path("\\\\?\\C:\\工作\\词库.n");
        assert!(!normalized.contains('?'));
        assert!(normalized.ends_with("工作/词库.n"));
        assert_eq!(display_path("\\\\?\\C:\\工作\\词库.n"), "C:\\工作\\词库.n");
    }

    #[test]
    fn stack_frames_use_cached_frames() {
        let stop = debug::StopEvent {
            reason: debug::StoppedReason::Breakpoint,
            path: "C:/demo/词库.n".to_string(),
            line: 12,
            depth: 2,
            // debug 的帧表按“外层先进、内层后进”排列。
            frames: vec![
                debug::FrameInfo {
                    id: 1,
                    name: "外层".to_string(),
                    depth: 1,
                },
                debug::FrameInfo {
                    id: 2,
                    name: "内层".to_string(),
                    depth: 2,
                },
            ],
            scopes: Vec::new(),
            exception: None,
        };
        let frames = stack_frames(&stop, "main");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0]["name"], "内层");
        assert_eq!(frames[1]["name"], "外层");
        assert_eq!(frames[2]["name"], "main");
        assert_eq!(frames[0]["line"], 12);
    }
}
