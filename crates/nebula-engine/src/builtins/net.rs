//! 网络访问类内置函数。

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::value::{Val, Value};

use super::reg;

/// 云工具连接探测回调（由 cloudtool 插件启动时注入）。
static CLOUD_TOOL_CONNECTED: OnceLock<fn() -> bool> = OnceLock::new();

/// 注入「云工具是否已连接」的探测函数（避免循环引用）；
/// 未注入时 `云工具状态` 恒为 `"false"`。
pub fn set_cloud_tool_connected(f: fn() -> bool) {
    let _ = CLOUD_TOOL_CONNECTED.set(f);
}

fn cloud_tool_connected() -> bool {
    CLOUD_TOOL_CONNECTED
        .get()
        .copied()
        .map(|f| f())
        .unwrap_or(false)
}

pub fn register() {
    // 访问 <url> [headers]
    reg("访问", 2, false, access_get);
    // 访问POST <url> <body> [headers]
    reg("访问POST", 3, false, access_post);
    // 访问字节 <url> [header]：GET 并返回**原始字节**（二进制安全；4xx/5xx 也返回体）。
    reg("访问字节", 2, false, access_bytes);
    // 访问上传 <url> <字段名> <文件名> <数据> [header] [附加字段JSON]：POST multipart/form-data，返回响应体文本。
    reg("访问上传", 6, false, access_upload);
    // 访问方法 <方法> <url> [体] [header]：任意 HTTP 方法（PUT / PATCH / DELETE …），返回响应体文本。
    reg("访问方法", 4, false, access_method);
    // 访问转发 <url>
    reg("访问转发", 1, false, request_forward);
    // 创建访问 <url>
    reg("创建访问", 1, false, new_request);

    // 腾讯接口
    reg("腾讯接口", 7, false, tencent_get_api);

    // 云工具状态：查询是否已连接云工具（真实连接态由 cloudtool 插件经
    // `set_cloud_tool_connected` 注入；未装该插件时恒为 "false"）。
    reg("云工具状态", 0, false, |_d| {
        Ok(Value::Str(
            if cloud_tool_connected() {
                "true"
            } else {
                "false"
            }
            .to_string(),
        ))
    });
}

// ===================== 通用工具 =====================

fn ensure_scheme(url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("http://{}", url)
    }
}

fn build_agent(timeout_secs: Option<u64>, no_redirect: bool) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new();
    if let Some(t) = timeout_secs {
        b = b.timeout(Duration::from_secs(t));
    }
    if no_redirect {
        b = b.redirects(0);
    }
    b.build()
}

fn read_bytes(resp: ureq::Response) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut r = resp.into_reader();
    let _ = r.read_to_end(&mut buf);
    buf
}

fn read_body(resp: ureq::Response) -> String {
    String::from_utf8_lossy(&read_bytes(resp)).to_string()
}

fn json_headers(v: Option<&Value>) -> Option<HashMap<String, String>> {
    // 原样 JSON 框存下的对象直接使用，省去「序列化 → 解析」。
    let j = match v? {
        Value::Str(s) => serde_json::from_str::<serde_json::Value>(s).ok()?,
        v @ (Value::Map(_) | Value::List(_)) => crate::util::value_to_json(v),
        v => serde_json::from_str::<serde_json::Value>(&crate::util::any_to_string(v)).ok()?,
    };
    match j {
        serde_json::Value::Object(o) => {
            let mut m = HashMap::new();
            for (k, v) in o {
                if let Some(x) = v.as_str() {
                    m.insert(k, x.to_string());
                }
            }
            Some(m)
        }
        _ => None,
    }
}

// ===================== 访问 / 访问POST / 访问转发 =====================

fn access_get(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let agent = build_agent(Some(15), false);
    let mut req = agent.get(&url).set("User-Agent", "Nebula-Client/1.0");
    if d.inputs.len() == 2 {
        if let Some(hs) = json_headers(d.inputs.get(2)) {
            for (k, v) in hs {
                req = req.set(&k, &v);
            }
        }
    }
    match req.call() {
        Ok(r) => Ok(Value::Str(read_body(r))),
        Err(ureq::Error::Status(_, r)) => Ok(Value::Str(read_body(r))),
        Err(e) => Err(super::err(format!("GET访问失败: {}", e))),
    }
}

