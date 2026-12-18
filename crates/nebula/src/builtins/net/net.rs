use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::{Val, Value};

use super::reg;

pub fn register() {
    reg("访问", 2, false, access_get);
    reg("访问POST", 3, false, access_post);
    reg("访问上传", 6, false, access_upload);
    reg("访问方法", 4, false, access_method);
    reg("访问转发", 1, false, request_forward);
    reg("创建访问", 1, false, new_request);

    reg("腾讯接口", 7, false, tencent_get_api);
}

fn ensure_scheme(url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("http://{}", url)
    }
}

/// 非流式响应的默认上限：10MB。超过时返回可被 try 捕获的错误，避免一次下载打爆内存。
const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// 手动跟随跳转时的最大跳数（设计 S2）。
const MAX_REDIRECTS: usize = 5;

/// 旧项目兼容开关：settings::HTTP_FOLLOW_REDIRECTS 为 true 时恢复自动跟随跳转。
/// 沙箱启用时该开关无效，始终不自动跟随。
fn follow_redirects_compat() -> bool {
    crate::host::settings::HTTP_FOLLOW_REDIRECTS
}

/// 代理选择：跟随全局设置 / 强制直连 / 本对象专用。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ProxyMode {
    /// 跟随 `HTTP_PROXY` 全局变量 / 常量 / 环境变量（本机地址与 `NO_PROXY` 自动直连）。
    #[default]
    Inherit,
    /// 本对象强制直连，忽略全局代理。
    Off,
    /// 本对象专用代理（不参与 `NO_PROXY` 判断）。
    Custom(String),
}

impl ProxyMode {
    fn as_json(&self) -> String {
        match self {
            ProxyMode::Inherit => "inherit".to_string(),
            ProxyMode::Off => "off".to_string(),
            ProxyMode::Custom(s) => s.clone(),
        }
    }
}

/// 显式关闭代理的哨兵值（`$全局变量 HTTP_PROXY 直连$`）。
fn proxy_off_sentinel(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "off" | "none" | "direct" | "关闭" | "直连" | "无"
    )
}

fn parse_proxy(raw: &str) -> Result<ureq::Proxy> {
    let low = raw.trim().to_ascii_lowercase();
    if low.starts_with("socks") {
        return Err(super::err(format!(
            "不支持的代理协议（当前构建只支持 http/https 代理）：{}",
            raw
        )));
    }
    ureq::Proxy::new(raw.trim()).map_err(|e| super::err(format!("代理地址无效（{}）：{}", raw, e)))
}

/// 沙箱启用时代理地址本身也要过网络白名单，否则等于给了一条绕过内网限制的隧道。
fn guard_proxy_addr(raw: &str) -> Result<()> {
    if !crate::security::sandbox::active() {
        return Ok(());
    }
    crate::security::sandbox::guard_net_arg(raw).map_err(|e| {
        super::err(format!(
            "沙箱模式禁止使用代理 {}：{}（用 ALLOW_NET 放行，或把 HTTP_PROXY 设为「直连」）",
            raw, e.message
        ))
    })
}

fn is_loopback_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// 拆 `host:port` / `[v6]:port`；没写端口返回 None。
fn split_host_port(s: &str) -> (String, Option<u16>) {
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok());
            return (rest[..end].to_string(), port);
        }
    }
    match s.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), Some(p.parse().unwrap())),
        _ => (s.to_string(), None),
    }
}

/// `NO_PROXY` 匹配：`*` 全匹配；条目可带 scheme、userinfo、端口与 `*.` 前缀。
fn no_proxy_hit(host: &str, port: u16) -> bool {
    no_proxy_match(&crate::host::settings::no_proxy(), host, port)
}

