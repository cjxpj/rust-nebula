//! 邮件操作：SMTP 发信 + IMAP 收信监听。
//!
//! ```text
//! 收:$创建邮件 <链接> <端口> <账号> <密码> [昵称]$
//! $收.发送 <收件人> <标题> <内容>$
//! $收.发送HTML <收件人> <标题> <HTML内容>$
//! $收.设置接收服务器 <链接> <端口>$
//! $收.接收 [数量] [文件夹]$
//! $收.监听 <回调函数值> [间隔秒] [文件夹]$
//! $收.停止监听$
//! ```
//!
//! * 发信走 SMTP：465 隐式 TLS，其他端口在服务器支持时升级 STARTTLS。
//! * 收信走 IMAP：993 隐式 TLS，其他端口在服务器支持时升级 STARTTLS。
//! * `监听` 只在后台轮询**启动之后**的新邮件，每封邮件执行一次回调函数值；
//!   回调第一个参数与 `%邮件%` / `%邮件数据%` 都是邮件 JSON，断线会自动重连。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{err, reg};
use crate::security::capability::ScopeSnapshot;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::exec::interp::call_func_value;
use crate::runtime::core::model::{BuildValue, DicClass, FuncBox, NasFunc};
use crate::runtime::core::value::{DicVal, Val, Value};

pub fn register() {
    reg("创建邮件", 5, false, email_create);
}

#[derive(Clone)]
struct EmailConfig {
    /// 发信服务器（SMTP），形如 `smtp.qq.com:587`。
    addr: String,
    /// 收信服务器（IMAP），缺省沿用 `addr`。
    recv_addr: String,
    from: String,
    password: String,
    nickname: String,
}

struct EmailState {
    cfg: EmailConfig,
    listen_stop: Option<Arc<AtomicBool>>,
}

impl Drop for EmailState {
    fn drop(&mut self) {
        // 对象被丢弃时停掉仍在运行的收信监听线程。
        if let Some(stop) = self.listen_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
    }
}

fn email_create(d: &mut DicInputs) -> crate::Result<Value> {
    let addr = format!("{}:{}", d.inputs.string(1), d.inputs.string(2));
    let cfg = EmailConfig {
        recv_addr: addr.clone(),
        addr,
        from: d.inputs.string(3),
        password: d.inputs.string(4),
        nickname: d.inputs.string(5),
    };
    Ok(Value::Class(build_email_class(Arc::new(Mutex::new(
        EmailState {
            cfg,
            listen_stop: None,
        },
    )))))
}

fn method(f: impl Fn(&mut DicInputs) -> crate::Result<Value> + Send + Sync + 'static) -> NasFunc {
    Arc::new(f)
}

