use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use indexmap::IndexMap;

use crate::base::error::EngineError;
#[cfg(target_os = "android")]
use crate::runtime::core::inputs::Args;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{BuildValue, DicClass, FuncBox, NasFunc};
#[cfg(not(target_arch = "wasm32"))]
use crate::host::process;
use crate::runtime::dict::runner::{dic_run, NebulaDic};
use crate::runtime::core::value::{DicVal, Val, Value};

struct CmdState {
    program: String,
    args: Vec<String>,
    shell: bool,
    command_text: String,
    dir: Option<String>,
    env: Vec<String>,
    decoder: String,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
}

impl Drop for CmdState {
    fn drop(&mut self) {
        // 终端对象没人持有（也没有监听线程持有）时结束子进程，避免遗留常驻进程。
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl CmdState {
    fn build(&self) -> Command {
        let mut c = if self.shell {
            let (name, flag) = if cfg!(windows) {
                ("cmd", "/c")
            } else {
                ("bash", "-c")
            };
            let mut c = Command::new(name);
            c.arg(flag).arg(&self.command_text);
            c
        } else {
            let mut c = Command::new(&self.program);
            c.args(&self.args);
            c
        };
        if let Some(dir) = &self.dir {
            if !dir.is_empty() {
                c.current_dir(dir);
            }
        }
        for e in &self.env {
            if let Some((k, v)) = e.split_once('=') {
                c.env(k, v);
            }
        }
        c
    }

    /// 用于宿主代为执行的完整命令行（Android 经 Termux 执行时使用）。
    #[cfg(target_os = "android")]
    fn command_line(&self) -> String {
        if self.shell {
            self.command_text.clone()
        } else {
            let mut v = vec![self.program.clone()];
            v.extend(self.args.iter().cloned());
            v.join(" ")
        }
    }
}

/// Android：把命令交给宿主注入的 终端执行 函数（Kotlin 侧经 Termux 执行并回传输出）。
#[cfg(target_os = "android")]
fn call_host_terminal(d: &mut DicInputs, command: &str) -> String {
    let Some(def) = crate::builtins::get_func("终端执行") else {
        return "Android 终端需通过 Termux 执行：请安装 Termux 并在其中开启 allow-external-apps"
            .to_string();
    };
    let mut di = DicInputs::new(
        d.dic.clone(),
        d.v.clone(),
        Args {
            list: vec![
                Value::Str("终端执行".to_string()),
                Value::Str(command.to_string()),
            ],
        },
        d.output.clone(),
    );
    match (def.func)(&mut di) {
        Ok(Value::Str(s)) => s,
        Ok(other) => format!("{:?}", other),
        Err(e) => e.to_string(),
    }
}

/// 解码（UTF-8 / GBK / GB18030）。
fn decode_type(t: &str, raw: &[u8]) -> String {
    match t {
        "UTF-8" | "utf-8" => String::from_utf8_lossy(raw).into_owned(),
        "GB-18030" | "GB18030" | "GBK" | "gb18030" | "gbk" => {
            let (cow, _, _) = encoding_rs::GB18030.decode(raw);
            cow.into_owned()
        }
        _ => String::from_utf8_lossy(raw).into_owned(),
    }
}

/// 逐行监听目标：词库文件按触发词执行，函数值按 1 个参数回调（每行一行文本）。
#[derive(Clone)]
enum ListenTarget {
    Dic(String),
    Func {
        func: Arc<FuncBox>,
        dic: Arc<BuildValue>,
        scope: DicVal,
    },
}

/// 解析 `异步执行` 的词库路径参数；函数值在调用方直接组装成 `ListenTarget::Func`。
fn parse_dic_target(raw: Value) -> Result<ListenTarget, EngineError> {
    if matches!(raw, Value::Ptr(_)) {
        return Err(EngineError::new(
            "异步执行：请传词库路径或函数值（%函数@名%）",
        ));
    }
    let path = crate::runtime::core::value::convert::any_to_string(&raw).trim().to_string();
    if path.is_empty()
        || (!std::path::Path::new(&path).is_file()
            && crate::runtime::dict::imports::read_app_bytes(&path).is_none())
    {
        return Err(EngineError::new("异步执行：监听词库不存在"));
    }
    Ok(ListenTarget::Dic(path))
}

/// 启动后台进程：`pipe_output` 为真时接管 stdout/stderr（逐行监听），否则丢弃输出。
fn start_terminal(
    state: &Arc<Mutex<CmdState>>,
    pipe_output: bool,
) -> Result<Vec<Box<dyn std::io::Read + Send>>, EngineError> {
    let mut st = state.lock().unwrap();
    let mut c = st.build();
    c.stdin(Stdio::piped());
    if pipe_output {
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
    } else {
        c.stdout(Stdio::null()).stderr(Stdio::null());
    }
    let mut ch = c
        .spawn()
        .map_err(|e| EngineError::new(format!("异步执行：{e}")))?;
    let mut readers: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if pipe_output {
        if let Some(x) = ch.stdout.take() {
            readers.push(Box::new(x));
        }
        if let Some(x) = ch.stderr.take() {
            readers.push(Box::new(x));
        }
    }
    st.stdin = ch.stdin.take();
    st.child = Some(ch);
    // 后台进程要活过终端对象：只有带词库 / 函数值监听时才有线程持有状态，
    // 单纯 `异步执行` 没有任何线程持有，函数返回回收对象会立刻把刚拉起的子进程杀掉
    // （面板下载队列的 np 就是这样死在「正在启动」，直到看门狗 600 秒超时）。
    // 这里让看护线程持有状态，直到子进程退出；`断开` 仍能正常结束它。
    let keepalive = state.clone();
    std::thread::spawn(move || {
        while let Ok(mut st) = keepalive.lock() {
            let running = match st.child.as_mut() {
                Some(ch) => matches!(ch.try_wait(), Ok(None)),
                None => false,
            };
            drop(st);
            if !running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    });
    Ok(readers)
}

/// 向词库注入 `断开连接` / `输入文本`，供监听逻辑反向操作终端。
fn inject_terminal_funcs(bv: &mut BuildValue, state: &Arc<Mutex<CmdState>>) {
    let st = state.clone();
    bv.my_func.insert(
        "断开连接".to_string(),
        Arc::new(move |_d: &mut DicInputs| {
            let mut st = st.lock().unwrap();
            if let Some(ch) = st.child.as_mut() {
                let _ = ch.kill();
            }
            st.child = None;
            st.stdin = None;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );
    let st2 = state.clone();
    bv.my_func.insert(
        "输入文本".to_string(),
        Arc::new(move |d: &mut DicInputs| {
            let text = d.inputs.string(1);
            let mut st = st2.lock().unwrap();
            match st.stdin.as_mut() {
                Some(si) => {
                    let _ = si.write_all(text.as_bytes());
                    let _ = si.flush();
                    Ok(Value::Str(String::new()))
                }
                None => Ok(Value::Str("未启动终端".to_string())),
            }
        }) as NasFunc,
    );
}

/// 编译监听词库并注入终端操作函数。
fn prepare_listener(path: &str, state: &Arc<Mutex<CmdState>>) -> Result<NebulaDic, EngineError> {
    let mut dic = NebulaDic::from_file(path)?;
    inject_terminal_funcs(dic.build_mut(), state);
    Ok(dic)
}

/// 单路输出（stdout 或 stderr）逐行读取并执行监听目标，直到流关闭。
fn listen_stream(
    state: Arc<Mutex<CmdState>>,
    reader: Box<dyn std::io::Read + Send>,
    target: ListenTarget,
) {
    enum Runner {
        Dic(NebulaDic),
        Func {
            func: Arc<FuncBox>,
            dic: Arc<BuildValue>,
            scope: DicVal,
        },
    }
    let runner = match target {
        ListenTarget::Dic(path) => match prepare_listener(&path, &state) {
            Ok(dic) => Runner::Dic(dic),
            Err(e) => {
                eprintln!("异步执行：加载监听词库失败：{}", e.message);
                return;
            }
        },
        ListenTarget::Func { func, dic, scope } => Runner::Func { func, dic, scope },
    };
    let mut reader = BufReader::new(reader);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                while buf.last() == Some(&b'\n') || buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                // 空行不触发，避免持续运行程序的空输出反复跑兜底词条。
                if buf.is_empty() {
                    continue;
                }
                let decoder = state.lock().unwrap().decoder.clone();
                let line = decode_type(&decoder, &buf);
                let out = match &runner {
                    Runner::Dic(dic) => dic_run(dic, &line),
                    Runner::Func { func, dic, scope } => match crate::runtime::exec::interp::enter_call_depth() {
                        Ok(_guard) => match crate::runtime::exec::interp::call_func_value(
                            dic,
                            scope,
                            func,
                            vec![Value::Str(line.clone())],
                        ) {
                            Ok(v) => crate::runtime::core::value::convert::any_to_string(&v),
                            Err(e) => e,
                        },
                        Err(_) => "异步执行：函数调用层级已达上限".to_string(),
                    },
                };
                let out = out.trim_end();
                if !out.is_empty() {
                    println!("{out}");
                }
            }
        }
    }
}

fn build_cmd_class(state: Arc<Mutex<CmdState>>) -> Value {
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    {
        let s = state.clone();
        fn_map.insert(
            "执行".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                #[cfg(not(target_os = "android"))]
                let _ = &d;

                #[cfg(target_os = "android")]
                {
                    let line = s.lock().unwrap().command_line();
                    Ok(Value::Str(call_host_terminal(d, &line)))
                }

                #[cfg(not(target_os = "android"))]
                {
                    let (res, decoder) = {
                        let st = s.lock().unwrap();
                        let mut c = st.build();
                        c.stdout(Stdio::piped()).stderr(Stdio::piped());
                        (c.output(), st.decoder.clone())
                    };
                    match res {
                        Ok(o) => {
                            let mut raw = o.stdout;
                            raw.extend_from_slice(&o.stderr);
                            Ok(Value::Str(decode_type(&decoder, &raw)))
                        }
                        Err(e) => Ok(Value::Str(e.to_string())),
                    }
                }
            }) as NasFunc,
        );
    }