fn no_proxy_match(entries: &[String], host: &str, port: u16) -> bool {
    let host = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    for entry in entries {
        let mut e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        if e == "*" {
            return true;
        }
        if let Some((_, rest)) = e.split_once("://") {
            e = rest.to_string();
        }
        if let Some((_, rest)) = e.rsplit_once('@') {
            e = rest.to_string();
        }
        e = e.trim_end_matches('/').to_string();
        let (e_host, e_port) = split_host_port(&e);
        if let Some(p) = e_port {
            if p != port {
                continue;
            }
        }
        let e_host = e_host
            .trim_start_matches('*')
            .trim_start_matches('.')
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_string();
        if e_host.is_empty() {
            continue;
        }
        if host == e_host || host.ends_with(&format!(".{}", e_host)) {
            return true;
        }
    }
    false
}

/// 解析本次请求实际生效的代理：自定义 > 全局。
/// 全局代理默认绕过本机回环地址与 `NO_PROXY`；沙箱启用时代理地址本身也要过网络白名单。
fn proxy_for(mode: &ProxyMode, target: &str) -> Result<Option<(ureq::Proxy, String)>> {
    let raw = match mode {
        ProxyMode::Off => return Ok(None),
        ProxyMode::Custom(s) => s.trim().to_string(),
        ProxyMode::Inherit => match crate::host::settings::http_proxy() {
            Some(s) => s.trim().to_string(),
            None => return Ok(None),
        },
    };
    if raw.is_empty() || proxy_off_sentinel(&raw) {
        return Ok(None);
    }
    if matches!(mode, ProxyMode::Inherit) {
        if let Some((host, port)) = crate::security::sandbox::url_host_port(target) {
            if is_loopback_host(&host) || no_proxy_hit(&host, port) {
                return Ok(None);
            }
        }
    }
    let proxy = parse_proxy(&raw)?;
    guard_proxy_addr(&raw)?;
    Ok(Some((proxy, raw)))
}

/// 解析对象专用代理设置：空串或 `直连` / `off` 哨兵视为强制直连，其余校验为 HTTP(S) 代理。
pub(crate) fn proxy_mode_from_raw(raw: &str) -> Result<ProxyMode> {
    let raw = raw.trim();
    if raw.is_empty() || proxy_off_sentinel(raw) {
        return Ok(ProxyMode::Off);
    }
    parse_proxy(raw)?;
    guard_proxy_addr(raw)?;
    Ok(ProxyMode::Custom(raw.to_string()))
}

/// WebSocket 客户端隧道代理地址：按对象代理策略解析，跟随全局时沿用 `NO_PROXY` 规则。
pub(crate) fn ws_proxy_raw(mode: &ProxyMode, target: &str) -> Result<Option<String>> {
    Ok(proxy_for(mode, target)?.map(|(_, raw)| raw))
}

fn build_agent(url: &str, timeout_secs: Option<u64>, no_redirect: bool) -> Result<ureq::Agent> {
    let mut total = Duration::from_secs(timeout_secs.unwrap_or(30).max(1));
    // 不越过本线程剩余的墙钟预算，避免执行已超时后还继续等满 30s。
    if let Some(remaining) = crate::security::quota::remaining_wall() {
        total = total.min(remaining);
    }
    let total = total.max(Duration::from_millis(1));
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(total.min(Duration::from_secs(5)))
        .timeout_read(total.min(Duration::from_secs(15)))
        .timeout(total);
    // 默认不跟随跳转，避免守卫只检查首个 URL 时被 302 到内网绕过。
    // 旧项目在 settings.rs 打开 HTTP_FOLLOW_REDIRECTS 才恢复自动跟随；
    // 派生执行（执行器）继承的沙箱不在全局 current() 里，必须用 active()。
    let follow = !no_redirect && !crate::security::sandbox::active() && follow_redirects_compat();
    b = b.redirects(if follow { MAX_REDIRECTS as u32 } else { 0 });
    if let Some((p, _)) = proxy_for(&ProxyMode::Inherit, url)? {
        b = b.proxy(p);
    }
    Ok(b.build())
}

