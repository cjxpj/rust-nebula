//! 词库调试面板 API 的外置实现（ABI v9）。
//!
//! 覆盖 `dic_debug_run` / `dic_run` / 线程变量 CRUD；执行与网页渲染由宿主
//! `dic_debug_exec` / `dic_web_debug` 完成，本模块负责路径校验、文档沙箱与响应组装。

use std::collections::BTreeSet;
use std::ffi::{c_char, c_void, CStr};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use nebula_plugin_abi as abi;

const TYPES: &[&str] = &[
    "dic_debug_run",
    "dic_run",
    "get_thread_vars",
    "set_thread_var",
    "del_thread_var",
    "dic_thread_vars_clear",
];

/// 说明文档「试一试」沙箱模式：函数名包含这些片段即拦截（文件 / 网络 / 进程等副作用）。
const DOC_SANDBOX_DENY_STEMS: &[&str] = &[
    "文件",
    "目录",
    "路径",
    "网络",
    "访问",
    "请求",
    "下载",
    "上传",
    "邮件",
    "数据库",
    "SQL",
    "终端",
    "Shell",
    "进程",
    "线程",
    "服务器",
    "WS",
    "WebSocket",
    "定时",
    "任务",
    "插件",
    "扩展",
    "注入",
    "执行",
    "设备",
    "通知",
    "剪贴板",
    "浏览器",
    "截图",
    "音频",
    "视频",
    "短信",
    "电话",
    "重启",
    "关机",
    "注册表",
    "FTP",
    "SFTP",
    "SSH",
    "压缩",
    "解压",
    "发送",
    "接收",
    "监听",
    "连接",
    "端口",
    "环境变量",
];

/// 名字本身不含上面的片段、但仍会读写外部状态的内置函数。
const DOC_SANDBOX_DENY_NAMES: &[&str] = &["读", "写", "重命名", "复制粘贴", "设置系统变量"];

pub fn register() -> bool {
    let ok = abi::register_opui_api(TYPES, handler, 0);
    if ok {
        abi::log(
            0,
            "opui debug_admin：dic_run / 线程变量 API 已由外置插件接管",
        );
    }
    ok
}

unsafe extern "C" fn handler(_user: *mut c_void, req_json: *const c_char) -> abi::NebulaBuf {
    let text = if req_json.is_null() {
        String::new()
    } else {
        CStr::from_ptr(req_json).to_string_lossy().into_owned()
    };
    let req: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let data = req.get("data").cloned().unwrap_or(Value::Null);

    let body = match kind {
        "dic_debug_run" => dic_debug_run(&data),
        "dic_run" => dic_run(),
        "get_thread_vars" => get_thread_vars(&data),
        "set_thread_var" => set_thread_var(&data),
        "del_thread_var" => del_thread_var(&data),
        "dic_thread_vars_clear" => clear_thread_vars(),
        _ => err_body("未知的词库调试类型"),
    };
    let payload = json!({ "status": 200, "body": body }).to_string();
    abi::alloc_bytes(payload.as_bytes())
}

// ===================== dic_debug_run =====================

