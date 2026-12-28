use super::*;
use std::os::raw::c_void;

// ---------------------------------------------------------------------------
// 宿主函数注入
// ---------------------------------------------------------------------------

pub type NebulaHostFunc =
    extern "C" fn(name: *const c_char, args_json: *const c_char) -> *mut c_char;

/// 已注入的宿主函数名（供 [NebulaClose] 回收）。
pub(super) fn injected() -> &'static Mutex<Vec<String>> {
    static INJECTED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    INJECTED.get_or_init(|| Mutex::new(Vec::new()))
}

/// 宿主注入全局函数的能力声明（函数名 → 能力代码列表），同为进程级元数据。
pub(super) fn injected_caps() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static CAPS: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    CAPS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 解析能力声明 JSON：必须是字符串数组且元素非空。
fn parse_caps_json(raw: &str) -> Option<Vec<String>> {
    let list: Vec<String> = serde_json::from_str(raw).ok()?;
    if list.iter().any(|c| c.trim().is_empty()) {
        return None;
    }
    Some(list)
}

/// 为已注入的宿主全局函数声明所需能力（元数据，供宿主 / 沙箱策略放行判定）。
///
/// `caps_json` 是稳定能力代码数组（如 `["device.info"]`，与内置目录同一套词表）。
/// 返回 JSON 信封；函数未注入或 JSON 非法时返回错误信封。引擎不代替宿主强制执行。
#[no_mangle]
pub extern "C" fn NebulaSetInjectFuncCaps(
    name: *const c_char,
    caps_json: *const c_char,
) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        if name.trim().is_empty() {
            return err_env("设置注入函数能力失败：函数名为空");
        }
        let raw = unsafe { cstr(caps_json) };
        let Some(caps) = parse_caps_json(&raw) else {
            return err_env("设置注入函数能力失败：能力声明必须是字符串数组");
        };
        if !injected().lock().unwrap().iter().any(|n| n == &name) {
            return err_env(format!("设置注入函数能力失败：函数尚未注入：{name}"));
        }
        injected_caps().lock().unwrap().insert(name, caps);
        ok_env(serde_json::Value::Null)
    })
}

/// 读取宿主注入函数声明的能力代码（JSON 信封，`data` 为字符串数组；未声明时为 `[]`）。
#[no_mangle]
pub extern "C" fn NebulaGetInjectFuncCaps(name: *const c_char) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        let caps = injected_caps()
            .lock()
            .unwrap()
            .get(&name)
            .cloned()
            .unwrap_or_default();
        ok_env(serde_json::json!(caps))
    })
}

/// 注入（或覆盖）一个由宿主实现的全局字典函数，实现体由 func 回调承载。
#[no_mangle]
pub extern "C" fn NebulaInjectFunc(
    name: *const c_char,
    l: u32,
    unlimited: bool,
    func: NebulaHostFunc,
) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        if name.trim().is_empty() {
            return err_env("注入函数失败：函数名为空");
        }
        if (func as usize) == 0 {
            return err_env("注入函数失败：函数指针为空");
        }
        let fname = name.clone();
        crate::builtins::register(
            &name,
            l,
            unlimited,
            move |d: &mut crate::runtime::core::inputs::DicInputs| {
                let args: Vec<String> = d
                    .inputs
                    .list
                    .iter()
                    .skip(1)
                    .map(crate::runtime::core::value::convert::any_to_string)
                    .collect();
                let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "[]".to_string());
                let cname = CString::new(fname.as_str()).unwrap_or_default();
                let cargs = CString::new(args_json).unwrap_or_default();
                let ret = func(cname.as_ptr(), cargs.as_ptr());
                let text = unsafe { take_host_string(ret) };
                host_result(&text)
            },
        );
        let mut g = injected().lock().unwrap();
        if !g.iter().any(|n| n == &name) {
            g.push(name);
        }
        ok_env(serde_json::Value::Null)
    })
}

/// 注销一个宿主注入的函数（与 [NebulaInjectFunc] 对应；未注入时为空操作）。
#[no_mangle]
pub extern "C" fn NebulaRemoveFunc(name: *const c_char) -> *mut c_char {
    guard(|| {
        let name = unsafe { cstr(name) };
        if !name.is_empty() {
            crate::builtins::unregister(&name);
        }
        injected().lock().unwrap().retain(|n| n != &name);
        injected_caps().lock().unwrap().remove(&name);
        ok_env(serde_json::Value::Null)
    })
}

// ---------------------------------------------------------------------------
// 调用运行中的星云进程
// ---------------------------------------------------------------------------

/// 运行中进程写出的 SDK 发现文件：{url,key,dic}。位于 <数据目录>/private/面板/sdk.json。
pub(super) fn sdk_discovery() -> Result<serde_json::Value, String> {
    let path = crate::base::paths::app_dir_path()
        .join("private")
        .join("面板")
        .join("sdk.json");
    let text = std::fs::read_to_string(&path).map_err(|_| {
        format!(
            "未找到运行中的星云进程：{}（请先启动应用并加载 管理面板）",
            path.display()
        )
    })?;
    serde_json::from_str(&text).map_err(|e| format!("SDK 发现文件不是合法 JSON：{e}"))
}