/// `$下载文件$` / 网络图片复用的下载代理：跟随全局代理，保留最多 5 跳跳转（沿用旧行为）。
pub(crate) fn download_agent(url: &str, timeout_secs: u64) -> Result<ureq::Agent> {
    let total = Duration::from_secs(timeout_secs.max(1));
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(total.min(Duration::from_secs(30)))
        .timeout(total)
        .redirects(MAX_REDIRECTS as u32);
    if let Some((p, _)) = proxy_for(&ProxyMode::Inherit, url)? {
        b = b.proxy(p);
    }
    Ok(b.build())
}

fn read_bytes(resp: ureq::Response) -> std::result::Result<Vec<u8>, String> {
    read_limited(resp.into_reader())
}

fn read_limited(mut r: impl Read) -> std::result::Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let limit = MAX_RESPONSE_BYTES as u64;
    let _ = r.by_ref().take(limit + 1).read_to_end(&mut buf);
    if buf.len() > MAX_RESPONSE_BYTES {
        return Err(format!(
            "响应过大：超过 {} 字节上限（可用 创建访问.获取流式数据 读取大响应）",
            MAX_RESPONSE_BYTES
        ));
    }
    Ok(buf)
}

fn read_body(resp: ureq::Response) -> std::result::Result<String, String> {
    Ok(String::from_utf8_lossy(&read_bytes(resp)?).to_string())
}

fn body_value(resp: ureq::Response) -> Result<Value> {
    read_body(resp).map(Value::Str).map_err(super::err)
}

/// `$访问$` 的响应：合法 UTF-8 返回文本，否则返回原始字节（图片 / 音频 / 压缩包等）。
fn body_value_auto(resp: ureq::Response) -> Result<Value> {
    let data = read_bytes(resp).map_err(super::err)?;
    match String::from_utf8(data) {
        Ok(s) => Ok(Value::Str(s)),
        Err(e) => Ok(Value::Bytes(Arc::new(e.into_bytes()))),
    }
}