fn dic_debug_run(data: &Value) -> Value {
    let path = field_str(data, "path");
    let trigger = field_str(data, "trigger");
    let timeout = data.get("timeout").and_then(|v| v.as_i64()).unwrap_or(0);
    let doc_sandbox = data
        .get("docSandbox")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let inline_text = data
        .get("content")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let inline_mode = inline_text.is_some();

    if !inline_mode {
        if path.is_empty() {
            return err_body("词库路径不能为空");
        }
        if !check_dic_path(&path) && !check_web_dic_path(&path) {
            return err_body("词库路径不合法");
        }
    }

    let g = data.get("g").cloned().unwrap_or_else(|| json!({}));
    let mut timeout_ms = if timeout > 0 {
        (timeout as u64) * 1000
    } else {
        0
    };
    // 文档示例限时 5 秒，避免示例里的长循环拖住面板。
    if doc_sandbox && (timeout_ms == 0 || timeout_ms > 5000) {
        timeout_ms = 5000;
    }

    // 网页词库（.wn）：走本地渲染。
    if !inline_mode && check_web_dic_path(&path) {
        let req = json!({ "path": path, "timeout_ms": timeout_ms });
        return match abi::dic_web_debug(&req.to_string()) {
            Some(env) => from_envelope(&env),
            None => err_body("宿主 ABI 未初始化"),
        };
    }

    let content = match &inline_text {
        Some(text) => text.clone(),
        None => {
            let file = Path::new(&abi::app_dir()).join(&path);
            // 与内置实现 `read_text` 一致：按字节读取后做有损 UTF-8 解码，
            // 避免 GBK / ANSI 保存的词库在动态路径下直接报「不是合法 UTF-8」。
            match std::fs::read(&file) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) => return err_body(format!("词库加载失败: {}", e)),
            }
        }
    };

    if doc_sandbox {
        let blocked = doc_sandbox_blocked(&content);
        if !blocked.is_empty() {
            return ok_body(json!({
                "output": "",
                "timedOut": false,
                "segments": [],
                "compileError": format!(
                    "文档示例沙箱模式已拦截可能产生副作用的调用：{}（仅允许纯计算类函数）",
                    blocked.join("、")
                ),
                "hit": true,
            }));
        }
    }

    let exec_req = json!({
        "path": path,
        "content": inline_text,
        "trigger": trigger,
        "timeout_ms": timeout_ms,
        "g": g,
    });
    let env = match abi::dic_debug_exec(&exec_req.to_string()) {
        Some(e) => e,
        None => return err_body("宿主 ABI 未初始化"),
    };
    let host: Value = serde_json::from_str(&env).unwrap_or(Value::Null);
    if host.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return err_body(
            host.get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("词库执行失败"),
        );
    }
    let raw = host.get("data").cloned().unwrap_or(Value::Null);

    let output = raw
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let compile_error = raw
        .get("compileError")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let warnings = raw.get("warnings").cloned().unwrap_or_else(|| json!([]));

    if !compile_error.is_empty() {
        return ok_body(json!({
            "output": "",
            "timedOut": false,
            "segments": [],
            "warnings": warnings,
            "compileError": compile_error,
        }));
    }

    let fell_back = raw
        .get("fellBack")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut resp = json!({
        "output": output,
        "timedOut": raw.get("timedOut").and_then(|v| v.as_bool()).unwrap_or(false),
        "segments": raw.get("segments").cloned().unwrap_or_else(|| json!([])),
        "respStatus": raw.get("respStatus").cloned().unwrap_or_else(|| json!("200")),
        "respHeaders": raw.get("respHeaders").cloned().unwrap_or_else(|| json!([])),
        "hit": !fell_back,
    });

    let mut warns = warnings.as_array().cloned().unwrap_or_default();
    // 文档示例 / 测试执行属线性兜底，不提示「触发词未命中」。
    if fell_back && !doc_sandbox && !inline_mode {
        warns.push(json!({
            "line": raw.get("triggerMissLine").and_then(|v| v.as_i64()).unwrap_or(1),
            "file": "",
            "text": raw.get("triggerMissWarning").and_then(|v| v.as_str()).unwrap_or(""),
            "level": "warning",
        }));
    }
    if !warns.is_empty() {
        resp["warnings"] = Value::Array(warns);
    }
    let error_line = raw.get("errorLine").and_then(|v| v.as_i64()).unwrap_or(0);
    if error_line > 0 {
        resp["errorLine"] = json!(error_line);
    }
    ok_body(resp)
}