fn access_post(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let body = d.inputs.string(2);
    let ctype = if crate::util::is_json(&body) {
        "application/json"
    } else {
        "application/x-www-form-urlencoded"
    };
    let agent = build_agent(Some(15), false);
    let mut req = agent
        .post(&url)
        .set("User-Agent", "Nebula-Client/1.0")
        .set("Content-Type", ctype);
    if d.inputs.len() == 3 {
        if let Some(hs) = json_headers(d.inputs.get(3)) {
            for (k, v) in hs {
                req = req.set(&k, &v);
            }
        }
    }
    match req.send_string(&body) {
        Ok(r) => Ok(Value::Str(read_body(r))),
        Err(ureq::Error::Status(_, r)) => Ok(Value::Str(read_body(r))),
        Err(e) => Err(super::err(format!("POST访问失败: {}", e))),
    }
}

/// `$访问方法 <方法> <url> [体] [header]$`：任意 HTTP 方法（PUT / PATCH / DELETE …），返回响应体文本。
fn access_method(d: &mut DicInputs) -> Result<Value> {
    let method = d.inputs.string(1).trim().to_uppercase();
    if method.is_empty() {
        return Err(super::err("访问方法失败: 方法为空"));
    }
    let url = ensure_scheme(&d.inputs.string(2));
    let body = d.inputs.string(3);
    let agent = build_agent(Some(15), false);
    let mut req = agent
        .request(&method, &url)
        .set("User-Agent", "Nebula-Client/1.0");
    if !body.is_empty() {
        let ctype = if crate::util::is_json(&body) {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        req = req.set("Content-Type", ctype);
    }
    if d.inputs.len() == 4 {
        if let Some(hs) = json_headers(d.inputs.get(4)) {
            for (k, v) in hs {
                req = req.set(&k, &v);
            }
        }
    }
    let r = if body.is_empty() {
        req.call()
    } else {
        req.send_string(&body)
    };
    match r {
        Ok(resp) => Ok(Value::Str(read_body(resp))),
        Err(ureq::Error::Status(_, resp)) => Ok(Value::Str(read_body(resp))),
        Err(e) => Err(super::err(format!("{}访问失败: {}", method, e))),
    }
}

/// 把「数据」参数解析为字节：字节值 / 本地文件 / data URL / Base64 / http(s) 链接（先下载）。
fn resolve_bytes(v: Option<&Value>, text: &str) -> std::result::Result<Vec<u8>, String> {
    if let Some(Value::Bytes(b)) = v {
        return Ok((**b).clone());
    }
    let t = text.trim();
    if t.is_empty() {
        return Err("数据为空".to_string());
    }
    if let Some(rest) = t.strip_prefix("data:") {
        let b64 = rest.split(',').nth(1).unwrap_or(rest);
        return crate::util::base64_decode(b64)
            .ok_or_else(|| "data URL 不是合法 Base64".to_string());
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        let resp = build_agent(Some(30), false)
            .get(t)
            .set("User-Agent", "Nebula-Client/1.0")
            .call()
            .map_err(|e| format!("下载失败: {}", e))?;
        return Ok(read_bytes(resp));
    }
    let p = std::path::Path::new(t);
    if p.is_file() {
        return std::fs::read(p).map_err(|e| format!("读取文件失败: {}", e));
    }
    crate::util::base64_decode(t)
        .ok_or_else(|| "数据既不是文件/链接，也不是合法 Base64".to_string())
}

/// `$访问字节 <url> [header]$`：GET 并返回原始字节（二进制安全）。
fn access_bytes(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let agent = build_agent(Some(15), false);
    let mut req = agent.get(&url).set("User-Agent", "Nebula-Client/1.0");
    if d.inputs.len() == 2 {
        if let Some(hs) = json_headers(d.inputs.get(2)) {
            for (k, v) in hs {
                req = req.set(&k, &v);
            }
        }
    }
    match req.call() {
        Ok(r) => Ok(Value::Bytes(Arc::new(read_bytes(r)))),
        Err(ureq::Error::Status(_, r)) => Ok(Value::Bytes(Arc::new(read_bytes(r)))),
        Err(e) => Err(super::err(format!("访问字节失败: {}", e))),
    }
}

/// `$访问上传 <url> <字段名> <文件名> <数据> [header] [附加字段JSON]$`：POST multipart/form-data，返回响应体文本。
fn access_upload(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let field = d.inputs.string(2);
    let name = d.inputs.string(3);
    let data = match resolve_bytes(d.inputs.get(4), &d.inputs.string(4)) {
        Ok(b) => b,
        Err(e) => return Err(super::err(e)),
    };
    // 第 6 参数为附加表单字段（JSON 对象 / 原样 JSON 框），与文件同在一份 multipart 里。
    let mut files: HashMap<String, HashMap<String, Vec<u8>>> = HashMap::new();
    files.entry(field).or_default().insert(name, data);
    let (body, ctype) = build_multipart(&files, "", d.inputs.get(6));
    let agent = build_agent(Some(30), false);
    let mut req = agent
        .post(&url)
        .set("User-Agent", "Nebula-Client/1.0")
        .set("Content-Type", &ctype);
    if d.inputs.len() >= 5 {
        if let Some(hs) = json_headers(d.inputs.get(5)) {
            for (k, v) in hs {
                req = req.set(&k, &v);
            }
        }
    }
    match req.send_bytes(&body) {
        Ok(r) => Ok(Value::Str(read_body(r))),
        Err(ureq::Error::Status(_, r)) => Ok(Value::Str(read_body(r))),
        Err(e) => Err(super::err(format!("访问上传失败: {}", e))),
    }
}

fn request_forward(d: &mut DicInputs) -> Result<Value> {
    let target = ensure_scheme(&d.inputs.string(1));
    // `_请求数据_` 由 webdic 注入到**当前词库的实例根**，不能用进程级线程变量表读取。
    let Some(reqv) = d.v.root().get_raw("_请求数据_") else {
        return Err(super::err("无法获取原始请求"));
    };
    let Value::Map(map) = reqv else {
        return Err(super::err("原始请求类型错误"));
    };

    // 字段对齐 `_请求数据_` 的结构：`type`=请求方法、`headers`=请求头、`body`=原始请求体。
    let method = match map.get("type") {
        Some(Value::Str(s)) if !s.is_empty() => s.to_uppercase(),
        _ => "GET".to_string(),
    };
    let body = map
        .get("body")
        .map(crate::util::any_to_string)
        .unwrap_or_default();

    let agent = build_agent(Some(15), false);
    let mut req = agent.request(&method, &target);
    if let Some(Value::Map(hs)) = map.get("headers") {
        for (k, v) in hs.iter() {
            if let Value::Str(s) = v {
                req = req.set(k, s);
            }
        }
    }
    let res = if body.is_empty() {
        req.call()
    } else {
        req.send_string(&body)
    };
    match res {
        Ok(r) => Ok(Value::Str(read_body(r))),
        Err(ureq::Error::Status(_, r)) => Ok(Value::Str(read_body(r))),
        Err(e) => Err(super::err(format!("转发请求失败: {}", e))),
    }
}

// ===================== 创建访问（面对像） =====================

struct AccessResponse {
    status_text: String,
    status: u16,
    headers: Vec<(String, String)>,
    data: Vec<u8>,
}

struct AccessRequest {
    type_: String,
    host: String,
    headers: HashMap<String, String>,
    timeout: i64,
    files: HashMap<String, HashMap<String, Vec<u8>>>,
    body: String,
    res: Option<AccessResponse>,
    stop_redirect: bool,
}

fn new_request(d: &mut DicInputs) -> Result<Value> {
    let set_url = ensure_scheme(&d.inputs.string(1));
    let state = Arc::new(Mutex::new(AccessRequest {
        type_: "get".to_string(),
        host: set_url.clone(),
        headers: HashMap::new(),
        timeout: 0,
        files: HashMap::new(),
        body: String::new(),
        res: None,
        stop_redirect: false,
    }));
    Ok(Value::Class(build_access_class(state, set_url)))
}

fn build_access_class(state: Arc<Mutex<AccessRequest>>, addr: String) -> Arc<DicClass> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    m.insert("切换GET".into(), method_switch(state.clone(), "get", false));
    m.insert(
        "切换POST".into(),
        method_switch(state.clone(), "post", true),
    );
    m.insert("切换PUT".into(), method_switch(state.clone(), "put", true));
    m.insert(
        "切换DELETE".into(),
        method_switch(state.clone(), "delete", true),
    );
    m.insert(
        "切换PATCH".into(),
        method_switch(state.clone(), "patch", true),
    );
    m.insert(
        "切换HEAD".into(),
        method_switch(state.clone(), "head", false),
    );
    m.insert(
        "切换OPTIONS".into(),
        method_switch(state.clone(), "options", false),
    );
    m.insert("禁用跳转".into(), set_redirect(state.clone(), true));
    m.insert("启用跳转".into(), set_redirect(state.clone(), false));
    m.insert("设置头部".into(), set_headers_fn(state.clone()));
    m.insert("设置超时".into(), set_timeout_fn(state.clone()));
    m.insert("POST".into(), set_post_fn(state.clone()));
    m.insert("POST文件".into(), post_file_fn(state.clone()));
    {
        let st = state.clone();
        m.insert(
            "发送".into(),
            Arc::new(move |_d: &mut DicInputs| send_request(&st)),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "全部内容".into(),
            Arc::new(move |_d: &mut DicInputs| access_all_content(&st)),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "内容".into(),
            Arc::new(move |_d: &mut DicInputs| access_content(&st)),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "获取流式数据".into(),
            Arc::new(move |_d: &mut DicInputs| open_stream(&st)),
        );
    }

    let local_value = Val::arc();
    local_value.set("地址", Value::Str(addr));
    Arc::new(DicClass {
        local_value,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    })
}