fn build_email_class(state: Arc<Mutex<EmailState>>) -> Arc<DicClass> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    {
        let c = state.clone();
        m.insert(
            "设置昵称".into(),
            method(move |d| {
                c.lock().unwrap().cfg.nickname = d.inputs.string(1);
                Ok(Value::Bool(true))
            }),
        );
    }
    {
        let c = state.clone();
        m.insert(
            "发送".into(),
            method(move |d| {
                let cfg = c.lock().unwrap().cfg.clone();
                let to = d.inputs.string(1);
                let subject = d.inputs.string(2);
                let body = d.inputs.string(3);
                do_send_mail(&cfg, &to, &subject, &body, false)?;
                Ok(Value::Bool(true))
            }),
        );
    }
    {
        let c = state.clone();
        m.insert(
            "发送HTML".into(),
            method(move |d| {
                let cfg = c.lock().unwrap().cfg.clone();
                let to = d.inputs.string(1);
                let subject = d.inputs.string(2);
                let body = d.inputs.string(3);
                do_send_mail(&cfg, &to, &subject, &body, true)?;
                Ok(Value::Bool(true))
            }),
        );
    }
    {
        let c = state.clone();
        m.insert(
            "设置接收服务器".into(),
            method(move |d| {
                let host = d.inputs.string(1).trim().to_string();
                let port = d.inputs.string(2).trim().to_string();
                if host.is_empty() || port.is_empty() {
                    return Err(err("设置接收服务器：需要 <链接> <端口>"));
                }
                c.lock().unwrap().cfg.recv_addr = format!("{}:{}", host, port);
                Ok(Value::Bool(true))
            }),
        );
    }
    {
        let c = state.clone();
        m.insert(
            "接收".into(),
            method(move |d| {
                let count = d
                    .inputs
                    .int_checked_opt(1, i64::MIN, i64::MAX)
                    .map_err(err)?
                    .unwrap_or(0);
                let count = if count <= 0 {
                    10
                } else {
                    count.min(500) as usize
                };
                let folder = folder_arg(&d.inputs.string(2));
                let cfg = c.lock().unwrap().cfg.clone();
                Ok(Value::Str(imap_receive(&cfg, count, &folder)?))
            }),
        );
    }
    {
        let c = state.clone();
        m.insert(
            "监听".into(),
            method(move |d| {
                let Value::Func(func) = d.inputs.get_cloned(1) else {
                    return Err(err("监听：第 1 个参数需要函数值（%函数@新邮件%）"));
                };
                let interval = d
                    .inputs
                    .int_checked_opt(2, i64::MIN, i64::MAX)
                    .map_err(err)?
                    .unwrap_or(0);
                let interval = if interval <= 0 { 30 } else { interval as u64 };
                let folder = folder_arg(&d.inputs.string(3));
                let cfg = c.lock().unwrap().cfg.clone();
                let dic = Arc::new(d.dic.detached());
                let scope = DicVal {
                    scope: d.v.scope.clone_deep(),
                };
                let cap = ScopeSnapshot::capture();
                let stop = Arc::new(AtomicBool::new(false));
                {
                    let mut g = c.lock().unwrap();
                    if let Some(old) = g.listen_stop.replace(stop.clone()) {
                        old.store(true, Ordering::SeqCst);
                    }
                }
                let thread_stop = stop.clone();
                std::thread::Builder::new()
                    .name("nebula-mail-listen".to_string())
                    .spawn(move || {
                        listen_loop(cfg, folder, interval, func, dic, scope, cap, thread_stop)
                    })
                    .map_err(|e| err(format!("监听：启动监听线程失败：{}", e)))?;
                Ok(Value::Bool(true))
            }),
        );
    }
    {
        let c = state.clone();
        m.insert(
            "停止监听".into(),
            method(move |_d| {
                if let Some(stop) = c.lock().unwrap().listen_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                Ok(Value::Bool(true))
            }),
        );
    }
    Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    })
}

fn folder_arg(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        "INBOX".to_string()
    } else {
        raw.to_string()
    }
}

