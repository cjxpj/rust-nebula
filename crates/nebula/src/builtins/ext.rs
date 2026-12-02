use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use html5ever::parse_document;
use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use super::ui::{
    decode_image, decode_image_bytes, raw_image_data, Align, ButtonKind, ImageData, PanelKind,
    TextKind, ThemeKind, UiActionEvent, UiActionHandler, UiDoc, UiImage, UiInput, UiKind, UiWidget,
};
use crate::builtins::{err, reg};
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::{BuildValue, DicClass, FuncBox, NasFunc};
use crate::value::{DicVal, PropAccessor, Val, Value};

pub fn register() {
    reg("捕获输出", 0, false, capture_output);
    reg("拦截输出", 0, false, intercept_output);
    reg("延迟", 1, false, app_sleep);
    reg("重启", 0, false, restart_process);

    reg("创建邮件", 5, false, email_create);

    reg("HTML解析", 1, true, |d| html_parse(d, false));
    reg("HTML文本", 1, true, |d| html_parse(d, true));
    reg("HTML编码", 1, false, |d| {
        Ok(Value::Str(html_escape(&d.inputs.string(1))))
    });
    reg("HTML解码", 1, false, |d| {
        Ok(Value::Str(html_unescape(&d.inputs.string(1))))
    });
    reg("MD转HTML", 1, false, markdown_to_html);
    reg("创建窗口", 1, false, window_new);
}

/// 捕获输出：返回当前执行上下文累计的输出缓冲内容。
fn capture_output(d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(d.output.get()))
}

/// 拦截输出：清空当前输出缓冲并返回空串。
fn intercept_output(d: &mut DicInputs) -> Result<Value> {
    d.output.clear();
    Ok(Value::Str(String::new()))
}

/// 数值参数判定：仅接受整数或可解析为整数的字符串。
fn input_int_ok(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Int(n)) => Some(*n),
        Some(Value::Str(s)) => s.parse::<i64>().ok(),
        _ => None,
    }
}

/// 延迟 <毫秒|s|m|h|d|整点|整分>：睡眠。
fn app_sleep(d: &mut DicInputs) -> Result<Value> {
    let ms = if let Some(ms) = input_int_ok(d.inputs.get(1)) {
        ms.max(0) as u64
    } else {
        match d.inputs.string(1).as_str() {
            "s" | "一秒" => 1000,
            "m" | "一分" => 60_000,
            "h" | "一小时" => 3_600_000,
            "d" | "一天" => 86_400_000,
            "整点" => {
                use chrono::Timelike;
                let now = chrono::Local::now();
                let into_hour = now.minute() as u64 * 60_000
                    + now.second() as u64 * 1000
                    + now.timestamp_subsec_millis() as u64;
                3_600_000 - into_hour
            }
            "整分" => {
                use chrono::Timelike;
                let now = chrono::Local::now();
                let into_min = now.second() as u64 * 1000 + now.timestamp_subsec_millis() as u64;
                60_000 - into_min
            }
            _ => return Err(err("传入参数要为毫秒")),
        }
    };
    crate::quota::sleep_ms(ms).map_err(|e| err(e))?;
    Ok(Value::Str(String::new()))
}

/// 重启：以当前可执行文件与参数启动新进程后退出自身。
fn restart_process(_d: &mut DicInputs) -> Result<Value> {
    let exe = std::env::current_exe().map_err(|e| err(format!("无法找到程序路径: {}", e)))?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = std::process::Command::new(exe);
    cmd.args(&args)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    cmd.spawn().map_err(|e| err(format!("重启失败: {}", e)))?;
    std::process::exit(0)
}

struct EmailConfig {
    addr: String,
    from: String,
    password: String,
    nickname: String,
}

fn email_create(d: &mut DicInputs) -> Result<Value> {
    let cfg = EmailConfig {
        addr: format!("{}:{}", d.inputs.string(1), d.inputs.string(2)),
        from: d.inputs.string(3),
        password: d.inputs.string(4),
        nickname: d.inputs.string(5),
    };
    Ok(Value::Class(build_email_class(Arc::new(Mutex::new(cfg)))))
}

fn build_email_class(cfg: Arc<Mutex<EmailConfig>>) -> Arc<DicClass> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    {
        let c = cfg.clone();
        m.insert(
            "设置昵称".into(),
            Arc::new(move |d: &mut DicInputs| {
                c.lock().unwrap().nickname = d.inputs.string(1);
                Ok(Value::Str("true".to_string()))
            }) as NasFunc,
        );
    }
    {
        let c = cfg.clone();
        m.insert(
            "发送".into(),
            Arc::new(move |d: &mut DicInputs| {
                let g = c.lock().unwrap();
                let to = d.inputs.string(1);
                let subject = d.inputs.string(2);
                let body = d.inputs.string(3);
                do_send_mail(&g, &to, &subject, &body, false)?;
                Ok(Value::Str("true".to_string()))
            }) as NasFunc,
        );
    }
    {
        let c = cfg.clone();
        m.insert(
            "发送HTML".into(),
            Arc::new(move |d: &mut DicInputs| {
                let g = c.lock().unwrap();
                let to = d.inputs.string(1);
                let subject = d.inputs.string(2);
                let body = d.inputs.string(3);
                do_send_mail(&g, &to, &subject, &body, true)?;
                Ok(Value::Str("true".to_string()))
            }) as NasFunc,
        );
    }
    Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
type TlsStream = native_tls::TlsStream<std::net::TcpStream>;
#[cfg(any(target_os = "linux", target_os = "android"))]
type TlsStream = rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>;

enum SmtpStream {
    Plain(std::net::TcpStream),
    Tls(Box<TlsStream>),
}

impl Read for SmtpStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            SmtpStream::Plain(s) => s.read(buf),
            SmtpStream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for SmtpStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            SmtpStream::Plain(s) => s.write(buf),
            SmtpStream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            SmtpStream::Plain(s) => s.flush(),
            SmtpStream::Tls(s) => s.flush(),
        }
    }
}

/// 拆分 host:port（兼容 [ipv6]:port），用于 TLS 证书域名校验。
fn split_host_port(addr: &str) -> Result<(String, u16)> {
    if let Some(rest) = addr.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = rest[..end].to_string();
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(25);
            return Ok((host, port));
        }
    }
    match addr.rsplit_once(':') {
        Some((h, p)) => Ok((
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| err(format!("无效的邮件服务地址: {}", addr)))?,
        )),
        None => Err(err(format!("无效的邮件服务地址: {}", addr))),
    }
}

/// 与 SMTP 服务器建立 TLS 连接（STARTTLS / 隐式 TLS 共用）。
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn tls_connect(host: &str, tcp: std::net::TcpStream) -> Result<TlsStream> {
    let connector =
        native_tls::TlsConnector::new().map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    connector
        .connect(host, tcp)
        .map_err(|e| err(format!("发送邮件失败: {}", e)))
}

/// Linux / Android：用 rustls + 内嵌 webpki 根证书建立 TLS 连接。
#[cfg(any(target_os = "linux", target_os = "android"))]
fn tls_connect(host: &str, tcp: std::net::TcpStream) -> Result<TlsStream> {
    use rustls::pki_types::ServerName;

    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name =
        ServerName::try_from(host.to_string()).map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), server_name)
        .map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    Ok(rustls::StreamOwned::new(conn, tcp))
}

fn do_send_mail(
    cfg: &EmailConfig,
    to: &str,
    subject: &str,
    body: &str,
    is_html: bool,
) -> Result<()> {
    let (host, port) = split_host_port(&cfg.addr)?;
    let tcp =
        std::net::TcpStream::connect(&cfg.addr).map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(20)));

    let mut reader = if port == 465 {
        BufReader::new(SmtpStream::Tls(Box::new(tls_connect(&host, tcp)?)))
    } else {
        BufReader::new(SmtpStream::Plain(tcp))
    };

    let (code, text) = read_smtp_response(&mut reader)?;
    if code != 220 {
        return Err(err(format!("发送邮件失败: {}", text.trim())));
    }

    send_cmd(reader.get_mut(), "EHLO localhost\r\n")?;
    let (code, text) = read_smtp_response(&mut reader)?;
    if code != 250 {
        return Err(err(format!("发送邮件失败: {}", text.trim())));
    }
    let supports_starttls = text.to_ascii_uppercase().contains("STARTTLS");

    if supports_starttls && matches!(reader.get_ref(), SmtpStream::Plain(_)) {
        send_cmd(reader.get_mut(), "STARTTLS\r\n")?;
        let (code, text) = read_smtp_response(&mut reader)?;
        if code != 220 {
            return Err(err(format!("发送邮件失败: {}", text.trim())));
        }
        let tcp = match reader.into_inner() {
            SmtpStream::Plain(s) => s,
            SmtpStream::Tls(_) => unreachable!("明文分支不会得到 TLS 连接"),
        };
        reader = BufReader::new(SmtpStream::Tls(Box::new(tls_connect(&host, tcp)?)));
        send_cmd(reader.get_mut(), "EHLO localhost\r\n")?;
        let (code, text) = read_smtp_response(&mut reader)?;
        if code != 250 {
            return Err(err(format!("发送邮件失败: {}", text.trim())));
        }
    }

    if !cfg.from.is_empty() {
        let token =
            crate::util::base64_encode(format!("\0{}\0{}", cfg.from, cfg.password).as_bytes());
        send_cmd(reader.get_mut(), &format!("AUTH PLAIN {}\r\n", token))?;
        let (code, text) = read_smtp_response(&mut reader)?;
        if code != 235 && code != 250 {
            return Err(err(format!("发送邮件失败: {}", text.trim())));
        }
    }

    send_cmd(reader.get_mut(), &format!("MAIL FROM:<{}>\r\n", cfg.from))?;
    let (code, text) = read_smtp_response(&mut reader)?;
    if code != 250 {
        return Err(err(format!("发送邮件失败: {}", text.trim())));
    }

    for rcpt in to.split(',') {
        let r = rcpt.trim();
        if r.is_empty() {
            continue;
        }
        send_cmd(reader.get_mut(), &format!("RCPT TO:<{}>\r\n", r))?;
        let (code, text) = read_smtp_response(&mut reader)?;
        if code != 250 && code != 251 {
            return Err(err(format!("发送邮件失败: {}", text.trim())));
        }
    }

    send_cmd(reader.get_mut(), "DATA\r\n")?;
    let (code, text) = read_smtp_response(&mut reader)?;
    if code != 354 {
        return Err(err(format!("发送邮件失败: {}", text.trim())));
    }

    let ctype = if is_html { "text/html" } else { "text/plain" };
    let mut msg = String::new();
    msg.push_str("From: ");
    msg.push_str(&write_from(&cfg.nickname, &cfg.from));
    msg.push_str("\r\nTo: ");
    msg.push_str(to);
    msg.push_str("\r\nSubject: ");
    msg.push_str(&write_subject(subject));
    msg.push_str("\r\nMIME-Version: 1.0\r\nContent-Type: ");
    msg.push_str(ctype);
    msg.push_str("; charset=\"UTF-8\"\r\n\r\n");
    msg.push_str(body);

    let mut data = String::with_capacity(msg.len() + 16);
    for line in msg.split("\r\n") {
        if line.starts_with('.') {
            data.push('.');
        }
        data.push_str(line);
        data.push_str("\r\n");
    }
    data.push_str(".\r\n");
    let out = reader.get_mut();
    out.write_all(data.as_bytes())
        .map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    out.flush()
        .map_err(|e| err(format!("发送邮件失败: {}", e)))?;

    let (code, text) = read_smtp_response(&mut reader)?;
    if code != 250 {
        return Err(err(format!("发送邮件失败: {}", text.trim())));
    }
    let _ = send_cmd(reader.get_mut(), "QUIT\r\n");
    Ok(())
}