fn method_switch(
    state: Arc<Mutex<AccessRequest>>,
    method: &'static str,
    with_body: bool,
) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        let mut st = state.lock().unwrap();
        st.type_ = method.to_string();
        if with_body && d.inputs.len() == 1 {
            st.body = d.inputs.string(1);
        }
        Ok(Value::Str(String::new()))
    })
}

fn set_redirect(state: Arc<Mutex<AccessRequest>>, stop: bool) -> NasFunc {
    Arc::new(move |_d: &mut DicInputs| {
        state.lock().unwrap().stop_redirect = stop;
        Ok(Value::Str(String::new()))
    })
}

fn set_headers_fn(state: Arc<Mutex<AccessRequest>>) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        if let Some(map) = json_headers(d.inputs.get(1)) {
            state.lock().unwrap().headers = map;
        }
        Ok(Value::Str(String::new()))
    })
}

fn set_timeout_fn(state: Arc<Mutex<AccessRequest>>) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        state.lock().unwrap().timeout = d.inputs.int(1);
        Ok(Value::Str(String::new()))
    })
}

fn set_post_fn(state: Arc<Mutex<AccessRequest>>) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        let mut st = state.lock().unwrap();
        st.type_ = "post".to_string();
        st.body = d.inputs.string(1);
        Ok(Value::Str(String::new()))
    })
}