/// 错误分类：把 ureq 的底层错误归入 DNS / 连接 / TLS / 超时 / 网络，便于 try 捕获后分支处理。
fn net_error(prefix: &str, e: ureq::Error) -> crate::base::error::EngineError {
    use std::error::Error as _;
    let mut msg = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    let low = msg.to_ascii_lowercase();
    let kind = if low.contains("timed out") || low.contains("timeout") {
        "超时"
    } else if low.contains("dns") || low.contains("resolve") || low.contains("name or service") {
        "DNS"
    } else if low.contains("tls")
        || low.contains("certificate")
        || low.contains("handshake")
        || low.contains("ssl")
    {
        "TLS"
    } else if low.contains("connection")
        || low.contains("connect")
        || low.contains("refused")
        || low.contains("reset")
    {
        "连接"
    } else {
        "网络"
    };
    super::err(format!("{}（{}）：{}", prefix, kind, msg))
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// 解析 Location：支持绝对 URL、协议相对 //host/path、根路径、相对路径与 ?query。
fn resolve_redirect(base: &str, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() {
        return None;
    }
    let loc = loc.split('#').next().unwrap_or(loc);
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Some(loc.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    let (authority, base_path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let origin = format!("{}://{}", scheme, authority);
    if let Some(without) = loc.strip_prefix("//") {
        return Some(format!("{}://{}", scheme, without));
    }
    if loc.starts_with('/') {
        return Some(format!("{}{}", origin, loc));
    }
    if loc.starts_with('?') {
        let path = base_path.split('?').next().unwrap_or("/");
        return Some(format!("{}{}{}", origin, path, loc));
    }
    if loc.contains("://") {
        return None;
    }
    let path = base_path.split('?').next().unwrap_or("/");
    let dir = match path.rfind('/') {
        Some(i) => &path[..=i],
        None => "/",
    };
    Some(format!("{}{}{}", origin, dir, loc))
}

/// 跳转安全策略：只允许 http(s)，禁止 https → http 降级。
fn redirect_allowed(current: &str, next: &str) -> bool {
    if !(next.starts_with("http://") || next.starts_with("https://")) {
        return false;
    }
    !(current.starts_with("https://") && next.starts_with("http://"))
}

/// HTTP 头名字是否合法（RFC 7230 token）。
fn valid_header_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// HTTP 头值是否合法（可见 ASCII / 水平制表符），防止注入换行。
fn valid_header_value(s: &str) -> bool {
    s.bytes().all(|b| b == b'\t' || (0x20..=0x7e).contains(&b))
}

fn json_headers(v: Option<&Value>) -> Option<HashMap<String, String>> {
    let j = match v? {
        Value::Str(s) => serde_json::from_str::<serde_json::Value>(s).ok()?,
        v @ (Value::Map(_) | Value::List(_) | Value::Tuple(_)) => crate::runtime::core::value::convert::value_to_json(v),
        v => serde_json::from_str::<serde_json::Value>(&crate::runtime::core::value::convert::any_to_string(v)).ok()?,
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

/// $访问 <url> [header]$：GET；响应体是合法 UTF-8 时返回文本，否则返回原始字节。
fn access_get(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let agent = build_agent(&url, Some(30), false)?;
    let mut req = agent.get(&url).set("User-Agent", "Nebula-Client/1.0");
    if d.inputs.len() == 2 {
        if let Some(hs) = json_headers(d.inputs.get(2)) {
            for (k, v) in hs {
                req = req.set(&k, &v);
            }
        }
    }
    match req.call() {
        Ok(r) => body_value_auto(r),
        Err(ureq::Error::Status(_, r)) => body_value_auto(r),
        Err(e) => Err(net_error("GET访问失败", e)),
    }
}

fn access_post(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let body = d.inputs.string(2);
    let ctype = if crate::runtime::core::value::convert::is_json(&body) {
        "application/json"
    } else {
        "application/x-www-form-urlencoded"
    };
    let agent = build_agent(&url, Some(30), false)?;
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
        Ok(r) => body_value(r),
        Err(ureq::Error::Status(_, r)) => body_value(r),
        Err(e) => Err(net_error("POST访问失败", e)),
    }
}

/// $访问方法 <方法> <url> [体] [header]$：任意 HTTP 方法（PUT / PATCH / DELETE …），返回响应体文本。
fn access_method(d: &mut DicInputs) -> Result<Value> {
    let method = d.inputs.string(1).trim().to_uppercase();
    if method.is_empty() {
        return Err(super::err("访问方法失败: 方法为空"));
    }
    let url = ensure_scheme(&d.inputs.string(2));
    let body = d.inputs.string(3);
    let agent = build_agent(&url, Some(30), false)?;
    let mut req = agent
        .request(&method, &url)
        .set("User-Agent", "Nebula-Client/1.0");
    if !body.is_empty() {
        let ctype = if crate::runtime::core::value::convert::is_json(&body) {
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
        Ok(resp) => body_value(resp),
        Err(ureq::Error::Status(_, resp)) => body_value(resp),
        Err(e) => Err(net_error(&format!("{}访问失败", method), e)),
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
        return crate::base::util::base64_decode(b64)
            .ok_or_else(|| "data URL 不是合法 Base64".to_string());
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        let agent = build_agent(t, Some(30), false).map_err(|e| e.message)?;
        let resp = agent
            .get(t)
            .set("User-Agent", "Nebula-Client/1.0")
            .call()
            .map_err(|e| format!("下载失败: {}", e))?;
        return read_bytes(resp);
    }
    let p = std::path::Path::new(t);
    if p.is_file() {
        return std::fs::read(p).map_err(|e| format!("读取文件失败: {}", e));
    }
    crate::base::util::base64_decode(t)
        .ok_or_else(|| "数据既不是文件/链接，也不是合法 Base64".to_string())
}

/// $访问上传 <url> <字段名> <文件名> <数据> [header] [附加字段JSON]$：POST multipart/form-data，返回响应体文本。
fn access_upload(d: &mut DicInputs) -> Result<Value> {
    let url = ensure_scheme(&d.inputs.string(1));
    let field = d.inputs.string(2);
    let name = d.inputs.string(3);
    let data = match resolve_bytes(d.inputs.get(4), &d.inputs.string(4)) {
        Ok(b) => b,
        Err(e) => return Err(super::err(e)),
    };
    let mut files: HashMap<String, HashMap<String, Vec<u8>>> = HashMap::new();
    files.entry(field).or_default().insert(name, data);
    let (body, ctype) = build_multipart(&files, "", d.inputs.get(6));
    let agent = build_agent(&url, Some(30), false)?;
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
        Ok(r) => body_value(r),
        Err(ureq::Error::Status(_, r)) => body_value(r),
        Err(e) => Err(net_error("访问上传失败", e)),
    }
}

fn request_forward(d: &mut DicInputs) -> Result<Value> {
    let target = ensure_scheme(&d.inputs.string(1));
    let Some(reqv) = d.v.root().get_raw("_请求数据_") else {
        return Err(super::err("无法获取原始请求"));
    };
    let Value::Map(map) = reqv else {
        return Err(super::err("原始请求类型错误"));
    };

    let method = match map.get("type") {
        Some(Value::Str(s)) if !s.is_empty() => s.to_uppercase(),
        _ => "GET".to_string(),
    };
    let body = map
        .get("body")
        .map(crate::runtime::core::value::convert::any_to_string)
        .unwrap_or_default();

    let agent = build_agent(&target, Some(30), false)?;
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
        Ok(r) => body_value(r),
        Err(ureq::Error::Status(_, r)) => body_value(r),
        Err(e) => Err(net_error("转发请求失败", e)),
    }
}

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
    /// 二进制请求体（`切换POST %字节%` / `POST %字节%`）：设置后优先于 body 发送。
    body_bytes: Option<Vec<u8>>,
    res: Option<AccessResponse>,
    stop_redirect: bool,
    /// 是否显式允许跟随跳转（默认 false；兼容开关见 follow_redirects_compat）。
    follow_redirects: bool,
    /// 代理策略：默认跟随全局，可改为本对象专用或强制直连。
    proxy: ProxyMode,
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
        body_bytes: None,
        res: None,
        stop_redirect: true,
        follow_redirects: follow_redirects_compat() && !crate::security::sandbox::active(),
        proxy: ProxyMode::Inherit,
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
    m.insert("禁用跳转".into(), set_redirect(state.clone(), false));
    m.insert("启用跳转".into(), set_redirect(state.clone(), true));
    m.insert("设置代理".into(), set_proxy_fn(state.clone()));
    m.insert("清除代理".into(), clear_proxy_fn(state.clone()));
    {
        let st = state.clone();
        m.insert(
            "代理".into(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Str(st.lock().unwrap().proxy.as_json()))),
        );
    }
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
            "内容字节".into(),
            Arc::new(move |_d: &mut DicInputs| access_content_bytes(&st)),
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
            set_request_body(&mut st, d.inputs.get_cloned(1));
        }
        Ok(Value::Str(String::new()))
    })
}