fn send_cmd<W: Write>(w: &mut W, cmd: &str) -> Result<()> {
    w.write_all(cmd.as_bytes())
        .map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    w.flush().map_err(|e| err(format!("发送邮件失败: {}", e)))
}

fn read_smtp_response(reader: &mut impl std::io::BufRead) -> Result<(u16, String)> {
    let mut full = String::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| err(format!("发送邮件失败: {}", e)))?;
        if n == 0 {
            break;
        }
        full.push_str(&line);
        let bytes = line.as_bytes();
        if bytes.len() >= 4 && (bytes[3] == b' ' || bytes[3] != b'-') {
            let code = line
                .get(0..3)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            return Ok((code, full));
        }
    }
    let code = full
        .get(0..3)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((code, full))
}

fn write_from(nickname: &str, addr: &str) -> String {
    if nickname.is_empty() {
        return addr.to_string();
    }
    format!("{} <{}>", encode_display_name(nickname), addr)
}

fn encode_display_name(name: &str) -> String {
    if name.bytes().any(|b| b > 127) {
        return mime_b_encode(name);
    }
    if name.chars().any(|c| "()<>@,;:\\\".[]".contains(c)) {
        return format!("\"{}\"", name.replace('"', "\\\""));
    }
    name.to_string()
}

fn write_subject(subject: &str) -> String {
    if subject.bytes().any(|b| b > 127) {
        mime_b_encode(subject)
    } else {
        subject.to_string()
    }
}

/// RFC 2047 B 编码（对应 mime.BEncoding.Encode("UTF-8", s)）。
fn mime_b_encode(s: &str) -> String {
    format!("=?UTF-8?B?{}?=", crate::util::base64_encode(s.as_bytes()))
}

#[derive(serde::Serialize)]
struct HtmlAttrJson {
    #[serde(rename = "Namespace")]
    namespace: String,
    #[serde(rename = "Key")]
    key: String,
    #[serde(rename = "Val")]
    val: String,
}

#[derive(serde::Serialize)]
struct HtmlNodeJson {
    #[serde(rename = "类型")]
    typ: String,
    #[serde(rename = "数据")]
    data: String,
    #[serde(rename = "文本", skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(rename = "属性", skip_serializing_if = "Vec::is_empty")]
    attrs: Vec<HtmlAttrJson>,
    #[serde(rename = "列表", skip_serializing_if = "Vec::is_empty")]
    children: Vec<HtmlNodeJson>,
}

/// 用 html5ever 解析为完整文档 DOM（自动补全 html/head/body）。
fn parse_html(input: &str) -> Result<RcDom> {
    Ok(parse_document(RcDom::default(), Default::default()).one(input))
}

/// 递归取节点内部所有文本。
fn inner_text(node: &Handle) -> String {
    if let NodeData::Text { contents } = &node.data {
        return contents.borrow().to_string();
    }
    let mut s = String::new();
    for c in node.children.borrow().iter() {
        s.push_str(&inner_text(c));
    }
    s
}

/// 按路径查找所有匹配的元素节点。
fn find_all_by_path(node: &Handle, path: &[String]) -> Vec<Handle> {
    if path.is_empty() {
        return vec![node.clone()];
    }
    let mut result = Vec::new();
    for c in node.children.borrow().iter() {
        if let NodeData::Element { name, .. } = &c.data {
            if &*name.local == path[0].as_str() {
                result.extend(find_all_by_path(c, &path[1..]));
            }
        }
    }
    result
}

/// 节点是否仅含文本（无子元素）。
fn is_text_only(node: &Handle) -> bool {
    !node
        .children
        .borrow()
        .iter()
        .any(|c| matches!(c.data, NodeData::Element { .. }))
}

/// 递归转 JSON 结构（属性按 Key 升序）。
fn to_json_node(node: &Handle) -> HtmlNodeJson {
    let (typ, data) = match &node.data {
        NodeData::Document => ("未知", String::new()),
        NodeData::Doctype { name, .. } => ("HTML", name.to_string()),
        NodeData::Text { contents } => ("文本", contents.borrow().to_string()),
        NodeData::Comment { contents } => ("注释", contents.to_string()),
        NodeData::Element { name, .. } => ("元素", String::from(&*name.local)),
        NodeData::ProcessingInstruction { target, .. } => ("未知", target.to_string()),
    };
    let mut attrs: Vec<HtmlAttrJson> = Vec::new();
    if let NodeData::Element { attrs: a, .. } = &node.data {
        for attr in a.borrow().iter() {
            let key = match &attr.name.prefix {
                Some(p) => format!("{}:{}", &**p, &*attr.name.local),
                None => String::from(&*attr.name.local),
            };
            attrs.push(HtmlAttrJson {
                namespace: String::from(&*attr.name.ns),
                key,
                val: attr.value.to_string(),
            });
        }
        attrs.sort_by(|x, y| x.key.cmp(&y.key));
    }
    let children: Vec<HtmlNodeJson> = node.children.borrow().iter().map(to_json_node).collect();
    HtmlNodeJson {
        typ: typ.to_string(),
        data,
        text: inner_text(node),
        attrs,
        children,
    }
}

/// HTML 转义（< > & 及 U+2028/U+2029）。
fn escape_go_json(s: String) -> String {
    s.replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn json_pretty<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string_pretty(v)
        .map(escape_go_json)
        .map_err(|e| err(format!("转换JSON时出错: {}", e)))
}

fn json_compact<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v)
        .map(escape_go_json)
        .map_err(|e| err(format!("转换JSON时出错: {}", e)))
}

/// 叶子节点返回文本、容器节点返回 JSON。
fn marshal_result(node: &Handle) -> Result<String> {
    if is_text_only(node) {
        Ok(inner_text(node))
    } else {
        json_pretty(&to_json_node(node))
    }
}

/// 路径查询：末尾数字作为索引；叶子返回文本数组，容器返回 JSON 节点数组。
fn parse_path_and_query(doc: &Handle, path: &[String]) -> Result<String> {
    if let Some(last) = path.last() {
        if let Ok(idx) = last.parse::<i64>() {
            let nodes = find_all_by_path(doc, &path[..path.len() - 1]);
            if idx < 0 || idx as usize >= nodes.len() {
                return Ok(String::new());
            }
            return marshal_result(&nodes[idx as usize]);
        }
    }
    let nodes = find_all_by_path(doc, path);
    if nodes.is_empty() {
        return Ok("[]".to_string());
    }
    if is_text_only(&nodes[0]) {
        let texts: Vec<String> = nodes.iter().map(inner_text).collect();
        return json_compact(&texts);
    }
    let list: Vec<HtmlNodeJson> = nodes.iter().map(to_json_node).collect();
    json_pretty(&list)
}