fn post_file_fn(state: Arc<Mutex<AccessRequest>>) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        let mut st = state.lock().unwrap();
        st.type_ = "post".to_string();
        let field = d.inputs.string(1);
        let entry = st.files.entry(field.clone()).or_default();
        if d.inputs.len() == 2 {
            entry.insert(field.clone(), d.inputs.string(2).into_bytes());
        } else {
            entry.insert(d.inputs.string(2), d.inputs.string(3).into_bytes());
        }
        Ok(Value::Str(String::new()))
    })
}

fn send_request(state: &Arc<Mutex<AccessRequest>>) -> Result<Value> {
    let resp = {
        let st = state.lock().unwrap();
        execute_request(&st, false)?
    };

    let status = resp.status();
    let status_text = resp.status_text().to_string();
    let mut hs = Vec::new();
    for name in resp.headers_names() {
        for v in resp.all(&name) {
            hs.push((name.clone(), v.to_string()));
        }
    }
    let data = read_bytes(resp);

    let mut st = state.lock().unwrap();
    st.res = Some(AccessResponse {
        status_text,
        status,
        headers: hs,
        data,
    });
    Ok(Value::Str(String::new()))
}

/// 按请求对象配置发起请求并返回响应（「发送」与「获取流式数据」共用）。
fn execute_request(st: &AccessRequest, stream: bool) -> Result<ureq::Response> {
    let mut method = st.type_.to_uppercase();
    if method.is_empty() {
        method = "GET".to_string();
    }
    let agent = build_request_agent(st, stream);
    let mut req = agent
        .request(&method, &st.host)
        .set("User-Agent", "Nebula-Client/1.0");
    for (k, v) in &st.headers {
        req = req.set(k, v);
    }

    let result = if method == "GET" || method == "HEAD" || method == "OPTIONS" {
        req.call()
    } else if st.files.is_empty() {
        let ctype = if crate::util::is_json(&st.body) {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        req.set("Content-Type", ctype).send_string(&st.body)
    } else {
        let (data, ctype) = build_multipart(&st.files, &st.body, None);
        req.set("Content-Type", &ctype).send_bytes(&data)
    };

    match result {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(_, r)) => Ok(r),
        Err(e) => Err(super::err(format!("请求发送失败: {}", e))),
    }
}