    {
        let s = state.clone();
        fn_map.insert(
            "异步执行".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                // 可选第 2 参：词库路径 / 函数值（%函数@名%）。
                // 为空则只后台执行并丢弃输出。
                let raw = d.inputs.get_cloned(1);
                let target = match &raw {
                    Value::Null => None,
                    Value::Str(text) if text.trim().is_empty() => None,
                    Value::Func(func) => {
                        // 函数值按注册点的局部变量快照执行，并补上终端操作函数；
                        // 库作用域 / 实例级变量通过锚点父帧实时读写，不再压平进快照。
                        let mut bv = d.dic.detached();
                        inject_terminal_funcs(&mut bv, &s);
                        let (locals, anchor) = d.v.scope.snapshot_locals_and_anchor();
                        let seed = crate::runtime::core::value::Val::arc();
                        let copied: std::collections::HashMap<String, Value> = locals
                            .into_iter()
                            .map(|(k, v)| (k, crate::runtime::core::value::deep_copy(&v)))
                            .collect();
                        seed.reset(copied);
                        seed.set_parent(Some(anchor));
                        Some(ListenTarget::Func {
                            func: func.clone(),
                            dic: Arc::new(bv),
                            scope: DicVal { scope: seed },
                        })
                    }
                    _ => Some(parse_dic_target(raw)?),
                };
                let readers = start_terminal(&s, target.is_some())?;
                if let Some(target) = target {
                    for reader in readers {
                        let state = s.clone();
                        let target = target.clone();
                        std::thread::spawn(move || listen_stream(state, reader, target));
                    }
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let s = state.clone();
        fn_map.insert(
            "执行目录".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                s.lock().unwrap().dir = Some(d.inputs.string(1));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let s = state.clone();
        fn_map.insert(
            "解码器".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                s.lock().unwrap().decoder = d.inputs.string(1);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let s = state.clone();
        fn_map.insert(
            "变量".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                s.lock().unwrap().env.push(d.inputs.string(1));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let s = state.clone();
        fn_map.insert(
            "断开".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut st = s.lock().unwrap();
                match st.child.as_mut() {
                    Some(ch) => {
                        let ok = ch.kill().is_ok();
                        st.child = None;
                        st.stdin = None;
                        Ok(Value::Bool(ok))
                    }
                    None => Ok(Value::Bool(false)),
                }
            }) as NasFunc,
        );
    }

    {
        let s = state.clone();
        fn_map.insert(
            "输入".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let text = d.inputs.string(1);
                let mut st = s.lock().unwrap();
                if st.child.is_none() {
                    let mut c = st.build();
                    c.stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    if let Ok(mut ch) = c.spawn() {
                        st.stdin = ch.stdin.take();
                        st.child = Some(ch);
                    }
                }
                match st.stdin.as_mut() {
                    Some(si) => match si.write_all(text.as_bytes()) {
                        Ok(_) => Ok(Value::Str(String::new())),
                        Err(e) => Ok(Value::Str(e.to_string())),
                    },
                    None => Ok(Value::Str("未启动终端".to_string())),
                }
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

fn mc_ansi_code(ch: char) -> String {
    if ch == 'r' || ch == 'R' {
        return "\x1b[0m".to_string();
    }
    let lower = ch.to_ascii_lowercase();
    let code = match lower {
        '0' => "30",
        '1' => "34",
        '2' => "32",
        '3' => "36",
        '4' => "31",
        '5' => "35",
        '6' => "33",
        '7' => "37",
        '8' => "90",
        '9' => "94",
        'a' => "92",
        'b' => "96",
        'c' => "91",
        'd' => "95",
        'e' => "93",
        'f' => "97",
        'l' => "1",
        'm' => "9",
        'n' => "4",
        'o' => "3",
        _ => return String::new(),
    };
    format!("\x1b[{}m", code)
}

const OBF_CHARS: &str =
    "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+,-./:;<=>?@[]^_{|}~";

fn mc_inline_to_ansi(text: &str) -> String {
    use rand::Rng;
    let runes: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut rng = rand::thread_rng();
    let mut colored = false;
    let mut obf = false;
    let mut i = 0;
    while i < runes.len() {
        let c = runes[i];
        if c == '§' && i + 1 < runes.len() {
            let next = runes[i + 1];
            if next == 'k' || next == 'K' {
                obf = true;
                i += 2;
                continue;
            }
            let code = mc_ansi_code(next);
            if !code.is_empty() {
                if next == 'r' || next == 'R' {
                    obf = false;
                }
                out.push_str(&code);
                colored = true;
                i += 2;
                continue;
            }
            out.push(c);
            out.push(next);
            i += 2;
            continue;
        }
        if obf {
            if c == ' ' || c == '\t' {
                out.push(c);
            } else {
                let chars: Vec<char> = OBF_CHARS.chars().collect();
                out.push(chars[rng.gen_range(0..chars.len())]);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    if colored {
        out.push_str("\x1b[0m");
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
struct ParsedProcessOptions {
    timeout: Option<Duration>,
    cwd: Option<String>,
    env: Vec<(String, String)>,
    clear_env: bool,
    output_limit: usize,
    decoder: String,
}

#[cfg(not(target_arch = "wasm32"))]
fn default_process_options() -> ParsedProcessOptions {
    ParsedProcessOptions {
        timeout: Some(Duration::from_millis(process::DEFAULT_TIMEOUT_MS)),
        cwd: None,
        env: Vec::new(),
        clear_env: true,
        output_limit: process::DEFAULT_OUTPUT_LIMIT,
        decoder: "utf-8".to_string(),
    }
}

fn process_scalar(v: &Value) -> Option<String> {
    match v {
        Value::Str(_) | Value::Number(_) | Value::Bool(_) => {
            Some(crate::runtime::core::value::convert::any_to_string(v))
        }
        _ => None,
    }
}

fn parse_process_args(v: &Value) -> Result<Vec<String>, String> {
    let items = match v {
        Value::Null => return Ok(Vec::new()),
        Value::List(items) => items.snapshot(),
        Value::Tuple(items) => (**items).clone(),
        Value::Str(s) if s.trim().is_empty() => return Ok(Vec::new()),
        Value::Str(s) => {
            let j: serde_json::Value =
                serde_json::from_str(s).map_err(|e| format!("参数不是有效 JSON：{e}"))?;
            let parsed = crate::runtime::core::value::convert::json_to_value(&j);
            match parsed {
                Value::List(items) => items.snapshot(),
                Value::Tuple(items) => (*items).clone(),
                _ => return Err("参数需要 JSON 数组或列表".to_string()),
            }
        }
        _ => return Err("参数需要 JSON 数组或列表".to_string()),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match process_scalar(&item) {
            Some(s) => out.push(s),
            None => return Err("参数数组只能包含字符串、数字或布尔值".to_string()),
        }
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_process_bool(v: &Value) -> Result<bool, String> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::Number(n) => Ok(!crate::runtime::core::value::number::is_zero(n)),
        Value::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" | "是" | "开启" => Ok(true),
            "false" | "0" | "no" | "off" | "否" | "关闭" => Ok(false),
            _ => Err(format!("布尔选项无效：{s}")),
        },
        _ => Err("布尔选项需要 true/false".to_string()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_process_int(v: &Value) -> Result<i64, String> {
    match v {
        Value::Number(n) if crate::runtime::core::value::number::is_safe_int(n) => {
            crate::runtime::core::value::number::to_i64(n)
                .ok_or_else(|| "整数选项超出范围".to_string())
        }
        Value::Str(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("整数选项无效：{s}")),
        _ => Err("整数选项需要整数".to_string()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_process_env(v: &Value) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    match v {
        Value::Null => return Ok(out),
        Value::Map(m) => {
            for (k, val) in m.iter() {
                if k.is_empty() || k.contains('=') || k.contains('\0') {
                    return Err(format!("环境变量名无效：{k}"));
                }
                let Some(s) = process_scalar(&val) else {
                    return Err(format!("环境变量 {k} 的值需要字符串"));
                };
                if s.contains('\0') {
                    return Err("环境变量值包含 NUL 字符".to_string());
                }
                out.push((k, s));
            }
        }
        Value::List(items) => {
            for item in items.iter() {
                let Some(s) = process_scalar(&item) else {
                    return Err("环境变量列表只能包含字符串".to_string());
                };
                let Some((k, val)) = s.split_once('=') else {
                    return Err(format!("环境变量需要 键=值 形式：{s}"));
                };
                if k.is_empty() || k.contains('\0') || val.contains('\0') {
                    return Err(format!("环境变量名或值无效：{s}"));
                }
                out.push((k.to_string(), val.to_string()));
            }
        }
        Value::Tuple(items) => {
            for item in items.iter() {
                let Some(s) = process_scalar(item) else {
                    return Err("环境变量列表只能包含字符串".to_string());
                };
                let Some((k, val)) = s.split_once('=') else {
                    return Err(format!("环境变量需要 键=值 形式：{s}"));
                };
                if k.is_empty() || k.contains('\0') || val.contains('\0') {
                    return Err(format!("环境变量名或值无效：{s}"));
                }
                out.push((k.to_string(), val.to_string()));
            }
        }
        Value::Str(s) if s.trim().is_empty() => return Ok(out),
        Value::Str(s) => {
            let j: serde_json::Value =
                serde_json::from_str(s).map_err(|e| format!("环境不是有效 JSON：{e}"))?;
            if !j.is_object() {
                return Err("环境需要 JSON 对象、映射或 键=值 列表".to_string());
            }
            return parse_process_env(&crate::runtime::core::value::convert::json_to_value(&j));
        }
        _ => return Err("环境需要 JSON 对象、映射或 键=值 列表".to_string()),
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn apply_process_options(
    m: &IndexMap<String, Value>,
    out: &mut ParsedProcessOptions,
) -> Result<(), String> {
    for (raw_key, val) in m.iter() {
        let key = match raw_key.as_str() {
            "timeout" => "超时",
            "cwd" => "工作目录",
            "env" => "环境",
            "inherit_env" => "继承环境",
            "output_limit" => "输出上限",
            "decoder" => "解码器",
            other => other,
        };
        match key {
            "超时" => {
                let n = parse_process_int(val)?;
                if !(0..=process::MAX_TIMEOUT_MS as i64).contains(&n) {
                    return Err(format!(
                        "超时需要 0 到 {} 毫秒（0 表示不限）",
                        process::MAX_TIMEOUT_MS
                    ));
                }
                out.timeout = if n == 0 {
                    None
                } else {
                    Some(Duration::from_millis(n as u64))
                };
            }
            "工作目录" => {
                let Some(s) = process_scalar(val) else {
                    return Err("工作目录需要字符串".to_string());
                };
                if s.trim().is_empty() {
                    return Err("工作目录不能为空".to_string());
                }
                out.cwd = Some(s);
            }
            "环境" => out.env = parse_process_env(val)?,
            "继承环境" => out.clear_env = !parse_process_bool(val)?,
            "输出上限" => {
                let n = parse_process_int(val)?;
                if !(1..=process::MAX_OUTPUT_LIMIT as i64).contains(&n) {
                    return Err(format!(
                        "输出上限需要 1 到 {} 字节",
                        process::MAX_OUTPUT_LIMIT
                    ));
                }
                out.output_limit = n as usize;
            }
            "解码器" => {
                let Some(s) = process_scalar(val) else {
                    return Err("解码器需要字符串".to_string());
                };
                if s.trim().is_empty() {
                    return Err("解码器不能为空".to_string());
                }
                out.decoder = s;
            }
            _ => return Err(format!("未知选项：{raw_key}")),
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_process_options(v: &Value) -> Result<ParsedProcessOptions, String> {
    let mut out = default_process_options();
    match v {
        Value::Null => {}
        Value::Map(m) => apply_process_options(&m.snapshot(), &mut out)?,
        Value::Str(s) if s.trim().is_empty() => {}
        Value::Str(s) => {
            let j: serde_json::Value =
                serde_json::from_str(s).map_err(|e| format!("选项不是有效 JSON：{e}"))?;
            if !j.is_object() {
                return Err("选项需要 JSON 对象或映射".to_string());
            }
            match crate::runtime::core::value::convert::json_to_value(&j) {
                Value::Map(m) => apply_process_options(&m.snapshot(), &mut out)?,
                _ => return Err("选项需要 JSON 对象或映射".to_string()),
            }
        }
        _ => return Err("选项需要 JSON 对象或映射".to_string()),
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn looks_like_path(s: &str) -> bool {
    s.contains('/') || s.contains('\\') || s.contains(':')
}

#[cfg(not(target_arch = "wasm32"))]
fn process_output_value(program: &str, decoder: &str, out: &process::ProcessOutput) -> Value {
    let mut m = IndexMap::new();
    m.insert(
        "退出码".to_string(),
        match out.code {
            Some(code) => Value::number(code as f64),
            None => Value::Null,
        },
    );
    m.insert(
        "标准输出".to_string(),
        Value::Str(decode_type(decoder, &out.stdout)),
    );
    m.insert(
        "标准错误".to_string(),
        Value::Str(decode_type(decoder, &out.stderr)),
    );
    m.insert("超时".to_string(), Value::Bool(out.timed_out));
    m.insert("输出超限".to_string(), Value::Bool(out.output_limited));
    m.insert(
        "耗时".to_string(),
        Value::number(out.elapsed_ms.min(i64::MAX as u64) as f64),
    );
    m.insert(
        "成功".to_string(),
        Value::Bool(!out.timed_out && !out.output_limited && out.code == Some(0)),
    );
    m.insert("程序".to_string(), Value::Str(program.to_string()));
    Value::map(m)
}

#[cfg(not(target_arch = "wasm32"))]
fn pid_of(d: &DicInputs) -> Result<sysinfo::Pid, EngineError> {
    let text = d.inputs.string(1);
    let text = text.trim();
    if text.is_empty() {
        return Err(EngineError::new("进程号不能为空"));
    }
    let pid: u32 = text
        .parse()
        .map_err(|_| EngineError::new(format!("进程号无效：{text}")))?;
    if pid == 0 {
        return Err(EngineError::new("进程号必须大于 0"));
    }
    Ok(sysinfo::Pid::from_u32(pid))
}

#[cfg(not(target_arch = "wasm32"))]
fn process_json(pid: sysinfo::Pid, p: &sysinfo::Process) -> serde_json::Value {
    let cmd: Vec<String> = p
        .cmd()
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    serde_json::json!({
        "pid": pid.as_u32(),
        "名称": p.name().to_string_lossy(),
        "程序": p.exe().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(),
        "命令行": cmd,
        "内存": p.memory(),
        "CPU": p.cpu_usage(),
        "状态": format!("{:?}", p.status()),
        "启动时间": p.start_time(),
        "运行秒": p.run_time(),
    })
}


#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「启动进程」实现。
pub(crate) fn spawn_process(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() > 3 {
        return Err(EngineError::new(
            "启动进程：最多 3 个参数（程序、参数、选项）",
        ));
    }
    let program = d.inputs.string(1);
    if program.trim().is_empty() {
        return Err(EngineError::new("启动进程：程序不能为空"));
    }

    let second = d.inputs.get_cloned(2);
    let (args, options_val) = if matches!(second, Value::Map(_)) {
        (Vec::new(), second)
    } else {
        (
            parse_process_args(&second).map_err(EngineError::new)?,
            d.inputs.get_cloned(3),
        )
    };
    let opts = parse_process_options(&options_val).map_err(EngineError::new)?;

    if looks_like_path(&program) {
        crate::security::sandbox::guard_path_arg(&program)?;
    }
    if let Some(cwd) = &opts.cwd {
        crate::security::sandbox::guard_path_arg(cwd)?;
    }

    let mut spec = process::ProcessSpec::new(program.clone());
    spec.args = args;
    spec.cwd = opts.cwd.as_ref().map(std::path::PathBuf::from);
    spec.env = opts.env;
    spec.clear_env = opts.clear_env;
    spec.timeout = opts.timeout;
    spec.output_limit = opts.output_limit;

    let out =
        process::run(&spec).map_err(|e| EngineError::new(format!("启动进程失败：{e}")))?;
    Ok(process_output_value(&program, &opts.decoder, &out))
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「进程列表」实现。
pub(crate) fn process_list(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    let filter = d.inputs.string(1).trim().to_lowercase();
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::everything(),
    );
    let mut items: Vec<_> = sys.processes().iter().collect();
    items.sort_by_key(|(pid, _)| pid.as_u32());
    let mut rows = Vec::new();
    for (pid, p) in items {
        let name = p.name().to_string_lossy().into_owned();
        let exe = p
            .exe()
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !filter.is_empty()
            && !name.to_lowercase().contains(&filter)
            && !exe.to_lowercase().contains(&filter)
        {
            continue;
        }
        rows.push(process_json(*pid, p));
        if rows.len() >= 500 {
            break;
        }
    }
    Ok(Value::Str(serde_json::Value::Array(rows).to_string()))
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「进程信息」实现。
pub(crate) fn process_info(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = pid_of(d)?;
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::everything(),
    );
    match sys.process(pid) {
        Some(p) => Ok(Value::Str(process_json(pid, p).to_string())),
        None => Ok(Value::Str("{}".to_string())),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「结束进程」实现。
pub(crate) fn kill_process(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sysinfo::{ProcessesToUpdate, Signal, System};

    let pid = pid_of(d)?;
    if pid.as_u32() == std::process::id() {
        return Err(EngineError::new("结束进程：不能结束引擎自身"));
    }
    let force = d.inputs.len() >= 2 && d.inputs.bool(2);
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    let Some(p) = sys.process(pid) else {
        return Ok(Value::Bool(false));
    };
    let ok = if force {
        p.kill()
    } else {
        p.kill_with(Signal::Term).unwrap_or_else(|| p.kill())
    };
    Ok(Value::Bool(ok))
}

/// 内置函数「创建终端」实现。
pub(crate) fn create_terminal(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let program = d.inputs.string(1);
    // 第二个参数可以直接传 JSON 数组（同 `启动进程`），也可以像原来那样逐个写参数。
    let args: Vec<String> = if d.inputs.list.len() > 2 {
        let second = d.inputs.get_cloned(2);
        let array_like = match &second {
            Value::List(_) | Value::Tuple(_) => true,
            Value::Str(s) => s.trim_start().starts_with('['),
            _ => false,
        };
        if array_like {
            parse_process_args(&second).map_err(EngineError::new)?
        } else {
            d.inputs.list[2..]
                .iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect()
        }
    } else {
        Vec::new()
    };
    let state = Arc::new(Mutex::new(CmdState {
        program,
        args,
        shell: false,
        command_text: String::new(),
        dir: None,
        env: Vec::new(),
        decoder: "utf-8".to_string(),
        child: None,
        stdin: None,
    }));
    Ok(build_cmd_class(state))
}

/// 内置函数「创建Shell终端」实现。
pub(crate) fn create_shell_terminal(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let text = d.inputs.string_after(1);
    let state = Arc::new(Mutex::new(CmdState {
        program: String::new(),
        args: Vec::new(),
        shell: true,
        command_text: text,
        dir: None,
        env: Vec::new(),
        decoder: "utf-8".to_string(),
        child: None,
        stdin: None,
    }));
    Ok(build_cmd_class(state))
}

/// 内置函数「MC终端颜色」实现。
pub(crate) fn mc_terminal_color(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(mc_inline_to_ansi(&d.inputs.string(1))))
}

/// 内置函数「输入」实现。
pub(crate) fn terminal_input(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    loop {
        let mut buf = String::new();
        match std::io::stdin().read_line(&mut buf) {
            // EOF：挂起等待（不返回空串，避免调用方循环空转）。
            Ok(0) => std::thread::park(),
            Ok(_) => return Ok(Value::Str(buf.trim_end_matches(['\r', '\n']).to_string())),
            Err(e) => return Err(EngineError::new(format!("输入：{e}"))),
        }
    }
}