/// 文档示例沙箱扫描：引擎内置扫描 + 面板禁用名单。
fn doc_sandbox_blocked(text: &str) -> Vec<String> {
    let mut hit: BTreeSet<String> = abi::sandbox_scan(text).into_iter().collect();
    for line in text.split('\n') {
        // 行内 `//` 之后是注释，不参与扫描。
        let line = line.split("//").next().unwrap_or(line);
        let mut rest = line;
        while let Some(i) = rest.find('$') {
            let after = &rest[i + 1..];
            let end = after
                .char_indices()
                .find(|(_, c)| *c == '$' || c.is_whitespace())
                .map(|(idx, _)| idx)
                .unwrap_or(after.len());
            let name = &after[..end];
            if !name.is_empty()
                && (DOC_SANDBOX_DENY_NAMES.contains(&name)
                    || DOC_SANDBOX_DENY_STEMS.iter().any(|s| name.contains(s)))
            {
                hit.insert(name.to_string());
            }
            rest = &after[end..];
        }
    }
    hit.into_iter().collect()
}

fn field_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn check_file_path(path: &str) -> bool {
    let p = path.replace('\\', "/");
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains(':')
        && !p.split('/').any(|x| x.is_empty() || x == "." || x == "..")
}

fn check_dic_path(path: &str) -> bool {
    check_file_path(path) && path.to_ascii_lowercase().ends_with(".n")
}

fn check_web_dic_path(path: &str) -> bool {
    check_file_path(path) && path.to_ascii_lowercase().ends_with(".wn")
}

// ===================== dic_run =====================

fn dic_run() -> Value {
    let host = std::env::consts::OS;
    if host != "windows" && host != "linux" {
        return err_body("运行仅支持 Windows / Linux 平台");
    }
    let exe_name = if host == "windows" {
        "nebula-dic.exe"
    } else {
        "nebula-dic"
    };
    let exe_path = Path::new(&abi::app_dir())
        .join("private/build/dist")
        .join(exe_name);
    if !exe_path.is_file() {
        return err_body("未找到编译产物，请先点击「编译」");
    }
    let (stdout, stderr) = run_bundle(&exe_path, "main");
    ok_body(json!({ "runOutput": stdout, "runErr": stderr }))
}

/// 运行可执行产物并捕获标准输出 / 错误（限时 60 秒）。
fn run_bundle(exe: &Path, trigger: &str) -> (String, String) {
    let mut child = match Command::new(exe)
        .arg(trigger)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return (String::new(), e.to_string()),
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_handle = stdout.map(|s| std::thread::spawn(move || read_all(s)));
    let err_handle = stderr.map(|s| std::thread::spawn(move || read_all(s)));

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return (String::new(), e.to_string());
            }
        }
    }

    let out = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let err = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    if timed_out {
        let mut e = err;
        if !e.is_empty() && !e.ends_with('\n') {
            e.push('\n');
        }
        e.push_str("运行超时（60 秒），已强制结束子进程");
        return (out, e);
    }
    (out, err)
}