/// 超时策略：`发送` 用整体超时（要求超时时间内收发完）；流式不设整体超时，改为
/// 连接与单次读取超时，避免长连接（SSE）被总时长截断。
fn build_request_agent(st: &AccessRequest, stream: bool) -> ureq::Agent {
    let secs = if st.timeout > 0 {
        st.timeout as u64
    } else {
        15
    };
    let mut b = ureq::AgentBuilder::new();
    if stream {
        b = b
            .timeout_connect(Duration::from_secs(secs))
            .timeout_read(Duration::from_secs(secs));
    } else {
        b = b.timeout(Duration::from_secs(secs));
    }
    if st.stop_redirect {
        b = b.redirects(0);
    }
    b.build()
}

fn form_value_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => crate::util::value_to_json(other).to_string(),
    }
}

fn build_multipart(
    files: &HashMap<String, HashMap<String, Vec<u8>>>,
    body: &str,
    body_value: Option<&Value>,
) -> (Vec<u8>, String) {
    let boundary = "----NebulaFormBoundary7MA4YWxkTrZu0gW";
    let mut out: Vec<u8> = Vec::new();
    for (field, map) in files {
        for (name, data) in map {
            out.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
            out.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                    field, name
                )
                .as_bytes(),
            );
            out.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
            out.extend_from_slice(data);
            out.extend_from_slice(b"\r\n");
        }
    }
    // 附加字段：原样 JSON 框存下的对象直接使用，否则按 JSON / 表单文本解析。
    let fields: Option<Vec<(String, String)>> = match body_value {
        Some(Value::Map(m)) => Some(
            m.iter()
                .map(|(k, v)| (k.clone(), form_value_text(v)))
                .collect(),
        ),
        _ if !body.is_empty() => {
            match serde_json::from_str::<serde_json::Value>(body) {
                Ok(serde_json::Value::Object(o)) => Some(
                    o.into_iter()
                        .map(|(k, v)| {
                            (
                                k,
                                v.as_str()
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| v.to_string()),
                            )
                        })
                        .collect(),
                ),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(fields) = fields {
        for (k, val) in fields {
            out.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
            out.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{}\"\r\n\r\n", k).as_bytes(),
            );
            out.extend_from_slice(val.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    } else if !body.is_empty() {
        for pair in body.split('&') {
            if pair.is_empty() {
                continue;
            }
            let mut it = pair.splitn(2, '=');
            let k = it.next().unwrap_or("");
            let v = it.next().unwrap_or("");
            out.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
            out.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{}\"\r\n\r\n", k).as_bytes(),
            );
            out.extend_from_slice(v.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(format!("--{}--\r\n", boundary).as_bytes());
    (out, format!("multipart/form-data; boundary={}", boundary))
}

fn access_content(state: &Arc<Mutex<AccessRequest>>) -> Result<Value> {
    let st = state.lock().unwrap();
    match &st.res {
        Some(r) => Ok(Value::Str(String::from_utf8_lossy(&r.data).to_string())),
        None => Ok(Value::Str(String::new())),
    }
}

fn access_all_content(state: &Arc<Mutex<AccessRequest>>) -> Result<Value> {
    let st = state.lock().unwrap();

    let mut files_json = serde_json::Map::new();
    for (field, map) in &st.files {
        let mut inner = serde_json::Map::new();
        for (name, data) in map {
            inner.insert(
                name.clone(),
                serde_json::Value::String(crate::util::base64_encode(data)),
            );
        }
        files_json.insert(field.clone(), serde_json::Value::Object(inner));
    }

    let res_json = match &st.res {
        Some(r) => {
            let mut hm = serde_json::Map::new();
            for (k, v) in &r.headers {
                let e = hm
                    .entry(k.clone())
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                if let serde_json::Value::Array(a) = e {
                    a.push(serde_json::Value::String(v.clone()));
                }
            }
            serde_json::json!({
                "StatusText": r.status_text,
                "Status": r.status,
                "Headers": serde_json::Value::Object(hm),
                "Data": "已屏蔽",
            })
        }
        None => serde_json::Value::Null,
    };

    let v = serde_json::json!({
        "Type": st.type_,
        "Host": st.host,
        "Headers": st.headers,
        "Timeout": st.timeout,
        "Files": serde_json::Value::Object(files_json),
        "Body": st.body,
        "Res": res_json,
        "StopRedirect": st.stop_redirect,
    });
    Ok(Value::Str(serde_json::to_string(&v).unwrap_or_default()))
}

// ===================== 获取流式数据（流对象） =====================

/// 流对象状态：持有响应体读取器，读尽或关闭后置为 `None`。
struct DataStream {
    reader: Option<Box<dyn Read + Send + Sync + 'static>>,
    ended: bool,
}

/// `$a.获取流式数据$`：按请求对象的当前配置发起请求，返回「流对象」（面对像）。
/// 不做整体超时，可边收边读；用 `$流.读取$` 逐片取数据、`$流.关闭$` 提前断开。
fn open_stream(state: &Arc<Mutex<AccessRequest>>) -> Result<Value> {
    let resp = {
        let st = state.lock().unwrap();
        execute_request(&st, true)?
    };
    let stream = Arc::new(Mutex::new(DataStream {
        reader: Some(resp.into_reader()),
        ended: false,
    }));

    let mut m: HashMap<String, NasFunc> = HashMap::new();
    {
        let s = stream.clone();
        m.insert(
            "读取".into(),
            Arc::new(move |_d: &mut DicInputs| stream_read(&s)),
        );
    }
    {
        let s = stream.clone();
        m.insert(
            "关闭".into(),
            Arc::new(move |_d: &mut DicInputs| stream_close(&s)),
        );
    }
    Ok(Value::Class(Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    })))
}