/// 从运行中进程的 WebSocket 读取指定 id 的响应；忽略服务端主动推送。
pub(super) fn ws_read_response(
    ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    id: &str,
) -> Result<serde_json::Value, String> {
    loop {
        let msg = ws
            .read()
            .map_err(|e| format!("读取运行中星云进程响应失败：{e}"))?;
        let text = match msg {
            tungstenite::Message::Text(t) => t.as_str().to_string(),
            tungstenite::Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
            tungstenite::Message::Ping(p) => {
                let _ = ws.send(tungstenite::Message::Pong(p));
                continue;
            }
            tungstenite::Message::Close(_) => {
                return Err("运行中星云进程已断开连接".to_string());
            }
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if v.get("id").and_then(|x| x.as_str()) == Some(id) {
            return Ok(v);
        }
    }
}

/// 经运行中面板的 WebSocket 执行词库函数；dic 为空时使用发现文件里的默认词库。
pub(super) fn call_running(dic: &str, func: &str, args_json: &str) -> Result<String, String> {
    let discovery = sdk_discovery()?;
    let url = discovery
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "SDK 发现文件缺少 url".to_string())?
        .to_string();
    let key = discovery
        .get("key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let dic = if dic.trim().is_empty() {
        discovery
            .get("dic")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        dic.to_string()
    };
    let args: serde_json::Value = if args_json.trim().is_empty() {
        serde_json::json!([])
    } else {
        serde_json::from_str(args_json)
            .map_err(|e| format!("NebulaCallRunning：参数必须是 JSON 数组：{e}"))?
    };

    let (mut ws, _) = tungstenite::connect(url.as_str())
        .map_err(|e| format!("连接运行中星云进程失败（{url}）：{e}"))?;
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = ws.get_ref() {
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(20)));
    }

    let auth = serde_json::json!({
        "id": "nebula-sdk-auth",
        "type": "check_opui_key",
        "data": { "key": key },
    });
    ws.send(tungstenite::Message::text(auth.to_string()))
        .map_err(|e| format!("发送认证请求失败：{e}"))?;
    let resp = ws_read_response(&mut ws, "nebula-sdk-auth")?;
    if resp
        .get("data")
        .and_then(|d| d.get("valid"))
        .and_then(|v| v.as_bool())
        != Some(true)
    {
        return Err("运行中面板认证失败：快捷登录码已失效".to_string());
    }

    let mut data = serde_json::Map::new();
    data.insert("path".to_string(), serde_json::json!(dic));
    data.insert("func".to_string(), serde_json::json!(func));
    if let Some(list) = args.as_array() {
        for (i, v) in list.iter().enumerate() {
            let text = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            data.insert(format!("参数{i}"), serde_json::json!(text));
        }
    }
    let req = serde_json::json!({
        "id": "nebula-sdk-call",
        "type": "sdk_call",
        "data": serde_json::Value::Object(data),
    });
    ws.send(tungstenite::Message::text(req.to_string()))
        .map_err(|e| format!("发送调用请求失败：{e}"))?;
    let resp = ws_read_response(&mut ws, "nebula-sdk-call")?;
    let data = resp
        .get("data")
        .ok_or_else(|| "运行中星云进程返回缺少 data".to_string())?;
    if data.get("status").and_then(|v| v.as_str()) == Some("error") {
        return Err(data
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("运行中星云进程执行失败")
            .to_string());
    }
    match data.get("output") {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(v) => Ok(v.to_string()),
        None => Ok(data.to_string()),
    }
}

/// 调用运行中的星云进程执行词库函数；dic 为空时使用发现文件里的默认词库（管理面板/配置）。
#[no_mangle]
pub extern "C" fn NebulaCallRunning(
    dic: *const c_char,
    func: *const c_char,
    args_json: *const c_char,
) -> *mut c_char {
    guard(|| {
        let (dic, func, args) = unsafe { (cstr(dic), cstr(func), cstr(args_json)) };
        if func.trim().is_empty() {
            return err_env("NebulaCallRunning：函数名不能为空");
        }
        match call_running(&dic, &func, &args) {
            Ok(out) => ok_env(serde_json::json!(out)),
            Err(e) => err_env(e),
        }
    })
}

/// 调用运行中面板的管理面板公开函数（等价 NebulaCallRunning 传空 dic）。
#[no_mangle]
pub extern "C" fn NebulaPanelCall(func: *const c_char, args_json: *const c_char) -> *mut c_char {
    guard(|| {
        let (func, args) = unsafe { (cstr(func), cstr(args_json)) };
        if func.trim().is_empty() {
            return err_env("NebulaPanelCall：函数名不能为空");
        }
        match call_running("", &func, &args) {
            Ok(out) => ok_env(serde_json::json!(out)),
            Err(e) => err_env(e),
        }
    })
}

/// 读取宿主回调返回的字符串并释放其内存（约定由宿主用 C malloc 分配）。
pub(super) unsafe fn take_host_string(p: *mut c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(p).to_string_lossy().into_owned();
    libc::free(p as *mut c_void);
    s
}

/// 把宿主回调返回的文本转为引擎结果：优先按 JSON 信封解释，否则原样作为字符串。
pub(super) fn host_result(text: &str) -> crate::Result<crate::Value> {
    if let Ok(j) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(obj) = j.as_object() {
            if let Some(ok) = obj.get("ok").and_then(|v| v.as_bool()) {
                if !ok {
                    let msg = obj
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("宿主函数执行失败")
                        .to_string();
                    return Err(crate::EngineError::new(msg));
                }
                return Ok(match obj.get("data") {
                    Some(serde_json::Value::String(s)) => crate::Value::Str(s.clone()),
                    Some(serde_json::Value::Null) | None => crate::Value::Str(String::new()),
                    Some(v) => crate::runtime::core::value::convert::json_to_value(v),
                });
            }
        }
    }
    Ok(crate::Value::Str(text.to_string()))
}