/// 后台监听：连上 IMAP 后先以当前 UIDNEXT 为基线，之后轮询新邮件并执行回调。
#[allow(clippy::too_many_arguments)]
fn listen_loop(
    cfg: EmailConfig,
    folder: String,
    interval_secs: u64,
    callback: Arc<FuncBox>,
    dic: Arc<BuildValue>,
    scope: DicVal,
    cap: ScopeSnapshot,
    stop: Arc<AtomicBool>,
) {
    let mut last_uid = 0u32;
    let mut uid_validity: Option<u32> = None;
    let mut client: Option<ImapClient> = None;
    while !stop.load(Ordering::SeqCst) {
        if client.is_none() {
            match ImapClient::connect(&cfg.recv_addr, &cfg.from, &cfg.password) {
                Ok(c) => client = Some(c),
                Err(e) => eprintln!("[邮件监听] 连接失败：{}", e),
            }
        }
        if let Some(c) = client.as_mut() {
            match c.select(&folder) {
                Ok(info) => {
                    if uid_validity != Some(info.uid_validity) {
                        uid_validity = Some(info.uid_validity);
                        last_uid = info.uid_next.saturating_sub(1);
                    }
                    if info.uid_next > last_uid.saturating_add(1) {
                        match c.search_uids(&format!("UID {}:*", last_uid.saturating_add(1))) {
                            Ok(uids) => {
                                for uid in uids {
                                    if uid <= last_uid {
                                        continue;
                                    }
                                    match c.fetch_uid(uid) {
                                        Ok(msg) => {
                                            last_uid = uid;
                                            let json =
                                                serde_json::to_string(&msg).unwrap_or_default();
                                            run_callback(&callback, &dic, &scope, &cap, &json);
                                        }
                                        Err(e) => {
                                            eprintln!("[邮件监听] 收取邮件失败：{}", e);
                                            client = None;
                                            break;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                eprintln!("[邮件监听] 查找新邮件失败：{}", e);
                                client = None;
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[邮件监听] 选择文件夹失败：{}", e);
                    client = None;
                }
            }
        }
        let mut slept = 0u64;
        while slept < interval_secs.saturating_mul(1000) && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
            slept += 200;
        }
    }
    if let Some(mut c) = client {
        let _ = c.logout();
    }
}

fn run_callback(
    func: &Arc<FuncBox>,
    dic: &Arc<BuildValue>,
    scope: &DicVal,
    cap: &ScopeSnapshot,
    json: &str,
) {
    scope.root().set("邮件", Value::Str(json.to_string()));
    scope.root().set("邮件数据", Value::Str(json.to_string()));
    let _cap = cap.enter();
    match crate::runtime::exec::interp::enter_call_depth() {
        Ok(_guard) => {
            if let Err(e) = call_func_value(dic, scope, func, vec![Value::Str(json.to_string())]) {
                eprintln!("[邮件监听] 回调执行失败：{}", e);
            }
        }
        Err(e) => eprintln!("[邮件监听] 回调执行失败：{}", e),
    }
}

/// 同步拉取最近 count 封邮件，返回 JSON 数组（按 UID 升序）。
fn imap_receive(cfg: &EmailConfig, count: usize, folder: &str) -> crate::Result<String> {
    let mut client = ImapClient::connect(&cfg.recv_addr, &cfg.from, &cfg.password)?;
    client.select(folder)?;
    let mut uids = client.search_uids("ALL")?;
    uids.sort_unstable();
    let start = uids.len().saturating_sub(count.max(1));
    let mut msgs = Vec::new();
    for uid in &uids[start..] {
        msgs.push(client.fetch_uid(*uid)?);
    }
    let _ = client.logout();
    serde_json::to_string(&msgs).map_err(|e| err(format!("接收邮件失败：{}", e)))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
type TlsStream = native_tls::TlsStream<std::net::TcpStream>;
#[cfg(any(target_os = "linux", target_os = "android"))]
type TlsStream = rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>;

enum MailStream {
    Plain(std::net::TcpStream),
    Tls(Box<TlsStream>),
}

impl Read for MailStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            MailStream::Plain(s) => s.read(buf),
            MailStream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for MailStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            MailStream::Plain(s) => s.write(buf),
            MailStream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            MailStream::Plain(s) => s.flush(),
            MailStream::Tls(s) => s.flush(),
        }
    }
}

/// 拆分 host:port（兼容 [ipv6]:port），用于 TLS 证书域名校验。
fn split_host_port(addr: &str) -> crate::Result<(String, u16)> {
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

/// 与邮件服务器建立 TLS 连接（STARTTLS / 隐式 TLS 共用）。
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn tls_connect(host: &str, tcp: std::net::TcpStream, action: &str) -> crate::Result<TlsStream> {
    let connector =
        native_tls::TlsConnector::new().map_err(|e| err(format!("{}: {}", action, e)))?;
    connector
        .connect(host, tcp)
        .map_err(|e| err(format!("{}: {}", action, e)))
}

/// Linux / Android：用 rustls + 内嵌 webpki 根证书建立 TLS 连接。
#[cfg(any(target_os = "linux", target_os = "android"))]
fn tls_connect(host: &str, tcp: std::net::TcpStream, action: &str) -> crate::Result<TlsStream> {
    use rustls::pki_types::ServerName;

    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name =
        ServerName::try_from(host.to_string()).map_err(|e| err(format!("{}: {}", action, e)))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), server_name)
        .map_err(|e| err(format!("{}: {}", action, e)))?;
    Ok(rustls::StreamOwned::new(conn, tcp))
}

fn do_send_mail(
    cfg: &EmailConfig,
    to: &str,
    subject: &str,
    body: &str,
    is_html: bool,
) -> crate::Result<()> {
    let (host, port) = split_host_port(&cfg.addr)?;
    let tcp =
        std::net::TcpStream::connect(&cfg.addr).map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(20)));

    let mut reader = if port == 465 {
        BufReader::new(MailStream::Tls(Box::new(tls_connect(
            &host,
            tcp,
            "发送邮件失败",
        )?)))
    } else {
        BufReader::new(MailStream::Plain(tcp))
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

    if supports_starttls && matches!(reader.get_ref(), MailStream::Plain(_)) {
        send_cmd(reader.get_mut(), "STARTTLS\r\n")?;
        let (code, text) = read_smtp_response(&mut reader)?;
        if code != 220 {
            return Err(err(format!("发送邮件失败: {}", text.trim())));
        }
        let tcp = match reader.into_inner() {
            MailStream::Plain(s) => s,
            MailStream::Tls(_) => unreachable!("明文分支不会得到 TLS 连接"),
        };
        reader = BufReader::new(MailStream::Tls(Box::new(tls_connect(
            &host,
            tcp,
            "发送邮件失败",
        )?)));
        send_cmd(reader.get_mut(), "EHLO localhost\r\n")?;
        let (code, text) = read_smtp_response(&mut reader)?;
        if code != 250 {
            return Err(err(format!("发送邮件失败: {}", text.trim())));
        }
    }

    if !cfg.from.is_empty() {
        let token =
            crate::base::util::base64_encode(format!("\0{}\0{}", cfg.from, cfg.password).as_bytes());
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

fn send_cmd<W: Write>(w: &mut W, cmd: &str) -> crate::Result<()> {
    w.write_all(cmd.as_bytes())
        .map_err(|e| err(format!("发送邮件失败: {}", e)))?;
    w.flush().map_err(|e| err(format!("发送邮件失败: {}", e)))
}

fn read_smtp_response(reader: &mut impl BufRead) -> crate::Result<(u16, String)> {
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
    format!("=?UTF-8?B?{}?=", crate::base::util::base64_encode(s.as_bytes()))
}

// ---------------------------------------------------------------------------
// IMAP 收信
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ImapReply {
    status: String,
    lines: Vec<String>,
    literals: Vec<Vec<u8>>,
}

struct MailboxInfo {
    uid_validity: u32,
    uid_next: u32,
}

struct ImapClient {
    reader: BufReader<MailStream>,
    tag: u32,
}

impl ImapClient {
    fn connect(addr: &str, user: &str, password: &str) -> crate::Result<ImapClient> {
        let (host, port) = split_host_port(addr)?;
        let tcp =
            std::net::TcpStream::connect(addr).map_err(|e| err(format!("监听邮件失败：{}", e)))?;
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(20)));

        let implicit_tls = port == 993;
        let stream = if implicit_tls {
            MailStream::Tls(Box::new(tls_connect(&host, tcp, "监听邮件失败")?))
        } else {
            MailStream::Plain(tcp)
        };
        let mut client = ImapClient {
            reader: BufReader::new(stream),
            tag: 0,
        };

        let greeting = client.read_line()?;
        let upper = greeting.to_ascii_uppercase();
        let preauth = upper.contains("* PREAUTH");
        if !preauth && !upper.contains("* OK") {
            return Err(err(format!("监听邮件失败：{}", greeting.trim())));
        }

        let mut caps = client.capabilities()?;
        if !implicit_tls && caps.contains("STARTTLS") {
            let reply = client.command("STARTTLS")?;
            if reply.status != "OK" {
                return Err(err(format!("监听邮件失败：{}", reply_lines(&reply).trim())));
            }
            let tcp = match client.reader.into_inner() {
                MailStream::Plain(s) => s,
                MailStream::Tls(_) => unreachable!("明文分支不会得到 TLS 连接"),
            };
            client.reader = BufReader::new(MailStream::Tls(Box::new(tls_connect(
                &host,
                tcp,
                "监听邮件失败",
            )?)));
            caps = client.capabilities()?;
        }

        if !preauth {
            let reply = client.command(&format!(
                "LOGIN {} {}",
                quote_string(user),
                quote_string(password)
            ))?;
            if reply.status != "OK" {
                if caps.contains("AUTH=PLAIN") {
                    client.auth_plain(user, password)?;
                } else {
                    return Err(err(format!("登录邮箱失败：{}", reply_lines(&reply).trim())));
                }
            }
        }
        Ok(client)
    }

    fn capabilities(&mut self) -> crate::Result<String> {
        let reply = self.command("CAPABILITY")?;
        Ok(reply
            .lines
            .iter()
            .map(|l| l.trim().to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn auth_plain(&mut self, user: &str, password: &str) -> crate::Result<()> {
        let token = crate::base::util::base64_encode(format!("\0{}\0{}", user, password).as_bytes());
        self.tag += 1;
        let tag = format!("N{:04}", self.tag);
        self.send_line(&format!("{} AUTHENTICATE PLAIN", tag))?;
        let line = self.read_line()?;
        if !line.trim_end().starts_with('+') {
            return Err(err(format!("登录邮箱失败：{}", line.trim())));
        }
        self.send_line(&token)?;
        let reply = self.read_reply_until_tag(&tag)?;
        if reply.status != "OK" {
            return Err(err(format!("登录邮箱失败：{}", reply_lines(&reply).trim())));
        }
        Ok(())
    }

    fn command(&mut self, cmd: &str) -> crate::Result<ImapReply> {
        self.tag += 1;
        let tag = format!("N{:04}", self.tag);
        self.send_line(&format!("{} {}", tag, cmd))?;
        self.read_reply_until_tag(&tag)
    }

    fn send_line(&mut self, text: &str) -> crate::Result<()> {
        self.reader
            .get_mut()
            .write_all(format!("{}\r\n", text).as_bytes())
            .map_err(|e| err(format!("监听邮件失败：{}", e)))?;
        self.reader
            .get_mut()
            .flush()
            .map_err(|e| err(format!("监听邮件失败：{}", e)))
    }

    fn read_line(&mut self) -> crate::Result<String> {
        let mut buf = Vec::new();
        let n = self
            .reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| err(format!("监听邮件失败：{}", e)))?;
        if n == 0 {
            return Err(err("监听邮件失败：连接已关闭"));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn read_reply_until_tag(&mut self, tag: &str) -> crate::Result<ImapReply> {
        let prefix = format!("{} ", tag);
        let mut reply = ImapReply::default();
        loop {
            let line = self.read_line()?;
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if let Some(rest) = trimmed.strip_prefix(&prefix) {
                reply.status = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                reply.lines.push(line);
                return Ok(reply);
            }
            if let Some(size) = trailing_literal_size(&line) {
                reply.lines.push(line);
                let mut literal = vec![0u8; size];
                self.reader
                    .read_exact(&mut literal)
                    .map_err(|e| err(format!("监听邮件失败：{}", e)))?;
                reply.literals.push(literal);
            } else {
                reply.lines.push(line);
            }
        }
    }

    fn select(&mut self, folder: &str) -> crate::Result<MailboxInfo> {
        let reply = self.command(&format!("SELECT {}", quote_string(folder)))?;
        if reply.status != "OK" {
            return Err(err(format!(
                "选择邮件文件夹失败：{}",
                reply_lines(&reply).trim()
            )));
        }
        let mut info = MailboxInfo {
            uid_validity: 0,
            uid_next: 0,
        };
        for line in &reply.lines {
            let upper = line.to_ascii_uppercase();
            if let Some(v) = bracket_number(&upper, "[UIDVALIDITY ") {
                info.uid_validity = v;
            }
            if let Some(v) = bracket_number(&upper, "[UIDNEXT ") {
                info.uid_next = v;
            }
        }
        if info.uid_next == 0 {
            let uids = self.search_uids("ALL")?;
            info.uid_next = uids.last().copied().unwrap_or(0).saturating_add(1);
        }
        Ok(info)
    }

    fn search_uids(&mut self, query: &str) -> crate::Result<Vec<u32>> {
        let reply = self.command(&format!("UID SEARCH {}", query))?;
        if reply.status != "OK" {
            return Err(err(format!("查找邮件失败：{}", reply_lines(&reply).trim())));
        }
        let mut uids = Vec::new();
        for line in &reply.lines {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("* SEARCH") {
                for tok in rest.split_whitespace() {
                    if let Ok(n) = tok.parse::<u32>() {
                        uids.push(n);
                    }
                }
            }
        }
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    fn fetch_uid(&mut self, uid: u32) -> crate::Result<MailMessage> {
        let reply = self.command(&format!("UID FETCH {} (UID BODY.PEEK[])", uid))?;
        if reply.status != "OK" {
            return Err(err(format!("收取邮件失败：{}", reply_lines(&reply).trim())));
        }
        let raw = reply
            .literals
            .into_iter()
            .next()
            .ok_or_else(|| err("收取邮件失败：服务器未返回邮件内容"))?;
        Ok(parse_mail(uid, &raw))
    }

    fn logout(&mut self) -> crate::Result<()> {
        let _ = self.command("LOGOUT");
        Ok(())
    }
}

fn reply_lines(reply: &ImapReply) -> String {
    reply
        .lines
        .iter()
        .rev()
        .find(|l| l.trim_start().starts_with('*'))
        .or_else(|| reply.lines.last())
        .map(|l| l.trim().to_string())
        .unwrap_or_default()
}

fn quote_string(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\r', "")
            .replace('\n', "")
    )
}

/// 行尾是否为 IMAP 字面量标记 `{N}` / `{N+}`。
fn trailing_literal_size(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let body = trimmed.strip_suffix('}')?;
    let start = body.rfind('{')?;
    let inner = body[start + 1..].trim_end_matches('+');
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    inner.parse().ok()
}

fn bracket_number(upper: &str, key: &str) -> Option<u32> {
    let start = upper.find(key)? + key.len();
    let digits: String = upper[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

// ---------------------------------------------------------------------------
// 邮件内容解析
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
struct MailMessage {
    #[serde(rename = "UID")]
    uid: u32,
    #[serde(rename = "发件人")]
    from_name: String,
    #[serde(rename = "发件地址")]
    from_addr: String,
    #[serde(rename = "收件人")]
    to: String,
    #[serde(rename = "抄送")]
    cc: String,
    #[serde(rename = "主题")]
    subject: String,
    #[serde(rename = "时间")]
    date: String,
    #[serde(rename = "正文")]
    text: String,
    #[serde(rename = "HTML")]
    html: String,
}

fn parse_mail(uid: u32, raw: &[u8]) -> MailMessage {
    let (headers, body) = split_headers(raw);
    let get = |name: &str| header_value(&headers, name);
    let (from_name, from_addr) = split_address(&decode_mime_header(get("from")));
    let mut text = String::new();
    let mut html = String::new();
    collect_body(&headers, body, &mut text, &mut html, 0);
    if text.trim().is_empty() && !html.trim().is_empty() {
        #[cfg(feature = "html")]
        if let Ok(dom) = crate::builtins::ext::parse_html(&html) {
            text = crate::builtins::ext::inner_text(&dom.document)
                .trim()
                .to_string();
        }
        // 未启用 html 解析时退化为去标签 + 实体解码，保证纯 HTML 邮件仍有可读正文。
        #[cfg(not(feature = "html"))]
        {
            let mut plain = String::new();
            let mut in_tag = false;
            for ch in html.chars() {
                match ch {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    _ if !in_tag => plain.push(ch),
                    _ => {}
                }
            }
            text = crate::builtins::ext::html_unescape(&plain).trim().to_string();
        }
    }
    MailMessage {
        uid,
        from_name,
        from_addr,
        to: decode_mime_header(get("to")),
        cc: decode_mime_header(get("cc")),
        subject: decode_mime_header(get("subject")),
        date: get("date").to_string(),
        text,
        html,
    }
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

fn split_headers(raw: &[u8]) -> (Vec<(String, String)>, &[u8]) {
    let (end, skip) = if let Some(i) = find_bytes(raw, b"\r\n\r\n") {
        (i, 4)
    } else if let Some(i) = find_bytes(raw, b"\n\n") {
        (i, 2)
    } else {
        (raw.len(), 0)
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in head.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if (line.starts_with(' ') || line.starts_with('\t')) && !headers.is_empty() {
            let last = headers.last_mut().unwrap();
            last.1.push(' ');
            last.1.push_str(line.trim());
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let body_start = (end + skip).min(raw.len());
    (headers, &raw[body_start..])
}

struct ContentType {
    mime: String,
    charset: Option<String>,
    boundary: Option<String>,
}

fn parse_content_type(raw: &str) -> ContentType {
    let mut ct = ContentType {
        mime: "text/plain".to_string(),
        charset: None,
        boundary: None,
    };
    let mut parts = raw.split(';');
    if let Some(mime) = parts.next() {
        let mime = mime.trim();
        if !mime.is_empty() {
            ct.mime = mime.to_ascii_lowercase();
        }
    }
    for part in parts {
        if let Some((k, v)) = part.split_once('=') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().trim_matches('"').to_string();
            match k.as_str() {
                "charset" => ct.charset = Some(v),
                "boundary" => ct.boundary = Some(v),
                _ => {}
            }
        }
    }
    ct
}

fn collect_body(
    headers: &[(String, String)],
    body: &[u8],
    text: &mut String,
    html: &mut String,
    depth: usize,
) {
    if depth > 8 || body.is_empty() {
        return;
    }
    let ct = parse_content_type(header_value(headers, "content-type"));
    if ct.mime.starts_with("multipart/") {
        if let Some(boundary) = ct.boundary.as_deref() {
            for part in split_multipart(body, boundary) {
                let (h, pbody) = split_headers(&part);
                collect_body(&h, pbody, text, html, depth + 1);
            }
        }
        return;
    }
    if ct.mime == "message/rfc822" {
        let (h, pbody) = split_headers(body);
        collect_body(&h, pbody, text, html, depth + 1);
        return;
    }
    if !ct.mime.starts_with("text/") {
        return;
    }
    let decoded = decode_transfer(body, header_value(headers, "content-transfer-encoding"));
    let content = decode_charset(&decoded, ct.charset.as_deref());
    if ct.mime == "text/html" {
        if html.is_empty() {
            *html = content;
        }
    } else if text.is_empty() {
        *text = content;
    }
}

fn split_multipart(body: &[u8], boundary: &str) -> Vec<Vec<u8>> {
    let marker = format!("--{}", boundary);
    let marker = marker.as_bytes();
    let mut parts = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_bytes(&body[pos..], marker) {
        let after = pos + rel + marker.len();
        if body[after..].starts_with(b"--") {
            break;
        }
        let mut start = after;
        if body[start..].starts_with(b"\r\n") {
            start += 2;
        } else if body[start..].starts_with(b"\n") {
            start += 1;
        }
        let next = match find_bytes(&body[start..], marker) {
            Some(i) => start + i,
            None => break,
        };
        let mut end = next;
        if end >= start + 2 && &body[end - 2..end] == b"\r\n" {
            end -= 2;
        } else if end >= start + 1 && body[end - 1] == b'\n' {
            end -= 1;
        }
        parts.push(body[start..end].to_vec());
        pos = next;
    }
    parts
}

fn decode_transfer(body: &[u8], encoding: &str) -> Vec<u8> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => {
            let filtered: String = String::from_utf8_lossy(body)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            crate::base::util::base64_decode(&filtered).unwrap_or_else(|| body.to_vec())
        }
        "quoted-printable" => decode_quoted_printable(body, false),
        _ => body.to_vec(),
    }
}

fn decode_quoted_printable(data: &[u8], header: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if header && b == b'_' {
            out.push(b' ');
            i += 1;
            continue;
        }
        if b == b'=' {
            if i + 1 < data.len() && (data[i + 1] == b'\r' || data[i + 1] == b'\n') {
                i += 1;
                if i < data.len() && data[i] == b'\r' {
                    i += 1;
                }
                if i < data.len() && data[i] == b'\n' {
                    i += 1;
                }
                continue;
            }
            if i + 2 < data.len() {
                if let (Some(hi), Some(lo)) = (hex_value(data[i + 1]), hex_value(data[i + 2])) {
                    out.push(hi * 16 + lo);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b);
        i += 1;
    }
    out
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_charset(data: &[u8], charset: Option<&str>) -> String {
    let label = charset.unwrap_or("utf-8").trim();
    if label.is_empty()
        || label.eq_ignore_ascii_case("utf-8")
        || label.eq_ignore_ascii_case("us-ascii")
    {
        return String::from_utf8_lossy(data).into_owned();
    }
    if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
        let (s, _, _) = enc.decode(data);
        return s.into_owned();
    }
    String::from_utf8_lossy(data).into_owned()
}

fn decode_mime_header(value: &str) -> String {
    if !value.contains("=?") {
        return value.to_string();
    }
    let mut out = String::new();
    let mut rest = value;
    let mut previous_encoded = false;
    while let Some(start) = rest.find("=?") {
        let between = &rest[..start];
        if !(previous_encoded && between.trim().is_empty()) {
            out.push_str(between);
        }
        let after = &rest[start + 2..];
        let Some(q1) = after.find('?') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let charset = &after[..q1];
        let after2 = &after[q1 + 1..];
        let Some(q2) = after2.find('?') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let encoding = &after2[..q2];
        let after3 = &after2[q2 + 1..];
        let Some(end) = after3.find("?=") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let data = &after3[..end];
        let decoded = match encoding.to_ascii_uppercase().as_str() {
            "B" => crate::base::util::base64_decode(data)
                .map(|b| decode_charset(&b, Some(charset)))
                .unwrap_or_default(),
            "Q" => decode_charset(
                &decode_quoted_printable(data.as_bytes(), true),
                Some(charset),
            ),
            _ => format!("=?{}?{}?{}?=", charset, encoding, data),
        };
        out.push_str(&decoded);
        rest = &after3[end + 2..];
        previous_encoded = true;
    }
    out.push_str(rest);
    out
}

fn split_address(value: &str) -> (String, String) {
    let value = value.trim();
    if let (Some(l), Some(r)) = (value.rfind('<'), value.rfind('>')) {
        if r > l {
            let name = value[..l].trim().trim_matches('"').trim().to_string();
            let addr = value[l + 1..r].trim().to_string();
            if !addr.is_empty() {
                return (name, addr);
            }
        }
    }
    (String::new(), value.to_string())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_mail(headers: &str, body: &str) -> Vec<u8> {
        format!("{}\r\n{}", headers, body).into_bytes()
    }

    #[test]
    fn parse_mail_decodes_encoded_subject_and_text() {
        let subject = format!(
            "=?UTF-8?B?{}?=",
            crate::base::util::base64_encode("测试邮件".as_bytes())
        );
        let raw = raw_mail(
            &format!(
                "From: =?UTF-8?B?{}?= <a@example.com>\r\nSubject: {}\r\nContent-Type: text/plain; charset=utf-8\r\n",
                crate::base::util::base64_encode("张三".as_bytes()),
                subject
            ),
            "你好，世界",
        );
        let msg = parse_mail(7, &raw);
        assert_eq!(msg.uid, 7);
        assert_eq!(msg.subject, "测试邮件");
        assert_eq!(msg.from_name, "张三");
        assert_eq!(msg.from_addr, "a@example.com");
        assert_eq!(msg.text, "你好，世界");
    }

    #[test]
    fn parse_mail_extracts_multipart_plain_and_html() {
        let raw = raw_mail(
            "From: a@example.com\r\nSubject: hi\r\nContent-Type: multipart/alternative; boundary=\"B\"\r\n",
            "--B\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nhello=\r\n world\r\n--B\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<b>hello world</b>\r\n--B--\r\n",
        );
        let msg = parse_mail(1, &raw);
        assert_eq!(msg.text, "hello world");
        assert_eq!(msg.html, "<b>hello world</b>");
    }

    #[test]
    fn quoted_printable_handles_soft_breaks_and_hex() {
        assert_eq!(
            decode_quoted_printable(b"a=3Db=\r\n c", false),
            b"a=b c".to_vec()
        );
        assert_eq!(
            decode_quoted_printable(b"hello_world", true),
            b"hello world".to_vec()
        );
    }

    #[test]
    fn trailing_literal_size_parses_markers() {
        assert_eq!(
            trailing_literal_size("* 1 FETCH (UID 2 BODY[] {12}\r\n"),
            Some(12)
        );
        assert_eq!(trailing_literal_size("* 1 FETCH (UID 2)\r\n"), None);
    }
}