/// `$流.读取$`：阻塞读取下一片数据；流已结束返回空串（可据此结束循环）。
/// 返回的是底层分片，不保证按 SSE 事件边界切分，需自行按 `\n\n` / `data:` 解析。
fn stream_read(state: &Arc<Mutex<DataStream>>) -> Result<Value> {
    let mut st = state.lock().unwrap();
    if st.ended {
        return Ok(Value::Str(String::new()));
    }
    let mut buf = [0u8; 4096];
    let read = match st.reader.as_mut() {
        Some(r) => match r.read(&mut buf) {
            Ok(n) if n > 0 => Ok(Some(String::from_utf8_lossy(&buf[..n]).to_string())),
            Ok(_) => Ok(None),
            Err(e) => Err(format!("流式读取失败: {}", e)),
        },
        None => Ok(None),
    };
    match read {
        Ok(Some(chunk)) => Ok(Value::Str(chunk)),
        Ok(None) => {
            st.ended = true;
            st.reader = None;
            Ok(Value::Str(String::new()))
        }
        Err(msg) => {
            st.ended = true;
            st.reader = None;
            Err(super::err(msg))
        }
    }
}

/// `$流.关闭$`：丢弃读取器提前断开，之后 `读取` 一律返回空串。
fn stream_close(state: &Arc<Mutex<DataStream>>) -> Result<Value> {
    let mut st = state.lock().unwrap();
    st.ended = true;
    st.reader = None;
    Ok(Value::Str(String::new()))
}