/// 从 args[from..] 收集字符串型路径。
fn collect_path(inputs: &crate::inputs::Args, from: usize) -> Vec<String> {
    inputs.list[from.min(inputs.list.len())..]
        .iter()
        .filter_map(|v| match v {
            Value::Str(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

/// HTML解析 / HTML文本（text_mode）：
fn html_parse(d: &mut DicInputs, text_mode: bool) -> Result<Value> {
    let dom = parse_html(&d.inputs.string(1))?;
    let path = collect_path(&d.inputs, 2);
    if !path.is_empty() {
        if text_mode {
            let nodes = find_all_by_path(&dom.document, &path);
            if nodes.is_empty() {
                return Ok(Value::Str(String::new()));
            }
            return Ok(Value::Str(inner_text(&nodes[0])));
        }
        return Ok(Value::Str(parse_path_and_query(&dom.document, &path)?));
    }
    if text_mode {
        return Ok(Value::Str(inner_text(&dom.document)));
    }
    Ok(Value::Str(json_pretty(&to_json_node(&dom.document))?))
}

/// MD转HTML：comrak，开启文档里常用的 GFM 扩展（表格、删除线、自动链接、任务列表）。
fn markdown_to_html(d: &mut DicInputs) -> Result<Value> {
    let mut options = comrak::Options::default();
    options.render.r#unsafe = true;
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    let html = comrak::markdown_to_html(&d.inputs.string(1), &options);
    Ok(Value::Str(html))
}

struct HtmlNode {
    tag: String,
    attrs: Vec<(String, String)>,
    text: String,
    raw: bool,
    children: Vec<usize>,
    parent: Option<usize>,
}

struct HtmlMeta {
    tag: String,
    attrs: Vec<(String, String)>,
}

struct HtmlState {
    lang: String,
    title: String,
    metas: Vec<HtmlMeta>,
    styles: Vec<String>,
    scripts: Vec<String>,
    nodes: Vec<HtmlNode>,
    body: Vec<usize>,
    stack: Vec<usize>,
    body_attrs: Vec<(String, String)>,
    /// 节点绑定的函数值（按钮 / 链接点击）。
    actions: HashMap<usize, Arc<FuncBox>>,
    /// 网页动作令牌：不可猜测，网页端凭它调用注入函数。
    token: String,
    window_id: u64,
    /// `设置图像` 设置的实时画面：已解码，刷新窗口时直接复用，不再读文件 / 解 base64。
    image: Option<Arc<ImageData>>,
}

static NEXT_WINDOW_ID: AtomicU64 = AtomicU64::new(1);

/// 生成网页动作令牌：16 字节随机数，十六进制。
fn new_window_token() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(32);
    for b in buf {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn window_new(d: &mut DicInputs) -> Result<Value> {
    let title = d.inputs.string(1).trim().to_string();
    let state = Arc::new(Mutex::new(HtmlState {
        lang: "zh-CN".to_string(),
        title,
        metas: Vec::new(),
        styles: Vec::new(),
        scripts: Vec::new(),
        nodes: Vec::new(),
        body: Vec::new(),
        stack: Vec::new(),
        body_attrs: Vec::new(),
        actions: HashMap::new(),
        token: new_window_token(),
        window_id: NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed),
        image: None,
    }));
    Ok(Value::Class(build_window_class(state, None)))
}

fn build_window_class(state: Arc<Mutex<HtmlState>>, node: Option<usize>) -> Arc<DicClass> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    m.insert(
        "设置页面标题".into(),
        html_method(state.clone(), node, |st, d| {
            st.title = d.inputs.string(1);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置语言".into(),
        html_method(state.clone(), node, |st, d| {
            st.lang = d.inputs.string(1).trim().to_string();
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置样式".into(),
        html_method(state.clone(), node, |st, d| {
            st.styles.push(d.inputs.string(1));
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置背景".into(),
        html_method(state.clone(), node, |st, d| {
            let val = d.inputs.string(1).trim().to_string();
            if val.is_empty() {
                return Err(err("背景不能为空"));
            }
            match val.as_str() {
                "深色" | "dark" => add_body_attr(st, "class", "nebula-theme-dark"),
                "浅色" | "light" => add_body_attr(st, "class", "nebula-theme-light"),
                _ => add_body_attr(st, "style", &format!("background:{}", val)),
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置居中".into(),
        html_method(state.clone(), node, |st, _d| {
            add_node_attr(st, "class", "nebula-align-center");
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置动画".into(),
        html_method(state.clone(), node, |st, d| {
            let kind = match d.inputs.string(1).trim() {
                "淡入" | "fade" => "fade",
                "缩放" | "zoom" => "zoom",
                _ => "up",
            };
            add_node_attr(st, "class", "nebula-animate");
            add_node_attr(st, "class", &format!("nebula-animate-{}", kind));
            let delay = d.inputs.string(2).trim().to_string();
            if let Ok(sec) = delay.parse::<f64>() {
                if sec > 0.0 {
                    add_node_attr(st, "style", &format!("animation-delay:{}s", sec));
                }
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置平铺".into(),
        html_method(state.clone(), node, |st, _d| {
            add_node_attr(st, "class", "nebula-flat");
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置两端对齐".into(),
        html_method(state.clone(), node, |st, _d| {
            add_node_attr(st, "class", "nebula-space-between");
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置元信息".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("元信息名称不能为空"));
            }
            st.metas.push(HtmlMeta {
                tag: "meta".to_string(),
                attrs: vec![
                    ("name".to_string(), name),
                    ("content".to_string(), d.inputs.string(2)),
                ],
            });
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置图标".into(),
        html_method(state.clone(), node, |st, d| {
            st.metas.push(HtmlMeta {
                tag: "link".to_string(),
                attrs: vec![
                    ("rel".to_string(), "icon".to_string()),
                    ("href".to_string(), d.inputs.string(1)),
                ],
            });
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置脚本".into(),
        html_method(state.clone(), node, |st, d| {
            st.scripts.push(d.inputs.string(1));
            Ok(Value::Str(String::new()))
        }),
    );
    {
        let s2 = state.clone();
        m.insert(
            "创建布局".into(),
            html_method(state.clone(), node, move |st, d| {
                // 只接受一个参数：类名（`#` 开头作 id）；多个类名请用双引号包住。
                // `d.len()` 不含函数名（`Args::len` 已减一），所以参数多于一个即 `> 1`。
                if d.len() > 1 {
                    return Err(err(
                        "创建布局 只接受一个参数：多个类名请用双引号包住",
                    ));
                }
                let mut attrs: Vec<(String, String)> = Vec::new();
                let mut classes: Vec<String> = Vec::new();
                let mut id = String::new();
                for tok in d.inputs.string(1).split_whitespace() {
                    if let Some(v) = tok.strip_prefix('#') {
                        if id.is_empty() {
                            id = v.to_string();
                        }
                    } else {
                        let cls = html_style_class(tok);
                        if !cls.is_empty() {
                            classes.push(cls);
                        }
                    }
                }
                if !classes.is_empty() {
                    attrs.push(("class".to_string(), classes.join(" ")));
                }
                if !id.is_empty() {
                    attrs.push(("id".to_string(), id));
                }
                let nid = push_node(
                    st,
                    HtmlNode {
                        tag: "div".to_string(),
                        attrs,
                        text: String::new(),
                        raw: false,
                        children: Vec::new(),
                        parent: None,
                    },
                );
                // 句柄调用挂在该句柄里；窗口对象调用作为根节点排到 body。
                match node {
                    Some(parent) => {
                        st.nodes[nid].parent = Some(parent);
                        st.nodes[parent].children.push(nid);
                    }
                    None => st.body.push(nid),
                }
                st.stack.push(nid);
                Ok(Value::Class(build_window_class(s2.clone(), Some(nid))))
            }),
        );
    }
    m.insert(
        "id".into(),
        html_method(state.clone(), node, |st, d| {
            let val = d.inputs.string(1).trim().trim_start_matches('#').to_string();
            let Some(&top) = st.stack.last() else {
                return Ok(Value::Str(String::new()));
            };
            let attrs = &mut st.nodes[top].attrs;
            if val.is_empty() {
                attrs.retain(|(k, _)| k != "id");
            } else if let Some(entry) = attrs.iter_mut().find(|(k, _)| k == "id") {
                entry.1 = val;
            } else {
                attrs.push(("id".to_string(), val));
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "class".into(),
        html_method(state.clone(), node, |st, d| {
            let mut classes: Vec<String> = Vec::new();
            for i in 1..=d.len() {
                for tok in d.inputs.string(i).split_whitespace() {
                    let cls = html_style_class(tok);
                    if !cls.is_empty() {
                        classes.push(cls);
                    }
                }
            }
            for cls in classes {
                add_node_attr(st, "class", &cls);
            }
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置属性".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("属性名不能为空"));
            }
            let val = d.inputs.string(2);
            add_node_attr(st, &name, &val);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置标题".into(),
        html_method(state.clone(), node, |st, d| {
            let text = d.inputs.string(1);
            if text.trim().is_empty() {
                return Err(err("标题内容不能为空"));
            }
            let mut level = 1i64;
            if let Some(v) = d.inputs.get(2).and_then(value_to_int) {
                level = v;
            }
            if !(1..=6).contains(&level) {
                return Err(err("标题级别只能是 1~6"));
            }
            let mut attrs: Vec<(String, String)> = Vec::new();
            let cls = html_style_class(&d.inputs.string(3));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let nid = push_node(
                st,
                HtmlNode {
                    tag: format!("h{}", level),
                    attrs,
                    text,
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置文本".into(),
        html_method(state.clone(), node, |st, d| {
            let mut attrs: Vec<(String, String)> = Vec::new();
            let cls = html_style_class(&d.inputs.string(2));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let nid = push_node(
                st,
                HtmlNode {
                    tag: "p".to_string(),
                    attrs,
                    text: d.inputs.string(1),
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置按钮".into(),
        html_method(state.clone(), node, |st, d| {
            let text = d.inputs.string(1);
            if text.trim().is_empty() {
                return Err(err("按钮文本不能为空"));
            }
            let href = d.inputs.string(2).trim().to_string();
            let mut classes = "nebula-btn".to_string();
            let style = d.inputs.string(3).trim().to_string();
            if !style.is_empty() {
                match style.as_str() {
                    "主要" | "primary" => classes.push_str(" nebula-btn-primary"),
                    "次要" | "secondary" => classes.push_str(" nebula-btn-secondary"),
                    "成功" | "success" => classes.push_str(" nebula-btn-success"),
                    "警告" | "warning" => classes.push_str(" nebula-btn-warning"),
                    "危险" | "danger" => classes.push_str(" nebula-btn-danger"),
                    "幽灵" | "ghost" => classes.push_str(" nebula-btn-ghost"),
                    _ => {
                        classes.push(' ');
                        classes.push_str(&style);
                    }
                }
            }
            let extra = html_style_class(&d.inputs.string(4));
            if !extra.is_empty() {
                classes.push(' ');
                classes.push_str(&extra);
            }
            let action = bind_action(d, 5)?;
            let mut tag = "a".to_string();
            let mut attrs: Vec<(String, String)> = vec![("class".to_string(), classes)];
            if href.is_empty() || href == "-" {
                tag = "button".to_string();
                attrs.push(("type".to_string(), "button".to_string()));
            } else {
                attrs.push(("href".to_string(), href));
            }
            let nid = push_node(
                st,
                HtmlNode {
                    tag,
                    attrs,
                    text,
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            if let Some(func) = action {
                st.nodes[nid]
                    .attrs
                    .push(("data-nb-window".to_string(), st.token.clone()));
                st.nodes[nid]
                    .attrs
                    .push(("data-nb-action".to_string(), nid.to_string()));
                st.actions.insert(nid, func);
            }
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置链接".into(),
        html_method(state.clone(), node, |st, d| {
            let text = d.inputs.string(1);
            let href = d.inputs.string(2).trim().to_string();
            if text.trim().is_empty() || href.is_empty() {
                return Err(err("链接文本与地址都不能为空"));
            }
            let action = bind_action(d, 4)?;
            let mut attrs: Vec<(String, String)> = vec![("href".to_string(), href)];
            let cls = html_style_class(&d.inputs.string(3));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let nid = push_node(
                st,
                HtmlNode {
                    tag: "a".to_string(),
                    attrs,
                    text,
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            if let Some(func) = action {
                st.nodes[nid]
                    .attrs
                    .push(("data-nb-window".to_string(), st.token.clone()));
                st.nodes[nid]
                    .attrs
                    .push(("data-nb-action".to_string(), nid.to_string()));
                st.actions.insert(nid, func);
            }
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置图片".into(),
        html_method(state.clone(), node, |st, d| {
            let src = d.inputs.string(1).trim().to_string();
            if src.is_empty() {
                return Err(err("图片地址不能为空"));
            }
            let mut attrs: Vec<(String, String)> = vec![("src".to_string(), src)];
            let alt = d.inputs.string(2);
            if !alt.is_empty() {
                attrs.push(("alt".to_string(), alt));
            }
            let cls = html_style_class(&d.inputs.string(3));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let nid = push_node(
                st,
                HtmlNode {
                    tag: "img".to_string(),
                    attrs,
                    text: String::new(),
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    // 实时画面：传图片字节 / `±img=...±` 信封 / 地址均可；同一窗口反复调用只替换这一张图，
    // 刷新时直接复用已解码的 BGRA，适合逐帧绘制（海龟绘图的窗口展示）。
    m.insert(
        "设置图像".into(),
        html_method(state.clone(), node, |st, d| {
            st.image = match d.inputs.get(1) {
                Some(Value::Bytes(b)) => decode_image_bytes(b.as_slice()),
                Some(Value::Str(s)) => {
                    let s = s.trim();
                    if s.is_empty() {
                        None
                    } else if let Some((bytes, _)) = crate::util::decode_image_marker(s) {
                        decode_image_bytes(&bytes)
                    } else {
                        decode_image(s)
                    }
                }
                _ => None,
            };
            Ok(Value::Str(String::new()))
        }),
    );
    // 原始像素：接收 `$画布.原始$`（前 8 字节宽高 + BGRA），不经过图片编解码，适合逐帧刷新。
    m.insert(
        "设置原始图像".into(),
        html_method(state.clone(), node, |st, d| {
            st.image = match d.inputs.get(1) {
                Some(Value::Bytes(b)) => raw_image_data(b.as_slice()),
                _ => None,
            };
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置输入框".into(),
        html_method(state.clone(), node, |st, d| {
            let name = d.inputs.string(1).trim().to_string();
            if name.is_empty() {
                return Err(err("输入框名称不能为空"));
            }
            let mut typ = d.inputs.string(3).trim().to_string();
            if typ.is_empty() {
                typ = "text".to_string();
            }
            let mut attrs: Vec<(String, String)> =
                vec![("type".to_string(), typ), ("name".to_string(), name)];
            let ph = d.inputs.string(2);
            if !ph.is_empty() {
                attrs.push(("placeholder".to_string(), ph));
            }
            let cls = html_style_class(&d.inputs.string(4));
            if !cls.is_empty() {
                attrs.push(("class".to_string(), cls));
            }
            let nid = push_node(
                st,
                HtmlNode {
                    tag: "input".to_string(),
                    attrs,
                    text: String::new(),
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置列表".into(),
        html_method(state.clone(), node, |st, d| {
            let items = d.inputs.string_after_list(1);
            let mut children = Vec::new();
            for item in items {
                let cid = push_node(
                    st,
                    HtmlNode {
                        tag: "li".to_string(),
                        attrs: Vec::new(),
                        text: item,
                        raw: false,
                        children: Vec::new(),
                        parent: None,
                    },
                );
                children.push(cid);
            }
            let ul = push_node(
                st,
                HtmlNode {
                    tag: "ul".to_string(),
                    attrs: Vec::new(),
                    text: String::new(),
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            st.nodes[ul].children = children;
            append_node(st, ul);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置分割线".into(),
        html_method(state.clone(), node, |st, _d| {
            let nid = push_node(
                st,
                HtmlNode {
                    tag: "hr".to_string(),
                    attrs: Vec::new(),
                    text: String::new(),
                    raw: false,
                    children: Vec::new(),
                    parent: None,
                },
            );
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置原始".into(),
        html_method(state.clone(), node, |st, d| {
            let nid = push_node(
                st,
                HtmlNode {
                    tag: String::new(),
                    attrs: Vec::new(),
                    text: d.inputs.string(1),
                    raw: true,
                    children: Vec::new(),
                    parent: None,
                },
            );
            append_node(st, nid);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "获取".into(),
        html_method(state.clone(), node, |st, d| {
            register_web_actions(st, d);
            match d.inputs.string(1).trim() {
                "片段" | "主体" => Ok(Value::Str(render_body(st))),
                "头部" => Ok(Value::Str(
                    render_head(st).trim_end_matches('\n').to_string(),
                )),
                _ => Ok(Value::Str(render_full(st))),
            }
        }),
    );
    m.insert(
        "显示".into(),
        html_method(state.clone(), node, |st, d| {
            let width = d
                .inputs
                .get(1)
                .and_then(value_to_int)
                .unwrap_or(960)
                .clamp(320, 7680) as i32;
            let height = d
                .inputs
                .get(2)
                .and_then(value_to_int)
                .unwrap_or(720)
                .clamp(240, 4320) as i32;
            let doc = build_ui_doc(st);
            let title = window_title(st);
            super::ui_native::show(
                st.window_id,
                title,
                doc,
                width,
                height,
                window_action_handler(d.dic.clone(), d.v.clone()),
            )?;
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "刷新".into(),
        html_method(state.clone(), node, |st, d| {
            let doc = build_ui_doc(st);
            let title = window_title(st);
            super::ui_native::update(
                st.window_id,
                title,
                doc,
                window_action_handler(d.dic.clone(), d.v.clone()),
            )?;
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "关闭".into(),
        html_method(state.clone(), node, |st, _d| {
            WEB_ACTIONS.lock().unwrap().remove(&st.token);
            super::ui_native::close(st.window_id)?;
            Ok(Value::Str(String::new()))
        }),
    );

    let inst = Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    });
    // 布局句柄支持 `a.id:#名称` / `a.class:类名` 直接写节点属性。
    if node.is_some() {
        let mut props = HashMap::new();
        for name in ["id", "class"] {
            props.insert(
                name.to_string(),
                PropAccessor {
                    read: None,
                    write: Some(vec![format!("$自己.{name} %值%$")]),
                    write_lines: vec![0],
                },
            );
        }
        inst.local_value.set_props(Arc::new(props));
    }
    inst
}

/// 把依赖构建器的自由函数包装为对象方法：先把插入位置切回该布局分支（若有），再执行。
fn html_method(
    state: Arc<Mutex<HtmlState>>,
    node: Option<usize>,
    f: impl Fn(&mut HtmlState, &mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        let mut g = state.lock().unwrap();
        if let Some(n) = node {
            let ns = chain(&g, n);
            g.stack = ns;
        }
        f(&mut g, d)
    })
}

fn chain(st: &HtmlState, node: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut cur = Some(node);
    while let Some(n) = cur {
        out.push(n);
        cur = st.nodes[n].parent;
    }
    out.reverse();
    out
}

fn push_node(st: &mut HtmlState, node: HtmlNode) -> usize {
    st.nodes.push(node);
    st.nodes.len() - 1
}

fn append_node(st: &mut HtmlState, id: usize) {
    match st.stack.last().copied() {
        Some(parent) => {
            st.nodes[id].parent = Some(parent);
            st.nodes[parent].children.push(id);
        }
        None => {
            st.nodes[id].parent = None;
            st.body.push(id);
        }
    }
}

/// 原生窗口标题：页面标题为空时用默认名。
fn window_title(st: &HtmlState) -> &str {
    let title = st.title.trim();
    if title.is_empty() {
        "Nebula"
    } else {
        title
    }
}

/// 把 HTML 构建器的状态转换成统一 UI 组件树（供 Windows 原生窗口渲染）。
fn build_ui_doc(st: &HtmlState) -> UiDoc {
    let mut doc = UiDoc::default();
    for (key, val) in &st.body_attrs {
        match key.as_str() {
            "class" => {
                if val.split_whitespace().any(|c| c == "nebula-theme-dark") {
                    doc.theme = ThemeKind::Dark;
                } else if val.split_whitespace().any(|c| c == "nebula-theme-light") {
                    doc.theme = ThemeKind::Light;
                }
            }
            "style" => {
                if let Some(color) = css_background_color(val) {
                    doc.background = Some(color);
                }
            }
            _ => {}
        }
    }
    doc.widgets = st
        .body
        .iter()
        .filter_map(|&id| convert_ui_node(st, id))
        .collect();
    // `设置图像`：实时画面固定排在最后，反复刷新只替换这一张图。
    if let Some(data) = &st.image {
        doc.widgets.push(UiWidget {
            kind: UiKind::Image,
            image: Some(UiImage {
                alt: String::new(),
                data: Some(data.clone()),
            }),
            ..Default::default()
        });
    }
    doc
}

fn css_background_color(style: &str) -> Option<u32> {
    for decl in style.split(';') {
        let Some((key, val)) = decl.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.eq_ignore_ascii_case("background") || key.eq_ignore_ascii_case("background-color") {
            if let Some(color) = parse_hex_color(val.trim()) {
                return Some(color);
            }
        }
    }
    None
}

fn parse_hex_color(raw: &str) -> Option<u32> {
    let hex = raw.strip_prefix('#')?;
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some(
                (u32::from(r) * 17) << 16 | (u32::from(g) * 17) << 8 | (u32::from(b) * 17),
            )
        }
        6 => u32::from_str_radix(hex, 16).ok(),
        _ => None,
    }
}

fn node_attr<'a>(node: &'a HtmlNode, key: &str) -> Option<&'a str> {
    node.attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn node_classes(node: &HtmlNode) -> Vec<&str> {
    node_attr(node, "class")
        .map(|s| s.split_whitespace().collect())
        .unwrap_or_default()
}

fn panel_kind(classes: &[&str]) -> PanelKind {
    let has = |c: &str| classes.iter().any(|x| *x == c);
    if has("nebula-page") {
        PanelKind::Page
    } else if has("nebula-fullscreen") {
        PanelKind::Fullscreen
    } else if has("nebula-center-card") {
        PanelKind::CenterCard
    } else if has("nebula-center") {
        PanelKind::Center
    } else if has("nebula-container") {
        PanelKind::Container
    } else if has("nebula-header") {
        PanelKind::Header
    } else if has("nebula-footer") {
        PanelKind::Footer
    } else if has("nebula-main") {
        PanelKind::Main
    } else if has("nebula-nav") {
        PanelKind::Nav
    } else if has("nebula-aside") {
        PanelKind::Aside
    } else if has("nebula-section") {
        PanelKind::Section
    } else if has("nebula-card") {
        PanelKind::Card
    } else if has("nebula-row") {
        PanelKind::Row
    } else if has("nebula-col") {
        PanelKind::Col
    } else if has("nebula-grid") {
        PanelKind::Grid
    } else if has("nebula-form") {
        PanelKind::Form
    } else {
        PanelKind::Plain
    }
}

fn button_kind(classes: &[&str]) -> ButtonKind {
    let has = |c: &str| classes.iter().any(|x| *x == c);
    if has("nebula-btn-primary") {
        ButtonKind::Primary
    } else if has("nebula-btn-secondary") {
        ButtonKind::Secondary
    } else if has("nebula-btn-success") {
        ButtonKind::Success
    } else if has("nebula-btn-warning") {
        ButtonKind::Warning
    } else if has("nebula-btn-danger") {
        ButtonKind::Danger
    } else if has("nebula-btn-ghost") {
        ButtonKind::Ghost
    } else {
        ButtonKind::Default
    }
}

/// 把一个 HTML 节点转换成统一 UI 组件；`raw` 片段在原生渲染里忽略。
fn convert_ui_node(st: &HtmlState, id: usize) -> Option<UiWidget> {
    let node = &st.nodes[id];
    if node.tag.is_empty() {
        return None;
    }
    let classes = node_classes(node);
    let has = |c: &str| classes.iter().any(|x| *x == c);
    let mut widget = match node.tag.as_str() {
        "h1" => UiWidget::text(TextKind::H1, node.text.clone()),
        "h2" => UiWidget::text(TextKind::H2, node.text.clone()),
        "h3" => UiWidget::text(TextKind::H3, node.text.clone()),
        "h4" => UiWidget::text(TextKind::H4, node.text.clone()),
        "h5" => UiWidget::text(TextKind::H5, node.text.clone()),
        "h6" => UiWidget::text(TextKind::H6, node.text.clone()),
        "p" => UiWidget::text(TextKind::Paragraph, node.text.clone()),
        "a" => {
            if has("nebula-btn") {
                UiWidget {
                    kind: UiKind::Button(button_kind(&classes)),
                    text: node.text.clone(),
                    href: node_attr(node, "href").map(str::to_string),
                    ..Default::default()
                }
            } else {
                UiWidget {
                    kind: UiKind::Text(TextKind::Link),
                    text: node.text.clone(),
                    href: node_attr(node, "href").map(str::to_string),
                    ..Default::default()
                }
            }
        }
        "button" => UiWidget {
            kind: UiKind::Button(button_kind(&classes)),
            text: node.text.clone(),
            ..Default::default()
        },
        "input" => UiWidget {
            kind: UiKind::Input,
            input: Some(UiInput {
                name: node_attr(node, "name").unwrap_or("").to_string(),
                placeholder: node_attr(node, "placeholder").unwrap_or("").to_string(),
                password: node_attr(node, "type")
                    .map(|t| t.eq_ignore_ascii_case("password"))
                    .unwrap_or(false),
            }),
            ..Default::default()
        },
        "img" => {
            let src = node_attr(node, "src").unwrap_or("").to_string();
            let alt = node_attr(node, "alt").unwrap_or("").to_string();
            let data = decode_image(&src);
            UiWidget {
                kind: UiKind::Image,
                image: Some(UiImage { alt, data }),
                ..Default::default()
            }
        }
        "hr" => UiWidget {
            kind: UiKind::Divider,
            ..Default::default()
        },
        "ul" => {
            let mut col = UiWidget::panel(PanelKind::Col);
            for &cid in &node.children {
                let item = &st.nodes[cid];
                if item.tag != "li" {
                    continue;
                }
                col.children
                    .push(UiWidget::text(TextKind::Paragraph, format!("• {}", item.text)));
            }
            col
        }
        _ => {
            let mut panel = UiWidget::panel(panel_kind(&classes));
            panel.children = node
                .children
                .iter()
                .filter_map(|&cid| convert_ui_node(st, cid))
                .collect();
            panel
        }
    };

    if let UiKind::Text(kind) = widget.kind {
        if has("nebula-brand") {
            widget.kind = UiKind::Text(TextKind::Brand);
        } else if has("nebula-badge") {
            widget.kind = UiKind::Text(TextKind::Badge);
        } else if has("nebula-lead") {
            widget.kind = UiKind::Text(TextKind::Lead);
        } else if has("nebula-icon") {
            widget.kind = UiKind::Text(TextKind::Icon);
        } else if has("nebula-hero") && kind == TextKind::Paragraph {
            widget.kind = UiKind::Text(TextKind::Lead);
        }
    }
    widget.action = st.actions.get(&id).cloned();
    widget.muted = has("nebula-muted");
    if has("nebula-align-center") {
        widget.align = Align::Center;
    }
    widget.space_between = has("nebula-space-between");
    widget.flat = has("nebula-flat");
    widget.hero = has("nebula-hero");
    Some(widget)
}

fn add_body_attr(st: &mut HtmlState, key: &str, val: &str) {
    for i in 0..st.body_attrs.len() {
        if st.body_attrs[i].0 != key {
            continue;
        }
        let old = st.body_attrs[i].1.trim().to_string();
        if old.is_empty() {
            st.body_attrs[i].1 = val.to_string();
            return;
        }
        if key == "class" {
            if !format!(" {} ", old).contains(&format!(" {} ", val)) {
                st.body_attrs[i].1 = format!("{} {}", old, val);
            }
            return;
        }
        st.body_attrs[i].1 = format!("{};{}", old.trim_end_matches(';'), val);
        return;
    }
    st.body_attrs.push((key.to_string(), val.to_string()));
}

/// 给当前布局节点追加属性：class 合并去重、style 以分号拼接，其它同名覆盖。
fn add_node_attr(st: &mut HtmlState, key: &str, val: &str) {
    let Some(top) = st.stack.last().copied() else {
        add_body_attr(st, key, val);
        return;
    };
    let attrs = &mut st.nodes[top].attrs;
    if let Some(entry) = attrs.iter_mut().find(|(k, _)| k == key) {
        let old = entry.1.trim().to_string();
        if old.is_empty() {
            entry.1 = val.to_string();
        } else if key == "class" {
            if !format!(" {} ", old).contains(&format!(" {} ", val)) {
                entry.1 = format!("{} {}", old, val);
            }
        } else {
            entry.1 = format!("{};{}", old.trim_end_matches(';'), val);
        }
        return;
    }
    attrs.push((key.to_string(), val.to_string()));
}

fn value_to_int(v: &Value) -> Option<i64> {
    match v {
        Value::Int(n) => Some(*n),
        Value::Float(f) => Some(*f as i64),
        Value::Str(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// 语义样式名 -> 内置类名；未命中时原样返回（可直接写自定义类名）。
fn html_style_class(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() || name == "-" {
        return String::new();
    }
    match name {
        "品牌" | "brand" => "nebula-brand",
        "主视觉" | "首屏" | "hero" => "nebula-hero",
        "徽标" | "标签" | "badge" | "tag" => "nebula-badge",
        "引导" | "引言" | "lead" => "nebula-lead",
        "图标" | "icon" => "nebula-icon",
        "弱化" | "次要文字" | "muted" => "nebula-muted",
        "居中" | "center" => "nebula-align-center",
        "悬停" | "悬浮" | "hover" => "nebula-hover",
        "按钮组" | "操作" | "actions" => "nebula-actions",
        _ => name,
    }
    .to_string()
}

/// 读取第 i 个参数作为绑定函数值；空或 `-` 表示不绑定。
fn bind_action(d: &DicInputs, i: usize) -> Result<Option<Arc<FuncBox>>> {
    match d.inputs.get_cloned(i) {
        Value::Null => Ok(None),
        Value::Func(func) => Ok(Some(func)),
        Value::Str(s) if s.trim().is_empty() || s.trim() == "-" => Ok(None),
        other => Err(err(format!(
            "绑定函数需要函数值：请写 %函数@函数名%，实际为 {}",
            crate::util::any_to_string(&other)
        ))),
    }
}

/// 原生窗口动作处理器：点击按钮 / 链接时直接调用绑定的函数值。
///
/// 窗口线程不能复用当前执行帧，所以每次点击新建一个以原作用域为父的帧，
/// 事件信息通过 `%事件%` / `%控件%` / `%值%` 注入。
fn window_action_handler(dic: Arc<BuildValue>, scope: DicVal) -> UiActionHandler {
    Arc::new(move |ev: UiActionEvent| {
        let dic = dic.clone();
        let scope = scope.clone();
        let _ = std::thread::Builder::new()
            .name("nebula-window-action".to_string())
            .spawn(move || {
                let frame = DicVal::new();
                // 把注册时的作用域快照并入事件帧，函数里能读原来的全局变量。
                for (k, v) in scope.scope.get_all_chain() {
                    frame.scope.set_raw(&k, v);
                }
                frame.scope.set("事件", Value::Str(ev.event));
                frame.scope.set("控件", Value::Str(ev.control));
                frame.scope.set("值", Value::Str(ev.values));
                frame.scope.set_parent(Some(scope.scope.clone()));
                let _depth = match crate::interp::enter_call_depth() {
                    Ok(guard) => guard,
                    Err(_) => {
                        eprintln!("窗口动作执行失败：函数调用层级已达上限");
                        return;
                    }
                };
                match crate::interp::call_func_value(&dic, &frame, &ev.function, Vec::new()) {
                    Ok(value) => {
                        let text = crate::util::any_to_string(&value);
                        if !text.is_empty() {
                            println!("{text}");
                        }
                    }
                    Err(e) => eprintln!("窗口动作执行失败：{e}"),
                }
            });
    })
}

// ---------------------------------------------------------------------------
// 网页端动作：有注入函数时用同源 POST 执行
// ---------------------------------------------------------------------------

/// 内置动作端点：页面里的按钮 / 链接 POST JSON 到这里执行注入的函数值。
const UI_ACTION_PATH: &str = "/__nebula_ui";

#[derive(Clone)]
struct WebActionTarget {
    dic: Arc<BuildValue>,
    scope: DicVal,
    actions: HashMap<usize, Arc<FuncBox>>,
    last_used: Instant,
}

static WEB_ACTIONS: std::sync::LazyLock<Mutex<HashMap<String, WebActionTarget>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static UI_ROUTE_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// 网页端桥接脚本：点击带 `data-nb-*` 的控件时，POST 窗口令牌、动作编号与输入框值。
const UI_BRIDGE_JS: &str = r#"
(function () {
  if (window.__nebulaUiBridge || !location.host) return;
  window.__nebulaUiBridge = true;
  function values() {
    var out = {}, list = document.querySelectorAll('input[name]');
    for (var i = 0; i < list.length; i++) out[list[i].name] = list[i].value;
    return out;
  }
  function invoke(el) {
    var body = JSON.stringify({
      w: el.getAttribute('data-nb-window'),
      a: Number(el.getAttribute('data-nb-action')),
      c: (el.textContent || '').trim(),
      v: values()
    });
    fetch('/__nebula_ui', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: body
    }).then(function (r) { return r.json(); }).then(function (r) {
      if (r && r.ok === false) console.error('[Nebula]', r.error);
      else if (r && r.output) console.log('[Nebula]', r.output);
    }).catch(function (e) { console.error('[Nebula]', e); });
  }
  document.addEventListener('click', function (ev) {
    var el = ev.target && ev.target.closest ? ev.target.closest('[data-nb-action]') : null;
    if (!el) return;
    ev.preventDefault();
    invoke(el);
  });
})();
"#;

/// 登记内置动作 POST 端点（进程内只登记一次）。
fn ensure_ui_route() {
    UI_ROUTE_ONCE.get_or_init(|| {
        crate::httpd::routes().register("POST", UI_ACTION_PATH, Arc::new(ui_post_handler));
    });
}

/// 渲染网页时登记窗口动作；没有动作则移除旧登记。
fn register_web_actions(st: &HtmlState, d: &DicInputs) {
    if st.actions.is_empty() {
        WEB_ACTIONS.lock().unwrap().remove(&st.token);
        return;
    }
    ensure_ui_route();
    let now = Instant::now();
    let mut map = WEB_ACTIONS.lock().unwrap();
    map.retain(|_, target| now.duration_since(target.last_used) < Duration::from_secs(3600));
    map.insert(
        st.token.clone(),
        WebActionTarget {
            dic: d.dic.clone(),
            scope: d.v.clone(),
            actions: st.actions.clone(),
            last_used: now,
        },
    );
}

/// POST 端点：解析请求体 JSON 并执行对应动作。
fn ui_post_handler(req: &crate::http_types::HttpRequest) -> crate::http_types::HttpResponse {
    let text = String::from_utf8_lossy(&req.body);
    crate::http_types::HttpResponse::json(ui_action_dispatch(&text))
}

/// 执行一条网页动作：`{"w":窗口令牌,"a":动作编号,"c":控件文本,"v":{输入框值}}`。
fn ui_action_dispatch(text: &str) -> serde_json::Value {
    fn fail(msg: &str) -> serde_json::Value {
        serde_json::json!({ "ok": false, "error": msg })
    }
    let Ok(msg) = serde_json::from_str::<serde_json::Value>(text) else {
        return fail("请求体不是合法 JSON");
    };
    let Some(window) = msg.get("w").and_then(serde_json::Value::as_str) else {
        return fail("缺少窗口令牌");
    };
    let Some(action) = msg.get("a").and_then(serde_json::Value::as_u64) else {
        return fail("缺少动作编号");
    };
    let control = msg
        .get("c")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let values = msg
        .get("v")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
        .to_string();
    let target = {
        let mut map = WEB_ACTIONS.lock().unwrap();
        let Some(target) = map.get_mut(window) else {
            return fail("窗口已失效，请刷新页面");
        };
        target.last_used = Instant::now();
        target.clone()
    };
    let Some(func) = target.actions.get(&(action as usize)).cloned() else {
        return fail("动作不存在，请刷新页面");
    };
    let frame = DicVal::new();
    for (k, v) in target.scope.scope.get_all_chain() {
        frame.scope.set_raw(&k, v);
    }
    frame.scope.set("事件", Value::Str("点击".to_string()));
    frame.scope.set("控件", Value::Str(control));
    frame.scope.set("值", Value::Str(values));
    frame.scope.set_parent(Some(target.scope.scope.clone()));
    let _depth = match crate::interp::enter_call_depth() {
        Ok(guard) => guard,
        Err(_) => return fail("函数调用层级已达上限"),
    };
    match crate::interp::call_func_value(&target.dic, &frame, &func, Vec::new()) {
        Ok(value) => serde_json::json!({
            "ok": true,
            "output": crate::util::any_to_string(&value)
        }),
        Err(e) => fail(&e),
    }
}

fn render_simple(tag: &str, attrs: &[(String, String)]) -> String {
    let mut s = format!("<{}", tag);
    for (k, v) in attrs {
        s.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    s.push('>');
    s
}

fn render_body(st: &HtmlState) -> String {
    let mut sb = String::new();
    for (i, &id) in st.body.iter().enumerate() {
        if i > 0 {
            sb.push('\n');
        }
        render_html_node(&mut sb, st, id, "");
    }
    if !st.actions.is_empty() {
        sb.push_str("  <script>\n");
        sb.push_str(UI_BRIDGE_JS);
        sb.push_str("  </script>\n");
    }
    sb
}

fn render_head(st: &HtmlState) -> String {
    let mut sb = String::new();
    sb.push_str("  <meta charset=\"UTF-8\">\n");
    if !st.metas.iter().any(|m| {
        m.attrs
            .iter()
            .any(|(k, v)| k == "name" && v.eq_ignore_ascii_case("viewport"))
    }) {
        sb.push_str(
            "  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n",
        );
    }
    if !st.metas.iter().any(|m| {
        m.tag == "link"
            && m.attrs
                .iter()
                .any(|(k, v)| k == "rel" && v.eq_ignore_ascii_case("icon"))
    }) {
        sb.push_str("  <link rel=\"icon\" href=\"/favicon.ico\">\n");
    }
    if !st.title.is_empty() {
        sb.push_str(&format!("  <title>{}</title>\n", html_escape(&st.title)));
    }
    for meta in &st.metas {
        sb.push_str(&format!("  {}\n", render_simple(&meta.tag, &meta.attrs)));
    }
    sb.push_str("  <style>\n");
    sb.push_str(HTML_DEFAULT_STYLE);
    sb.push_str("\n  </style>\n");
    for s in &st.styles {
        sb.push_str(&format!("  <style>\n{}\n  </style>\n", s));
    }
    sb
}

fn render_full(st: &HtmlState) -> String {
    let mut sb = String::new();
    sb.push_str("<!DOCTYPE html>\n");
    sb.push_str(&format!("<html lang=\"{}\">\n", html_escape(&st.lang)));
    sb.push_str("<head>\n");
    sb.push_str(&render_head(st));
    sb.push_str("</head>\n");
    sb.push_str("<body");
    for (k, v) in &st.body_attrs {
        sb.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    sb.push_str(">\n");
    let body = render_body(st);
    if !body.is_empty() {
        sb.push_str(&body);
        sb.push('\n');
    }
    for s in &st.scripts {
        sb.push_str(&format!("  <script>\n{}\n  </script>\n", s));
    }
    sb.push_str("</body>\n</html>");
    sb
}

fn render_html_node(sb: &mut String, st: &HtmlState, id: usize, indent: &str) {
    let n = &st.nodes[id];
    if n.tag.is_empty() {
        sb.push_str(indent);
        sb.push_str(&n.text);
        return;
    }
    sb.push_str(indent);
    sb.push_str(&format!("<{}", n.tag));
    for (k, v) in &n.attrs {
        sb.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    sb.push('>');
    if is_void_tag(&n.tag) {
        return;
    }
    if !n.text.is_empty() {
        if n.raw {
            sb.push_str(&n.text);
        } else {
            sb.push_str(&html_escape(&n.text));
        }
    }
    if !n.children.is_empty() {
        sb.push('\n');
        for &c in &n.children {
            render_html_node(sb, st, c, &format!("{}  ", indent));
            sb.push('\n');
        }
        sb.push_str(indent);
    }
    sb.push_str(&format!("</{}>", n.tag));
}

/// html.EscapeString / template.HTMLEscapeString 等价实现（转义 5 个字符）。
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            _ => out.push(c),
        }
    }
    out
}

static ENTITIES: once_cell::sync::Lazy<HashMap<&'static str, &'static str>> =
    once_cell::sync::Lazy::new(|| {
        let mut m = HashMap::with_capacity(entities::ENTITIES.len());
        for e in entities::ENTITIES.iter() {
            if let Some(name) = e.entity.strip_prefix('&') {
                m.insert(name, e.characters);
            }
        }
        m
    });

static LONGEST_ENTITY_WITHOUT_SEMICOLON: once_cell::sync::Lazy<usize> =
    once_cell::sync::Lazy::new(|| {
        ENTITIES
            .keys()
            .filter(|k| !k.ends_with(';'))
            .map(|k| k.len())
            .max()
            .unwrap_or(0)
    });

const REPLACEMENT_TABLE: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// HTML 实体反转义实现（逐字节）： 支持全量 HTML5 命名实体（含无分号旧式形式与多码点实体）、十进制/十六进制数字实体， 以及 Windows-1252 控制字符替换与非法码点 U+FFFD 替换。未匹配的实体原样保留。
fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut src = 0usize;
    while src < b.len() {
        if b[src] != b'&' {
            out.push(b[src]);
            src += 1;
            continue;
        }
        let (consumed, replacement) = unescape_entity(b, src);
        out.extend_from_slice(&replacement);
        src += consumed;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 解析 b[src]（必为 &）处的实体，返回（消费字节数, 替换输出）。
fn unescape_entity(b: &[u8], src: usize) -> (usize, Vec<u8>) {
    let s = &b[src..];
    let mut i = 1usize;
    if s.len() <= 1 {
        return (1, vec![b'&']);
    }

    if s[i] == b'#' {
        if s.len() <= 3 {
            return (1, vec![b'&']);
        }
        i += 1;
        let mut hex = false;
        if s[i] == b'x' || s[i] == b'X' {
            hex = true;
            i += 1;
        }
        let mut x: u32 = 0;
        while i < s.len() {
            let c = s[i];
            i += 1;
            let digit = if hex {
                match c {
                    b'0'..=b'9' => Some(c - b'0'),
                    b'a'..=b'f' => Some(c - b'a' + 10),
                    b'A'..=b'F' => Some(c - b'A' + 10),
                    _ => None,
                }
            } else if c.is_ascii_digit() {
                Some(c - b'0')
            } else {
                None
            };
            if let Some(d) = digit {
                x = x
                    .wrapping_mul(if hex { 16 } else { 10 })
                    .wrapping_add(d as u32);
                continue;
            }
            if c != b';' {
                i -= 1;
            }
            break;
        }
        if i <= 3 {
            return (1, vec![b'&']);
        }
        let ch = if (0x80..=0x9F).contains(&x) {
            REPLACEMENT_TABLE[(x - 0x80) as usize]
        } else if x == 0 || (0xD800..=0xDFFF).contains(&x) || x > 0x10FFFF {
            '\u{FFFD}'
        } else {
            char::from_u32(x).unwrap_or('\u{FFFD}')
        };
        let mut buf = [0u8; 4];
        return (i, ch.encode_utf8(&mut buf).as_bytes().to_vec());
    }

    while i < s.len() {
        let c = s[i];
        i += 1;
        if c.is_ascii_alphanumeric() {
            continue;
        }
        if c != b';' {
            i -= 1;
        }
        break;
    }

    let name = match std::str::from_utf8(&s[1..i]) {
        Ok(n) => n,
        Err(_) => return (i, s[..i].to_vec()),
    };
    if !name.is_empty() {
        if let Some(v) = ENTITIES.get(name) {
            return (i, v.as_bytes().to_vec());
        }
        let mut max_len = i.saturating_sub(2);
        if max_len > *LONGEST_ENTITY_WITHOUT_SEMICOLON {
            max_len = *LONGEST_ENTITY_WITHOUT_SEMICOLON;
        }
        let mut j = max_len;
        while j > 1 {
            if let Ok(sub) = std::str::from_utf8(&s[1..1 + j]) {
                if let Some(v) = ENTITIES.get(sub) {
                    if v.chars().count() == 1 {
                        return (j + 1, v.as_bytes().to_vec());
                    }
                }
            }
            j -= 1;
        }
    }
    (i, s[..i].to_vec())
}

const HTML_DEFAULT_STYLE: &str = r##":root{--nebula-primary:#4f46e5;--nebula-primary-dark:#4338ca;--nebula-bg:#f5f6fa;--nebula-surface:#ffffff;--nebula-text:#1f2937;--nebula-muted:#6b7280;--nebula-border:#e5e7eb;--nebula-radius:12px;--nebula-shadow:0 1px 2px rgba(16,24,40,.05),0 10px 30px -18px rgba(16,24,40,.35);--nebula-ring:0 0 0 3px rgba(79,70,229,.18);--nebula-hero-from:#4f46e5;--nebula-hero-to:#7c3aed;--nebula-badge-bg:rgba(79,70,229,.12);--nebula-badge-text:var(--nebula-primary)}
.nebula-theme-dark{--nebula-primary:#818cf8;--nebula-primary-dark:#6366f1;--nebula-bg:#0f172a;--nebula-surface:#1e293b;--nebula-text:#e2e8f0;--nebula-muted:#94a3b8;--nebula-border:#334155;--nebula-shadow:0 1px 2px rgba(0,0,0,.4),0 12px 32px -20px rgba(0,0,0,.8);--nebula-ring:0 0 0 3px rgba(129,140,248,.28);--nebula-hero-from:#4338ca;--nebula-hero-to:#6d28d9;--nebula-badge-bg:rgba(129,140,248,.16)}
.nebula-theme-light{--nebula-primary:#4f46e5;--nebula-primary-dark:#4338ca;--nebula-bg:#f5f6fa;--nebula-surface:#ffffff;--nebula-text:#1f2937;--nebula-muted:#6b7280;--nebula-border:#e5e7eb}
*{box-sizing:border-box}
html,body{margin:0;padding:0}
body{min-height:100vh;background:var(--nebula-bg);color:var(--nebula-text);font-family:system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif;font-size:15px;line-height:1.7;-webkit-font-smoothing:antialiased}
h1,h2,h3,h4,h5,h6{margin:0 0 12px;font-weight:700;line-height:1.3;letter-spacing:-.01em}
h1{font-size:32px}h2{font-size:26px}h3{font-size:21px}h4{font-size:18px}h5{font-size:16px}h6{font-size:14px;color:var(--nebula-muted)}
p{margin:0 0 12px}
a{color:var(--nebula-primary);text-decoration:none;transition:color .15s ease}
a:hover{text-decoration:underline}
small{color:var(--nebula-muted)}
ul,ol{margin:0 0 12px;padding-left:22px}
li{margin:4px 0}
hr{margin:20px 0;border:0;border-top:1px solid var(--nebula-border)}
img{max-width:100%;height:auto;border-radius:10px}
input,select,textarea{width:100%;padding:10px 12px;border:1px solid var(--nebula-border);border-radius:10px;background:var(--nebula-surface);color:var(--nebula-text);font:inherit;font-size:14px;transition:border-color .15s ease,box-shadow .15s ease}
input:focus,select:focus,textarea:focus{outline:none;border-color:var(--nebula-primary);box-shadow:var(--nebula-ring)}
.nebula-page{min-height:100vh;display:flex;flex-direction:column}
.nebula-header{flex:0 0 auto;padding:16px 0;border-bottom:1px solid var(--nebula-border)}
.nebula-footer{flex:0 0 auto;padding:20px 0;border-top:1px solid var(--nebula-border);color:var(--nebula-muted);font-size:13px}
.nebula-main{flex:1 1 auto;width:100%}
.nebula-container{width:100%;max-width:1080px;margin:0 auto;padding:32px 20px}
.nebula-section{margin:20px 0}
.nebula-nav{display:flex;flex-wrap:wrap;gap:8px 18px;align-items:center}
.nebula-nav a{color:inherit;font-weight:600;font-size:14px}
.nebula-nav a:hover{color:var(--nebula-primary);text-decoration:none}
.nebula-aside{flex:0 0 auto;width:240px}
.nebula-row{display:flex;flex-wrap:wrap;gap:12px;align-items:center}
.nebula-col{display:flex;flex-direction:column;gap:12px}
.nebula-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(240px,1fr));gap:16px}
.nebula-align-center{text-align:center;justify-content:center}
.nebula-align-center .nebula-lead{margin-left:auto;margin-right:auto}
.nebula-space-between{justify-content:space-between}
.nebula-col.nebula-align-center,.nebula-form.nebula-align-center,.nebula-page.nebula-align-center,.nebula-fullscreen.nebula-align-center{align-items:center}
.nebula-grid.nebula-align-center{grid-template-columns:repeat(auto-fit,minmax(240px,320px));justify-content:center;padding:0 24px;margin-top:32px}
@keyframes nebula-fade{from{opacity:0}to{opacity:1}}
@keyframes nebula-up{from{opacity:0;transform:translateY(18px)}to{opacity:1;transform:none}}
@keyframes nebula-zoom{from{opacity:0;transform:scale(.96)}to{opacity:1;transform:none}}
.nebula-animate{animation-duration:.65s;animation-timing-function:cubic-bezier(.2,.7,.2,1);animation-fill-mode:backwards}
.nebula-animate-fade{animation-name:nebula-fade}
.nebula-animate-up{animation-name:nebula-up}
.nebula-animate-zoom{animation-name:nebula-zoom}
@media (prefers-reduced-motion:reduce){.nebula-animate{animation:none}}
.nebula-card{padding:20px;border:1px solid var(--nebula-border);border-radius:var(--nebula-radius);background:var(--nebula-surface);box-shadow:var(--nebula-shadow)}
.nebula-card.nebula-flat{border:0;border-radius:0;box-shadow:none}
.nebula-form{display:flex;flex-direction:column;gap:14px;max-width:420px}
.nebula-fullscreen{width:100%;min-height:100vh;display:flex;flex-direction:column;padding:48px 20px}
.nebula-center{width:100%;min-height:100vh;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:16px;padding:48px 20px;text-align:center}
.nebula-center-card{width:100%;min-height:100vh;display:flex;align-items:center;justify-content:center;padding:32px 20px}
.nebula-center-card>*{width:100%;max-width:420px;padding:32px;border:1px solid var(--nebula-border);border-radius:var(--nebula-radius);background:var(--nebula-surface);box-shadow:var(--nebula-shadow)}
.nebula-btn{display:inline-flex;align-items:center;justify-content:center;gap:6px;padding:9px 18px;border:1px solid var(--nebula-border);border-radius:10px;background:var(--nebula-surface);color:var(--nebula-text);font-size:14px;font-weight:600;line-height:1.4;text-decoration:none;cursor:pointer;transition:transform .15s ease,box-shadow .15s ease,background .15s ease,border-color .15s ease}
.nebula-btn:hover{transform:translateY(-1px);box-shadow:var(--nebula-shadow);text-decoration:none}
.nebula-btn:active{transform:translateY(0)}
.nebula-btn:focus-visible{outline:none;box-shadow:var(--nebula-ring)}
.nebula-btn-primary{background:var(--nebula-primary);border-color:var(--nebula-primary);color:#fff}
.nebula-btn-primary:hover{background:var(--nebula-primary-dark);border-color:var(--nebula-primary-dark)}
.nebula-btn-secondary{background:var(--nebula-muted);border-color:var(--nebula-muted);color:#fff}
.nebula-btn-success{background:#10b981;border-color:#10b981;color:#fff}
.nebula-btn-warning{background:#f59e0b;border-color:#f59e0b;color:#fff}
.nebula-btn-danger{background:#ef4444;border-color:#ef4444;color:#fff}
.nebula-btn-ghost{background:transparent;border-color:var(--nebula-border);color:inherit}
.nebula-brand{font-size:17px;font-weight:800;letter-spacing:-.02em;margin:0}
.nebula-hero{background:linear-gradient(135deg,var(--nebula-hero-from),var(--nebula-hero-to));border:0;border-radius:18px;padding:44px 36px;box-shadow:var(--nebula-shadow);color:#fff}
.nebula-hero h1,.nebula-hero h2,.nebula-hero h3,.nebula-hero h4,.nebula-hero h5,.nebula-hero h6{color:#fff}
.nebula-hero h1{font-size:34px;margin:0 0 12px}
.nebula-hero .nebula-badge{background:rgba(255,255,255,.18);color:#fff}
.nebula-hero .nebula-lead{color:rgba(255,255,255,.88)}
.nebula-hero .nebula-btn-primary{background:#fff;border-color:#fff;color:var(--nebula-hero-from)}
.nebula-hero .nebula-btn-primary:hover{background:rgba(255,255,255,.88);border-color:rgba(255,255,255,.88)}
.nebula-hero .nebula-btn-ghost{border-color:rgba(255,255,255,.55);color:#fff}
.nebula-card>.nebula-btn{margin:6px 10px 0 0}
.nebula-badge{display:inline-block;padding:4px 12px;border-radius:999px;background:var(--nebula-badge-bg);color:var(--nebula-badge-text);font-size:13px;font-weight:600;margin:0 0 16px}
.nebula-lead{max-width:620px;font-size:17px;color:var(--nebula-muted);margin:0 0 18px}
.nebula-icon{font-size:24px;line-height:1;margin:0 0 8px}
.nebula-muted{color:var(--nebula-muted);font-size:14px;margin:0}
.nebula-hover{transition:transform .18s ease,box-shadow .18s ease}
.nebula-hover:hover{transform:translateY(-4px);box-shadow:var(--nebula-shadow)}
.nebula-actions{display:flex;flex-wrap:wrap;align-items:center;gap:10px;margin:6px 0 0}
@media (max-width:640px){.nebula-container{padding:20px 16px}.nebula-aside{width:100%}.nebula-row{flex-direction:column;align-items:stretch}.nebula-center,.nebula-fullscreen,.nebula-center-card{padding:32px 16px}.nebula-hero{padding:32px 20px}}
"##;

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[test]
    fn html_parse_path_returns_text_array() {
        let out =
            run("\n[f]main\nh:<ul><li>a</li><li>b</li></ul>\n$HTML解析 %h% html body ul li$\n");
        assert_eq!(out, "[\"a\",\"b\"]", "got {:?}", out);
    }

    #[test]
    fn html_text_returns_inner_text() {
        let out = run("\n[f]main\nh:<ul><li>a</li><li>b</li></ul>\n$HTML文本 %h%$\n");
        assert_eq!(out, "ab", "got {:?}", out);
    }

    #[test]
    fn markdown_to_html_basic() {
        let out = run("\n[f]main\n$MD转HTML **bold**$\n");
        assert_eq!(out, "<p><strong>bold</strong></p>\n", "got {:?}", out);
    }

    #[test]
    fn markdown_to_html_gfm_table() {
        let out = run("\n[f]main\nm:| a | b |~~| --- | --- |~~| 1 | 2 |\nm:$替换 %m% ~~ \"\\n\"$\n$MD转HTML %m%$\n");
        assert!(out.contains("<table>"), "got {:?}", out);
        assert!(out.contains("<td>1</td>"), "got {:?}", out);
        assert!(!out.contains("| --- |"), "got {:?}", out);
    }

    #[test]
    fn html_encode_matches_native_golden() {
        let esc = |s: &str| run(&format!("\n[f]main\nh:{}\n$HTML编码 %h%$\n", s));
        assert_eq!(esc("a&b<c>d\"e'f"), "a&amp;b&lt;c&gt;d&#34;e&#39;f");
        assert_eq!(esc("纯文本"), "纯文本");
    }

    #[test]
    fn delay_millis() {
        let out = run("\n[f]main\n$延迟 1$\nok\n");
        assert_eq!(out, "ok", "got {:?}", out);
    }

    #[test]
    fn capture_and_intercept_output_do_not_error() {
        let out = run("\n[f]main\n$捕获输出$\n$拦截输出$\nok\n");
        assert_eq!(out, "ok", "got {:?}", out);
    }

    #[test]
    fn layout_takes_exactly_one_arg() {
        // 未加引号的多类名会被切成两个参数，必须报错而不是静默丢掉后一个。
        let out = run("\n[f]main\nH:$创建窗口$\n$H.创建布局 a b$\n$H.获取 片段$\n");
        assert!(out.contains("只接受一个参数"), "got {:?}", out);

        // 引号包住算一个参数，两个类名都要保留。
        let out = run("\n[f]main\nH:$创建窗口$\n$H.创建布局 \"nebula-card 主视觉\"$\n$H.获取 片段$\n");
        assert!(out.contains("class=\"nebula-card nebula-hero\""), "got {:?}", out);
    }

    #[test]
    fn window_button_binding_injects_bridge() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置按钮 登录 - 主要 靠右 %函数@登录%$\n$H.获取 片段$\n\n[函数]登录\nok\n",
        );
        assert!(out.contains("<button"), "{out}");
        assert!(out.contains("data-nb-window=\""), "{out}");
        assert!(out.contains("data-nb-action=\""), "{out}");
        assert!(out.contains("/__nebula_ui"), "{out}");
        assert!(!out.contains("onclick="), "{out}");
    }

    #[test]
    fn window_link_binding_injects_bridge() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置链接 文档 /docs 外部 %函数@打开文档%$\n$H.获取 片段$\n\n[函数]打开文档\nok\n",
        );
        assert!(out.contains("href=\"/docs\""), "{out}");
        assert!(out.contains("data-nb-action=\""), "{out}");
    }

    #[test]
    fn window_bridge_executes_bound_function() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置按钮 登录 - 主要 靠右 %函数@登录%$\n$H.获取 片段$\n\n[函数]登录\n你好 %值%\n",
        );
        let pick = |name: &str| -> String {
            let marker = format!("{name}=\"");
            let start = out.find(&marker).unwrap_or_else(|| panic!("缺少 {name}：{out}")) + marker.len();
            let end = out[start..].find('"').unwrap();
            out[start..start + end].to_string()
        };
        let window = pick("data-nb-window");
        let action = pick("data-nb-action");
        let reply = super::ui_action_dispatch(&format!(
            r#"{{"w":"{window}","a":{action},"c":"登录","v":{{"用户名":"张三"}}}}"#
        ));
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(
            reply["output"].as_str().unwrap_or("").contains("张三"),
            "{reply}"
        );
    }

    #[test]
    fn window_binding_rejects_plain_name() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置按钮 登录 - 主要 靠右 登录$\n$H.获取 片段$\n",
        );
        assert!(out.contains("绑定函数需要函数值"), "{out}");
    }

    #[test]
    fn html_unescape_full_entities() {
        let unesc = |s: &str| run(&format!("\n[f]main\nh:{}\n$HTML解码 %h%$\n", s));
        assert_eq!(
            unesc("&copy; &euro; &hellip; &NotEqualTilde;"),
            "\u{00A9} \u{20AC} \u{2026} \u{2242}\u{0338}"
        );
        assert_eq!(unesc("&amp &nbsp &copy"), "& \u{00A0} \u{00A9}");
        assert_eq!(
            unesc("&#225; &#xE1; &#x80; &#0;"),
            "\u{00E1} \u{00E1} \u{20AC} \u{FFFD}"
        );
        assert_eq!(unesc("&notin;"), "\u{2209}");
        assert_eq!(unesc("&notin"), "\u{00AC}in");
        assert_eq!(unesc("&zzz;"), "&zzz;");
    }
}