/// 设置请求体：字节值原样保存，其余按文本保存（两种形态互斥）。
fn set_request_body(st: &mut AccessRequest, value: Value) {
    match value {
        Value::Bytes(b) => {
            st.body.clear();
            st.body_bytes = Some((*b).clone());
        }
        other => {
            st.body_bytes = None;
            st.body = crate::runtime::core::value::convert::any_to_string(&other);
        }
    }
}

/// 启用/禁用跳转。默认禁用；显式启用后由 execute_request 逐跳校验（最多 5 跳）。
fn set_redirect(state: Arc<Mutex<AccessRequest>>, follow: bool) -> NasFunc {
    Arc::new(move |_d: &mut DicInputs| {
        let mut st = state.lock().unwrap();
        st.follow_redirects = follow;
        st.stop_redirect = !follow;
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

/// `$a.设置代理 <地址>$`：本对象专用代理，地址为空等同于「清除代理」。
/// 只接受 http(s) 代理；设置时就校验，避免到发送时才报错。
fn set_proxy_fn(state: Arc<Mutex<AccessRequest>>) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        let mode = proxy_mode_from_raw(&d.inputs.string(1))?;
        state.lock().unwrap().proxy = mode;
        Ok(Value::Str(String::new()))
    })
}

/// `$a.清除代理$`：本对象强制直连，忽略全局 `HTTP_PROXY`。
fn clear_proxy_fn(state: Arc<Mutex<AccessRequest>>) -> NasFunc {
    Arc::new(move |_d: &mut DicInputs| {
        state.lock().unwrap().proxy = ProxyMode::Off;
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
        set_request_body(&mut st, d.inputs.get_cloned(1));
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
    let data = read_bytes(resp).map_err(super::err)?;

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
/// 默认不跟随跳转；显式「启用跳转」后手动逐跳重发，每一跳都重新做沙箱网络校验，
/// 并拒绝 https → http 降级与超过 5 跳的链。
fn execute_request(st: &AccessRequest, stream: bool) -> Result<ureq::Response> {
    let mut method = st.type_.to_uppercase();
    if method.is_empty() {
        method = "GET".to_string();
    }
    let mut current = st.host.clone();
    let mut hops = 0usize;
    loop {
        if crate::security::sandbox::active() {
            crate::security::sandbox::guard_net_arg(&current)?;
        }
        let resp = send_once(st, &method, &current, stream)?;
        let status = resp.status();
        if !st.follow_redirects || !is_redirect(status) {
            return Ok(resp);
        }
        let location = match resp.header("location") {
            Some(v) => v.to_string(),
            None => return Ok(resp),
        };
        if hops >= MAX_REDIRECTS {
            return Err(super::err(format!(
                "跳转次数超过上限 {}：{}",
                MAX_REDIRECTS, location
            )));
        }
        let next = resolve_redirect(&current, &location)
            .ok_or_else(|| super::err(format!("跳转地址无效：{}", location)))?;
        if !redirect_allowed(&current, &next) {
            return Err(super::err(format!(
                "禁止的跳转：{} -> {}（只允许 http(s)，且不允许 HTTPS 降级到 HTTP）",
                current, next
            )));
        }
        hops += 1;
        // 303，以及 301/302 的 POST，按浏览器习惯改为 GET；307/308 保留方法与请求体。
        if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
            method = "GET".to_string();
        }
        drop(resp);
        current = next;
    }
}

fn send_once(st: &AccessRequest, method: &str, url: &str, stream: bool) -> Result<ureq::Response> {
    let agent = build_request_agent(st, url, stream)?;
    let mut req = agent
        .request(method, url)
        .set("User-Agent", "Nebula-Client/1.0");
    for (k, v) in &st.headers {
        // 头来自外部（隧道 / 转发）：非法名字或值直接丢弃，避免底层 panic。
        if !valid_header_name(k) || !valid_header_value(v) {
            continue;
        }
        req = req.set(k, v);
    }
    let has_ctype = st
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("content-type"));
    let result = if method == "GET" || method == "HEAD" || method == "OPTIONS" {
        req.call()
    } else if !st.files.is_empty() {
        let (data, ctype) = build_multipart(&st.files, &st.body, None);
        req.set("Content-Type", &ctype).send_bytes(&data)
    } else if let Some(bytes) = &st.body_bytes {
        // 二进制请求体：不改写 Content-Type，交给调用方设置的请求头。
        req.send_bytes(bytes)
    } else if has_ctype {
        // 调用方已显式给出 Content-Type 时保留原值，不按文本内容改写。
        req.send_string(&st.body)
    } else {
        let ctype = if crate::runtime::core::value::convert::is_json(&st.body) {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        req.set("Content-Type", ctype).send_string(&st.body)
    };
    match result {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(_, r)) => Ok(r),
        Err(e) => Err(net_error("请求发送失败", e)),
    }
}

/// 超时策略：发送 用整体超时（默认 30s）；流式不设整体超时，改为连接/单次读取超时，
/// 避免长连接（SSE）被总时长截断。连接超时最多 5s，读取超时 15s。
fn build_request_agent(st: &AccessRequest, url: &str, stream: bool) -> Result<ureq::Agent> {
    let mut total = Duration::from_secs(
        if st.timeout > 0 {
            st.timeout as u64
        } else {
            30
        }
        .max(1),
    );
    if let Some(remaining) = crate::security::quota::remaining_wall() {
        total = total.min(remaining);
    }
    let total = total.max(Duration::from_millis(1));
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(total.min(Duration::from_secs(5)))
        .timeout_read(total.min(Duration::from_secs(15)));
    if !stream {
        b = b.timeout(total);
    }
    // 跳转由 execute_request 手动逐跳处理，agent 本身绝不自作主张。
    b = b.redirects(0);
    // 每一跳都按当前 URL 重新解析代理：跳转后可能落进 NO_PROXY 或换协议。
    if let Some((p, _)) = proxy_for(&st.proxy, url)? {
        b = b.proxy(p);
    }
    Ok(b.build())
}

fn form_value_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => crate::runtime::core::value::convert::value_to_json(other).to_string(),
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
    let fields: Option<Vec<(String, String)>> = match body_value {
        Some(Value::Map(m)) => Some(
            m.iter()
                .map(|(k, v)| (k.clone(), form_value_text(v)))
                .collect(),
        ),
        _ if !body.is_empty() => match serde_json::from_str::<serde_json::Value>(body) {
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
        },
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

/// `$a.内容字节$`：响应体原始字节（二进制安全，配合 `$B64编码$` 使用）。
fn access_content_bytes(state: &Arc<Mutex<AccessRequest>>) -> Result<Value> {
    let st = state.lock().unwrap();
    match &st.res {
        Some(r) => Ok(Value::Bytes(Arc::new(r.data.clone()))),
        None => Ok(Value::Bytes(Arc::new(Vec::new()))),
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
                serde_json::Value::String(crate::base::util::base64_encode(data)),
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
        "FollowRedirects": st.follow_redirects,
        "Proxy": st.proxy.as_json(),
    });
    Ok(Value::Str(serde_json::to_string(&v).unwrap_or_default()))
}

struct DataStream {
    reader: Option<Box<dyn Read + Send + Sync + 'static>>,
    ended: bool,
}

/// $a.获取流式数据$：按请求对象的当前配置发起请求，返回「流对象」（面对像）。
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

/// $流.读取$：阻塞读取下一片数据；流已结束返回空串（可据此结束循环）。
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

/// $流.关闭$：丢弃读取器提前断开，之后 读取 一律返回空串。
fn stream_close(state: &Arc<Mutex<DataStream>>) -> Result<Value> {
    let mut st = state.lock().unwrap();
    st.ended = true;
    st.reader = None;
    Ok(Value::Str(String::new()))
}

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
            let payload: serde_json::Value = match d.inputs.get(1) {
                Some(v @ (Value::Map(_) | Value::List(_))) => crate::runtime::core::value::convert::value_to_json(v),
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

    // 类方法不经过 guard_call：自己按 host 复核沙箱（含 allow_net 白名单）。
    crate::security::sandbox::guard_net_arg(&api.host)?;
    let url = format!("https://{}", api.host);
    let agent = build_agent(&url, Some(30), false)?;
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
        Ok(r) => Ok(read_body(r).map_err(super::err)?),
        Err(ureq::Error::Status(_, r)) => Ok(read_body(r).map_err(super::err)?),
        Err(e) => Err(net_error("腾讯接口调用失败", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn redirect_resolution_handles_common_forms() {
        assert_eq!(
            resolve_redirect("https://a.com/x/y?q=1", "/z"),
            Some("https://a.com/z".to_string())
        );
        assert_eq!(
            resolve_redirect("https://a.com/x/y?q=1", "b"),
            Some("https://a.com/x/b".to_string())
        );
        assert_eq!(
            resolve_redirect("https://a.com/x/y", "../b"),
            Some("https://a.com/x/../b".to_string())
        );
        assert_eq!(
            resolve_redirect("https://a.com/x/y", "//cdn.example/z"),
            Some("https://cdn.example/z".to_string())
        );
        assert_eq!(
            resolve_redirect("https://a.com/x/y?q=1", "?p=2"),
            Some("https://a.com/x/y?p=2".to_string())
        );
        assert_eq!(
            resolve_redirect("https://a.com/x", "file:///etc/passwd"),
            None
        );
    }

    #[test]
    fn redirect_policy_rejects_downgrade_and_foreign_scheme() {
        assert!(redirect_allowed("https://a.com/x", "https://b.com/y"));
        assert!(redirect_allowed("http://a.com/x", "https://a.com/y"));
        assert!(!redirect_allowed("https://a.com/x", "http://a.com/y"));
        assert!(!redirect_allowed("https://a.com/x", "javascript:alert(1)"));
    }

    #[test]
    fn response_reader_enforces_size_limit() {
        let ok = read_limited(Cursor::new(vec![7u8; 1024])).unwrap();
        assert_eq!(ok.len(), 1024);
        let big = vec![0u8; MAX_RESPONSE_BYTES + 1];
        let e = read_limited(Cursor::new(big)).unwrap_err();
        assert!(e.contains("响应过大"), "{}", e);
    }

    fn list(s: &str) -> Vec<String> {
        s.split(',').map(|x| x.trim().to_string()).collect()
    }

    #[test]
    fn no_proxy_matching_handles_common_forms() {
        let l = list("example.com, .corp.internal, 10.0.0.5:8080, http://带端口.cn:9000");
        assert!(no_proxy_match(&l, "example.com", 443));
        assert!(no_proxy_match(&l, "a.example.com", 443));
        assert!(!no_proxy_match(&l, "notexample.com", 443));
        assert!(no_proxy_match(&l, "x.corp.internal", 80));
        assert!(no_proxy_match(&l, "10.0.0.5", 8080));
        assert!(!no_proxy_match(&l, "10.0.0.5", 80));
        assert!(no_proxy_match(&l, "带端口.cn", 9000));
        assert!(!no_proxy_match(&l, "带端口.cn", 80));
        assert!(no_proxy_match(&list("*"), "任意.主机", 1));
        assert!(!no_proxy_match(&[], "example.com", 443));
    }

    #[test]
    fn loopback_and_off_sentinel_are_recognized() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.8.9.10"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("api.localhost"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("example.com"));
        assert!(proxy_off_sentinel("直连"));
        assert!(proxy_off_sentinel(" OFF "));
        assert!(!proxy_off_sentinel("http://127.0.0.1:7890"));
        assert_eq!(
            split_host_port("[::1]:8080"),
            ("::1".to_string(), Some(8080))
        );
        assert_eq!(split_host_port("host"), ("host".to_string(), None));
    }

    #[test]
    fn proxy_mode_parses_custom_off_and_rejects_socks() {
        assert_eq!(proxy_mode_from_raw("").unwrap(), ProxyMode::Off);
        assert_eq!(proxy_mode_from_raw(" 直连 ").unwrap(), ProxyMode::Off);
        assert_eq!(
            proxy_mode_from_raw("http://127.0.0.1:7890").unwrap(),
            ProxyMode::Custom("http://127.0.0.1:7890".to_string())
        );
        assert!(proxy_mode_from_raw("socks5://127.0.0.1:1080").is_err());
    }
}