// ===================== 腾讯接口 =====================

struct TencentApi {
    secret_id: String,
    secret_key: String,
    host: String,
    service: String,
    action: String,
    version: String,
    region: String,
}

fn tencent_get_api(d: &mut DicInputs) -> Result<Value> {
    let api = Arc::new(TencentApi {
        secret_id: d.inputs.string(1),
        secret_key: d.inputs.string(2),
        host: d.inputs.string(3),
        service: d.inputs.string(4),
        action: d.inputs.string(5),
        version: d.inputs.string(6),
        region: d.inputs.string(7),
    });
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    m.insert(
        "调用".into(),
        Arc::new(move |d: &mut DicInputs| {
            // 原样 JSON 框存下的对象直接使用，省去「序列化 → 解析」。
            let payload: serde_json::Value = match d.inputs.get(1) {
                Some(v @ (Value::Map(_) | Value::List(_))) => crate::util::value_to_json(v),
                _ => serde_json::from_str(&d.inputs.string(1))
                    .map_err(|_| super::err("json解析失败"))?,
            };
            let res = tencent_request(&api, payload)?;
            Ok(Value::Str(res))
        }),
    );
    Ok(Value::Class(Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    })))
}

fn hex_encode(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    hex_encode(&h.finalize())
}

fn hmac_sha256(key: &[u8], msg: &str) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("hmac key");
    mac.update(msg.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn tencent_request(api: &TencentApi, payload: serde_json::Value) -> Result<String> {
    let timestamp = chrono::Utc::now().timestamp();
    let date = chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();

    let payload_json = serde_json::to_string(&payload).unwrap_or_default();
    let canonical_headers = format!(
        "content-type:application/json; charset=utf-8\nhost:{}\n",
        api.host
    );
    let signed_headers = "content-type;host";
    let hashed_payload = sha256_hex(&payload_json);
    let canonical_request = format!(
        "POST\n/\n\n{}\n{}\n{}",
        canonical_headers, signed_headers, hashed_payload
    );

    let algorithm = "TC3-HMAC-SHA256";
    let credential_scope = format!("{}/{}/tc3_request", date, api.service);
    let hashed_canonical_request = sha256_hex(&canonical_request);
    let string_to_sign = format!(
        "{}\n{}\n{}\n{}",
        algorithm, timestamp, credential_scope, hashed_canonical_request
    );

    let secret_date = hmac_sha256(format!("TC3{}", api.secret_key).as_bytes(), &date);
    let secret_service = hmac_sha256(&secret_date, &api.service);
    let secret_signing = hmac_sha256(&secret_service, "tc3_request");
    let signature = hex_encode(&hmac_sha256(&secret_signing, &string_to_sign));

    let authorization = format!(
        "{} Credential={}/{}, SignedHeaders={}, Signature={}",
        algorithm, api.secret_id, credential_scope, signed_headers, signature
    );

    let url = format!("https://{}", api.host);
    let agent = build_agent(Some(30), false);
    let mut req = agent
        .post(&url)
        .set("Authorization", &authorization)
        .set("Content-Type", "application/json; charset=utf-8")
        .set("Host", &api.host)
        .set("X-TC-Action", &api.action)
        .set("X-TC-Timestamp", &timestamp.to_string())
        .set("X-TC-Version", &api.version);
    if !api.region.is_empty() {
        req = req.set("X-TC-Region", &api.region);
    }

    match req.send_string(&payload_json) {
        Ok(r) => Ok(read_body(r)),
        Err(ureq::Error::Status(_, r)) => Ok(read_body(r)),
        Err(e) => Err(super::err(e.to_string())),
    }
}

// DNS 解析（`解析域名` / `域名解析` / `DNS解析`）已迁至 `builtins::dns`（用 hickory-resolver）。
