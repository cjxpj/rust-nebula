//! 终端命令类内置函数。
//!
//! 「创建终端 / 创建Shell终端」返回一个终端对象，其原生方法（执行 / 异步执行 / 执行目录 /
//! 解码器 / 变量 / 断开 / 输入）闭包捕获同一终端状态。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use super::reg;
use crate::error::EngineError;
use crate::inputs::{Args, DicInputs};
use crate::model::{DicClass, NasFunc};
use crate::runner::{dic_run, NebulaDic};
use crate::value::{Val, Value};

/// 终端状态。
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

    /// 用于**宿主代为执行**的完整命令行（Android 经 Termux 执行时使用）。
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

/// Android：把命令交给宿主注入的 `终端执行` 函数（Kotlin 侧经 Termux 执行并回传输出）。
///
/// 约定：宿主在引擎启动后用 `NebulaInjectFunc("终端执行", 1, false, ...)` 注入；
/// 未注入时（未安装 Termux / 未开启 allow-external-apps）返回可读错误。
#[cfg(target_os = "android")]
fn call_host_terminal(d: &mut DicInputs, command: &str) -> String {
    let Some(def) = crate::funcs::get_func("终端执行") else {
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

fn build_cmd_class(state: Arc<Mutex<CmdState>>) -> Value {
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    // 执行：运行终端并返回合并后的输出（失败时返回错误文本）。
    // Android：应用无本地 shell 权限，命令行改由宿主经 Termux 执行（见 `call_host_terminal`）。
    {
        let s = state.clone();
        fn_map.insert(
            "执行".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                #[cfg(not(target_os = "android"))]
                let _ = &d; // 桌面/服务端路径不使用宿主回调参数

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

    // 异步执行：启动终端不等待，保留子进程句柄。
    {
        let s = state.clone();
        fn_map.insert(
            "异步执行".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut st = s.lock().unwrap();
                let mut c = st.build();
                c.stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if let Ok(mut ch) = c.spawn() {
                    st.stdin = ch.stdin.take();
                    st.child = Some(ch);
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 执行目录 <目录>
    {
        let s = state.clone();
        fn_map.insert(
            "执行目录".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                s.lock().unwrap().dir = Some(d.inputs.string(1));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 解码器 <编码>
    {
        let s = state.clone();
        fn_map.insert(
            "解码器".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                s.lock().unwrap().decoder = d.inputs.string(1);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 变量 <K=V>
    {
        let s = state.clone();
        fn_map.insert(
            "变量".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                s.lock().unwrap().env.push(d.inputs.string(1));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 断开：终止子进程。
    {
        let s = state.clone();
        fn_map.insert(
            "断开".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut st = s.lock().unwrap();
                match st.child.as_mut() {
                    Some(ch) => {
                        let ok = ch.kill().is_ok();
                        st.child = None;
                        st.stdin = None;
                        Ok(Value::Str(if ok { "true" } else { "false" }.to_string()))
                    }
                    None => Ok(Value::Str("false".to_string())),
                }
            }) as NasFunc,
        );
    }

    // 输入 <文本>：写入子进程标准输入（未启动则先启动）。
    {
        let s = state.clone();
        fn_map.insert(
            "输入".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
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

    // 监听执行 <词库路径>：启动终端并把标准输出/错误逐行作为触发词执行词库文件。
    // 供全局 `$终端_监听执行 <终端对象> <词库路径>$` 调用。
    {
        let s = state.clone();
        fn_map.insert(
            "监听执行".to_string(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let dicpath = d.inputs.string(1);
                if !std::path::Path::new(&dicpath).exists() {
                    return Err(EngineError::new("请创建词库监听文件"));
                }
                // 启动进程并接管 stdout/stderr（StdoutPipe/StderrPipe）。
                let (readers, decoder) = {
                    let mut st = s.lock().unwrap();
                    let mut c = st.build();
                    c.stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    match c.spawn() {
                        Ok(mut ch) => {
                            let so = ch.stdout.take();
                            let se = ch.stderr.take();
                            st.stdin = ch.stdin.take();
                            st.child = Some(ch);
                            let mut readers: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
                            if let Some(x) = so {
                                readers.push(Box::new(x));
                            }
                            if let Some(x) = se {
                                readers.push(Box::new(x));
                            }
                            (readers, st.decoder.clone())
                        }
                        Err(e) => return Err(EngineError::new(format!("终端_监听执行：{}", e))),
                    }
                };
                crate::init();
                for reader in readers {
                    let state = s.clone();
                    let path = dicpath.clone();
                    let decoder = decoder.clone();
                    std::thread::spawn(move || {
                        let mut r = BufReader::new(reader);
                        let mut buf: Vec<u8> = Vec::new();
                        loop {
                            buf.clear();
                            match r.read_until(b'\n', &mut buf) {
                                Ok(0) => break,
                                Ok(_) => {
                                    while buf.last() == Some(&b'\n') || buf.last() == Some(&b'\r') {
                                        buf.pop();
                                    }
                                    let line = decode_type(&decoder, &buf);
                                    let content = match std::fs::read_to_string(&path) {
                                        Ok(c) => c,
                                        Err(_) => break,
                                    };
                                    let mut dic = NebulaDic::from_text(&path, &content);
                                    if let Some(bv) = Arc::get_mut(&mut dic.data) {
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
                                            })
                                                as NasFunc,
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
                                                        Ok(Value::Str(String::new()))
                                                    }
                                                    None => {
                                                        Ok(Value::Str("未启动终端".to_string()))
                                                    }
                                                }
                                            })
                                                as NasFunc,
                                        );
                                    }
                                    let out = dic_run(&dic, &line);
                                    if !out.is_empty() {
                                        eprintln!("{}", out);
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    });
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

// ===================== MC 终端颜色 =====================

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
            // 无效格式码：原样保留 §x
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

// ===================== 注册 =====================

pub fn register() {
    // 创建终端 <程序> [参数...]
    reg("创建终端", 1, true, |d| {
        let program = d.inputs.string(1);
        let args: Vec<String> = if d.inputs.list.len() > 2 {
            d.inputs.list[2..]
                .iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect()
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
    });

    // 创建Shell终端 <命令...>
    reg("创建Shell终端", 1, true, |d| {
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
    });

    // MC终端颜色 <文本>
    reg("MC终端颜色", 1, false, |d| {
        Ok(Value::Str(mc_inline_to_ansi(&d.inputs.string(1))))
    });

    // 终端_监听执行 <终端对象> <词库路径>（L="2"）：
    // 转调终端对象的「监听执行」方法（终端状态封装在对象闭包内）。
    reg("终端_监听执行", 2, false, |d| {
        let obj = d.inputs.get_cloned(1);
        let path = d.inputs.string(2);
        let Value::Class(cls) = obj else {
            return Err(EngineError::new("参数1终端数据错误"));
        };
        let Some(f) = cls.fn_map.get("监听执行").cloned() else {
            return Err(EngineError::new("参数1终端数据错误"));
        };
        let mut di = DicInputs::new(
            d.dic.clone(),
            d.v.clone(),
            Args {
                list: vec![Value::Str("监听执行".to_string()), Value::Str(path)],
            },
            d.output.clone(),
        );
        f(&mut di)
    });
}