fn read_all(mut r: impl std::io::Read) -> String {
    let mut buf = Vec::new();
    let _ = r.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

// ===================== 线程变量 =====================

fn get_thread_vars(data: &Value) -> Value {
    let mut limit = data.get("limit").and_then(|v| v.as_i64()).unwrap_or(50);
    if limit <= 0 {
        limit = 50;
    }
    let mut skip = data.get("skip").and_then(|v| v.as_i64()).unwrap_or(0);
    if skip < 0 {
        skip = 0;
    }

    let raw: Value = serde_json::from_str(&abi::thread_vars_json()).unwrap_or(Value::Null);
    let map = raw.as_object().cloned().unwrap_or_default();
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort();
    let total = keys.len() as i64;
    let start = skip.min(total) as usize;
    let end = (skip + limit).min(total) as usize;

    let mut items: Vec<Value> = Vec::new();
    for k in &keys[start..end] {
        if let Some(v) = map.get(k) {
            let mut item = var_debug_item(v);
            if let Value::Object(ref mut m) = item {
                m.insert("key".to_string(), json!(k));
            }
            items.push(item);
        }
    }
    ok_body(json!({
        "list": items,
        "total": total,
        "hasMore": (end as i64) < total,
    }))
}

fn set_thread_var(data: &Value) -> Value {
    let key = data.get("key").and_then(|v| v.as_str()).unwrap_or("");
    if key.is_empty() {
        return err_body("线程变量键不能为空");
    }
    let value = data.get("value").and_then(|v| v.as_str()).unwrap_or("");
    match abi::thread_var_set(key, value) {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

fn del_thread_var(data: &Value) -> Value {
    let key = data.get("key").and_then(|v| v.as_str()).unwrap_or("");
    if key.is_empty() {
        return err_body("线程变量键不能为空");
    }
    match abi::thread_var_del(key) {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

fn clear_thread_vars() -> Value {
    match abi::thread_vars_clear() {
        Some(env) => from_envelope(&env),
        None => err_body("宿主 ABI 未初始化"),
    }
}

// ===================== 变量展示 =====================

/// JSON 变量值 → 调试展示结构（类实例 / 指针按文本降级）。
fn var_debug_item(v: &Value) -> Value {
    match v {
        Value::String(s) => string_debug_item(s, 0),
        Value::Bool(b) => json!({ "v": b.to_string(), "t": "布尔" }),
        Value::Number(n) => json!({ "v": n.to_string(), "t": "数值" }),
        Value::Object(_) => json!({ "v": v.to_string(), "t": "字典" }),
        Value::Array(_) => json!({ "v": v.to_string(), "t": "数组" }),
        Value::Null => json!({ "v": "", "t": "未知" }),
    }
}

fn string_debug_item(s: &str, depth: i32) -> Value {
    if s == "true" || s == "false" {
        return json!({ "v": s, "t": "布尔" });
    }
    if s.parse::<f64>().is_ok() {
        return json!({ "v": s, "t": "数值" });
    }
    if depth < 3 {
        if let Ok(j) = serde_json::from_str::<Value>(s) {
            match &j {
                Value::Object(m) => {
                    let mut item = json!({ "v": s, "t": "对象" });
                    if !m.is_empty() {
                        let mut children = serde_json::Map::new();
                        for (k, cv) in m {
                            children.insert(k.clone(), json_debug_item(cv, depth + 1));
                        }
                        item["children"] = Value::Object(children);
                    }
                    return item;
                }
                Value::Array(a) => {
                    let mut item = json!({ "v": s, "t": "数组" });
                    if !a.is_empty() {
                        let mut children = serde_json::Map::new();
                        for (idx, cv) in a.iter().enumerate() {
                            children.insert(idx.to_string(), json_debug_item(cv, depth + 1));
                        }
                        item["children"] = Value::Object(children);
                    }
                    return item;
                }
                _ => {}
            }
        }
    }
    json!({ "v": s, "t": "字符串" })
}

fn json_debug_item(v: &Value, depth: i32) -> Value {
    match v {
        Value::String(s) => string_debug_item(s, depth),
        Value::Bool(b) => json!({ "v": b.to_string(), "t": "布尔" }),
        Value::Number(n) => json!({ "v": n.to_string(), "t": "数值" }),
        Value::Object(_) => json!({ "v": v.to_string(), "t": "对象" }),
        Value::Array(_) => json!({ "v": v.to_string(), "t": "数组" }),
        Value::Null => json!({ "v": "", "t": "未知" }),
    }
}

// ===================== 辅助 =====================

fn ok_body(data: Value) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("status".to_string(), json!("ok"));
    if let Value::Object(m) = data {
        for (k, v) in m {
            obj.insert(k, v);
        }
    } else if !data.is_null() {
        obj.insert("data".to_string(), data);
    }
    Value::Object(obj)
}

fn err_body(msg: impl Into<String>) -> Value {
    json!({ "status": "error", "error": msg.into() })
}

fn from_envelope(env: &str) -> Value {
    let v: Value = serde_json::from_str(env).unwrap_or(Value::Null);
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        ok_body(v.get("data").cloned().unwrap_or(Value::Null))
    } else {
        err_body(
            v.get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("调试操作失败"),
        )
    }
}
