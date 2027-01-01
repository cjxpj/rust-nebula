//! 通用套接字原语：阻塞 TCP / TLS 客户端与服务端监听，给词库实现二进制协议用。
//!
//! 客户端：`$创建TCP连接 主机 端口$` / `$创建TLS连接 主机 端口 SNI CA [校验模式]$` 返回套接字对象，
//! `$对象.升级TLS SNI CA [校验模式]$` 在已有 TCP 连接上原地握手（STARTTLS），
//! `$对象.写 字节$`、`$对象.读 最大字节 超时毫秒$`、`$对象.读满 字节数 超时毫秒$`、
//! `$对象.写行 文本$`（自动补 `\n`）、`$对象.读行 超时毫秒$`（读到 `\n` 为止，去掉行尾）、
//! `$对象.写变量 变量名$`（取该变量的文本并补 `\n`，写含逗号的 JSON 用它）、
//! `$对象.关闭$`、`$对象.已关闭$`。TLS 用调用方给的 CA 文件校验证书（ngrok 用私有根）。
//! `读` / `读满` / `读行` / `读JSON` 共用同一份残留缓冲，可在同一条连接上混用（二进制帧 + 行文本）。
//!
//! 服务端：`$创建TCP服务 地址$` 返回服务对象，`%服务.端口%` 取实际监听端口（地址写 `0`
//! 时由系统分配），`$服务.接受 超时毫秒$` 等到一个连接并返回同款套接字对象（超时返回空值），
//! `$服务.关闭$` 结束监听并打断正在等待的 `接受`。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::base::error::EngineError;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::{Val, Value};

enum Inner {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Inner {
    fn tcp(&mut self) -> &mut TcpStream {
        match self {
            Inner::Plain(s) => s,
            Inner::Tls(s) => &mut s.sock,
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Inner::Plain(s) => s.read(buf),
            Inner::Tls(s) => s.read(buf),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self {
            Inner::Plain(s) => s.write_all(buf),
            Inner::Tls(s) => s.write_all(buf),
        }
    }

    /// 把缓冲区（TLS 记录）真正刷到 TCP。
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Inner::Plain(s) => s.flush(),
            Inner::Tls(s) => s.flush(),
        }
    }
}

struct SockState {
    inner: Option<Inner>,
    closed: bool,
    /// 共享残留缓冲：`读` / `读满` / `读行` / `读JSON` 都先消费这里，再向底层读。
    buf: Vec<u8>,
}

/// 单次底层读取的结果；分开判定是为了先释放对 `inner` 的借用再改状态。
enum ReadOut {
    Data(usize),
    Eof,
    Timeout,
    Fail(String),
}

/// 从底层读一次并追加到共享缓冲（最多 `max` 字节），统一处理 EOF / 超时 / 断连的状态迁移。
fn fill_once(s: &mut SockState, max: usize, timeout: u64) -> Result<ReadOut, EngineError> {
    if s.closed || s.inner.is_none() {
        return Ok(ReadOut::Eof);
    }
    let mut chunk = vec![0u8; max.max(1)];
    let outcome = {
        let Some(inner) = s.inner.as_mut() else {
            return Ok(ReadOut::Eof);
        };
        set_timeout(inner, timeout);
        match inner.read(&mut chunk) {
            Ok(0) => ReadOut::Eof,
            Ok(n) => ReadOut::Data(n),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                ReadOut::Timeout
            }
            // 对端重置连接按 EOF 处理：行协议里这是正常收尾，不该让调用方崩。
            Err(e)
                if e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.kind() == std::io::ErrorKind::ConnectionAborted =>
            {
                ReadOut::Eof
            }
            Err(e) => ReadOut::Fail(e.to_string()),
        }
    };
    match &outcome {
        ReadOut::Data(n) => s.buf.extend_from_slice(&chunk[..*n]),
        ReadOut::Eof => {
            s.closed = true;
            s.inner = None;
        }
        ReadOut::Fail(msg) => {
            s.closed = true;
            s.inner = None;
            return Err(EngineError::new(format!("套接字读取失败：{msg}")));
        }
        ReadOut::Timeout => {}
    }
    Ok(outcome)
}

/// 读到一行（去掉行尾 `\n` 或 `\r\n`）。`None` 表示连接结束或读超时无数据。
fn read_line_inner(s: &mut SockState, timeout: u64) -> Result<Option<String>, EngineError> {
    loop {
        if let Some(pos) = s.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = s.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        match fill_once(s, 65536, timeout)? {
            ReadOut::Data(_) => continue,
            _ => return Ok(None),
        }
    }
}

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, EngineError> {
    let mut addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| EngineError::new(format!("连接 {}:{} 失败：{}", host, port, e)))?
        .collect();
    if addrs.is_empty() {
        return Err(EngineError::new(format!(
            "连接 {}:{} 失败：无可用地址",
            host, port
        )));
    }
    // IPv4 优先：很多环境没有 IPv6 出口，先试 IPv6 会白等到超时。
    addrs.sort_by_key(|a| if a.is_ipv4() { 0 } else { 1 });
    let mut last = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(8)) {
            Ok(s) => return Ok(s),
            Err(e) => last = format!("{}（{}）", e, addr),
        }
    }
    Err(EngineError::new(format!(
        "连接 {}:{} 失败：{}",
        host, port, last
    )))
}

/// TLS 校验模式：verify-full（默认，校验证书链 + 主机名）或 verify-ca（只校验证书链）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TlsVerifyMode {
    Full,
    CaOnly,
}

fn parse_tls_verify_mode(raw: &str) -> Result<TlsVerifyMode, EngineError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "verify-full" | "verify_full" | "full" | "strict" => Ok(TlsVerifyMode::Full),
        "verify-ca" | "verify_ca" | "ca" => Ok(TlsVerifyMode::CaOnly),
        other => Err(EngineError::new(format!(
            "未知的 TLS 校验模式：{}（支持 verify-full、verify-ca）",
            other
        ))),
    }
}

/// verify-ca 校验器：验证证书链与有效期，不校验主机名。
#[derive(Debug)]
struct CaOnlyVerifier {
    roots: Arc<rustls::RootCertStore>,
    supported: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl rustls::client::danger::ServerCertVerifier for CaOnlyVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let cert = rustls::server::ParsedCertificate::try_from(end_entity)?;
        rustls::client::verify_server_cert_signed_by_trust_anchor(
            &cert,
            &self.roots,
            intermediates,
            now,
            self.supported.all,
        )?;
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.supported)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.supported)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.supported.supported_schemes()
    }
}

fn tls_config(
    ca_path: &str,
    mode_raw: &str,
) -> Result<Arc<rustls::ClientConfig>, EngineError> {
    let mode = parse_tls_verify_mode(mode_raw)?;
    let ca_path = ca_path.trim();
    let mut roots = rustls::RootCertStore::empty();
    if ca_path.is_empty() {
        roots.roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    } else {
        let pem = std::fs::read(ca_path)
            .map_err(|e| EngineError::new(format!("创建TLS连接：读取 CA 失败：{}", e)))?;
        let mut added = 0usize;
        for cert in rustls_pemfile::certs(&mut &pem[..]) {
            let cert =
                cert.map_err(|e| EngineError::new(format!("创建TLS连接：解析 CA 失败：{}", e)))?;
            roots
                .add(cert)
                .map_err(|e| EngineError::new(format!("创建TLS连接：CA 无效：{}", e)))?;
            added += 1;
        }
        if added == 0 {
            return Err(EngineError::new("创建TLS连接：CA 文件里没有证书"));
        }
    }
    let roots = Arc::new(roots);
    let config = match mode {
        TlsVerifyMode::Full => rustls::ClientConfig::builder()
            .with_root_certificates(Arc::clone(&roots))
            .with_no_client_auth(),
        TlsVerifyMode::CaOnly => {
            let supported =
                rustls::crypto::ring::default_provider().signature_verification_algorithms;
            rustls::ClientConfig::builder()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(CaOnlyVerifier { roots, supported }))
                .with_no_client_auth()
        }
    };
    Ok(Arc::new(config))
}

fn open_tls(
    host: &str,
    port: u16,
    sni: &str,
    ca_path: &str,
    mode: &str,
) -> Result<Inner, EngineError> {
    let config = tls_config(ca_path, mode)?;
    let server = rustls::pki_types::ServerName::try_from(sni.to_string())
        .map_err(|e| EngineError::new(format!("创建TLS连接：SNI 无效：{}", e)))?;
    let conn = rustls::ClientConnection::new(config, server)
        .map_err(|e| EngineError::new(format!("创建TLS连接：{}", e)))?;
    let tcp = connect_tcp(host, port)?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(15)));
    let mut stream = rustls::StreamOwned::new(conn, tcp);
    // 触发握手，尽早暴露证书 / 连接错误。
    stream
        .flush()
        .map_err(|e| EngineError::new(format!("创建TLS连接：握手失败：{}", e)))?;
    Ok(Inner::Tls(Box::new(stream)))
}

/// 在已有 TCP 连接上就地完成 TLS 握手（STARTTLS 场景，如 MySQL）。
fn upgrade_tls_stream(
    tcp: TcpStream,
    sni: &str,
    ca_path: &str,
    mode: &str,
) -> Result<Inner, EngineError> {
    let config = tls_config(ca_path, mode)?;
    let server = rustls::pki_types::ServerName::try_from(sni.to_string())
        .map_err(|e| EngineError::new(format!("升级TLS：SNI 无效：{}", e)))?;
    let conn = rustls::ClientConnection::new(config, server)
        .map_err(|e| EngineError::new(format!("升级TLS：{}", e)))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(15)));
    let mut stream = rustls::StreamOwned::new(conn, tcp);
    stream
        .flush()
        .map_err(|e| EngineError::new(format!("升级TLS：握手失败：{}", e)))?;
    Ok(Inner::Tls(Box::new(stream)))
}

fn set_timeout(inner: &mut Inner, ms: u64) {
    let tcp = inner.tcp();
    if ms == 0 {
        let _ = tcp.set_read_timeout(None);
    } else {
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(ms)));
    }
}

fn method(
    f: impl Fn(&mut DicInputs) -> Result<Value, EngineError> + Send + Sync + 'static,
) -> NasFunc {
    Arc::new(f)
}

fn socket_class(state: Arc<Mutex<SockState>>) -> Value {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    {
        let st = state.clone();
        m.insert(
            "写".to_string(),
            method(move |d| {
                let data = match d.inputs.get_cloned(1) {
                    Value::Bytes(b) => b.to_vec(),
                    other => crate::runtime::core::value::convert::any_to_string(&other).into_bytes(),
                };
                let mut s = st.lock().unwrap();
                let Some(inner) = s.inner.as_mut() else {
                    return Err(EngineError::new("套接字已关闭"));
                };
                let _ = inner.tcp().set_write_timeout(Some(Duration::from_secs(30)));
                inner
                    .write_all(&data)
                    .map_err(|e| EngineError::new(format!("套接字写入失败：{}", e)))?;
                inner
                    .flush()
                    .map_err(|e| EngineError::new(format!("套接字写入失败：{}", e)))?;
                Ok(Value::Str(String::new()))
            }),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "读".to_string(),
            method(move |d| {
                let max = d
                    .inputs
                    .int_checked(1, 1, 1024 * 1024)
                    .map_err(EngineError::new)? as usize;
                let timeout = d
                    .inputs
                    .int_checked_opt(2, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                let mut s = st.lock().unwrap();
                // 先消费共享缓冲；不够时只向底层补读一次（超时/断开就返回已有部分）。
                if s.buf.len() < max {
                    let remain = max - s.buf.len();
                    let _ = fill_once(&mut s, remain, timeout)?;
                }
                let n = max.min(s.buf.len());
                let out: Vec<u8> = s.buf.drain(..n).collect();
                Ok(Value::Bytes(Arc::new(out)))
            }),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "读满".to_string(),
            method(move |d| {
                let want = d
                    .inputs
                    .int_checked(1, 0, 8 * 1024 * 1024)
                    .map_err(EngineError::new)? as usize;
                let timeout = d
                    .inputs
                    .int_checked_opt(2, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                let mut s = st.lock().unwrap();
                while s.buf.len() < want {
                    match fill_once(&mut s, 65536, timeout)? {
                        ReadOut::Data(_) => continue,
                        _ => break,
                    }
                }
                let n = want.min(s.buf.len());
                let out: Vec<u8> = s.buf.drain(..n).collect();
                Ok(Value::Bytes(Arc::new(out)))
            }),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "读行".to_string(),
            // 超时 0 / 缺省表示阻塞到有数据；返回**文本**（不含行尾），空串表示连接结束/超时。
            method(move |d| {
                let timeout = d
                    .inputs
                    .int_checked_opt(1, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                let mut s = st.lock().unwrap();
                Ok(match read_line_inner(&mut s, timeout)? {
                    Some(text) => Value::Str(text),
                    None => Value::Str(String::new()),
                })
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "读JSON".to_string(),
            // 读一行并把 JSON 解析成对象，字段可用 `%帧.type%` 取。
            // 存在的理由：`$JSON解析 %文本% 路径$` 的实参含逗号会被切碎，
            // 调用方没法把整串 JSON 当参数传进来。解析放在这边就没有这个问题。
            method(move |d| {
                let timeout = d
                    .inputs
                    .int_checked_opt(1, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                let mut s = st.lock().unwrap();
                // 连接结束 / 超时 / 不是 JSON 一律给空对象，
                // 调用方用 `%帧.type%` 判空即可（不需要把整串 JSON 当实参）。
                let Some(text) = read_line_inner(&mut s, timeout)? else {
                    return Ok(Value::map_empty());
                };
                if text.trim().is_empty() {
                    return Ok(Value::map_empty());
                }
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(v) => Ok(crate::runtime::core::value::convert::json_to_value(&v)),
                    Err(_) => Ok(Value::map_empty()),
                }
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "写行".to_string(),
            // 写一行文本并补 `\n`：行协议（JSON-RPC / SMTP / 帧协议）不必在词库里拼换行符。
            method(move |d| {
                let text = crate::runtime::core::value::convert::any_to_string(&d.inputs.get_cloned(1));
                let mut data = text.into_bytes();
                data.push(b'\n');
                let mut s = st.lock().unwrap();
                let Some(inner) = s.inner.as_mut() else {
                    return Err(EngineError::new("套接字已关闭"));
                };
                let _ = inner.tcp().set_write_timeout(Some(Duration::from_secs(30)));
                inner
                    .write_all(&data)
                    .map_err(|e| EngineError::new(format!("套接字写入失败：{}", e)))?;
                inner
                    .flush()
                    .map_err(|e| EngineError::new(format!("套接字写入失败：{}", e)))?;
                Ok(Value::Str(String::new()))
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "写变量".to_string(),
            // 按名字取词库变量，把它的文本形式写入并补 `\n`。
            // 存在的理由：`$...$` 的实参按逗号 / 分号切分，而 JSON 正文里必然有逗号，
            // 没法直接当实参传（`$连接.写行 %帧%$` 会被切成多段）。
            // 这里只传变量名，由方法自己去变量表取值。
            method(move |d| {
                let name = d.inputs.string(1);
                let value = d.v.get(name.trim()).unwrap_or(Value::Null);
                let mut text = crate::runtime::core::value::convert::any_to_string(&value);
                // 三引号块产的文本常带尾换行；这里统一收成「恰好一个 \n」，
                // 否则对端会读到一个空帧。
                while text.ends_with('\n') || text.ends_with('\r') {
                    text.pop();
                }
                let mut data = text.into_bytes();
                data.push(b'\n');
                let mut s = st.lock().unwrap();
                let Some(inner) = s.inner.as_mut() else {
                    return Err(EngineError::new("套接字已关闭"));
                };
                let _ = inner.tcp().set_write_timeout(Some(Duration::from_secs(30)));
                inner
                    .write_all(&data)
                    .map_err(|e| EngineError::new(format!("套接字写入失败：{}", e)))?;
                inner
                    .flush()
                    .map_err(|e| EngineError::new(format!("套接字写入失败：{}", e)))?;
                Ok(Value::Str(String::new()))
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "升级TLS".to_string(),
            // 在已有 TCP 连接上执行 TLS 握手：`升级TLS SNI CA [模式]`，CA 留空用内置根证书。
            method(move |d| {
                let sni = d.inputs.string(1).trim().to_string();
                let ca = crate::builtins::expand_at_path(&d.inputs.string(2));
                let mode = d.inputs.string_default(3, "");
                if sni.is_empty() {
                    return Err(EngineError::new("升级TLS：SNI 不能为空"));
                }
                let mut s = st.lock().unwrap();
                if s.closed || s.inner.is_none() {
                    return Err(EngineError::new("套接字已关闭"));
                }
                let inner = s.inner.take().expect("套接字已打开");
                let tcp = match inner {
                    Inner::Plain(tcp) => tcp,
                    other => {
                        s.inner = Some(other);
                        return Err(EngineError::new("升级TLS：套接字已经是 TLS"));
                    }
                };
                // 升级前不应有残留的缓冲数据；有则说明调用方读多了。
                if !s.buf.is_empty() {
                    s.inner = Some(Inner::Plain(tcp));
                    return Err(EngineError::new("升级TLS：套接字缓冲区不为空"));
                }
                match upgrade_tls_stream(tcp, &sni, &ca, &mode) {
                    Ok(tls) => {
                        s.inner = Some(tls);
                        Ok(Value::Str(String::new()))
                    }
                    Err(e) => {
                        s.closed = true;
                        Err(e)
                    }
                }
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "关闭".to_string(),
            method(move |_d| {
                let mut s = st.lock().unwrap();
                s.inner = None;
                s.closed = true;
                s.buf.clear();
                Ok(Value::Str(String::new()))
            }),
        );
    }
    {
        let st = state.clone();
        m.insert(
            "已关闭".to_string(),
            method(move |_d| {
                let s = st.lock().unwrap();
                Ok(Value::Bool(s.closed || s.inner.is_none()))
            }),
        );
    }

    let local = Val::arc();
    local.set("已关闭", Value::Str("false".to_string()));
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

/// 监听中的服务端状态。`listener` 置空表示已关闭。
struct SrvState {
    listener: Option<TcpListener>,
    closed: bool,
}

/// 把 `创建TCP服务` 的实参归一成监听地址：
/// 空串 → `127.0.0.1:0`；纯数字 → `127.0.0.1:<端口>`；`:端口` → `127.0.0.1:端口`；
/// 其余原样（可写 `0.0.0.0:9000` 或 `[::1]:0`）。
fn listen_addr(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return "127.0.0.1:0".to_string();
    }
    if raw.chars().all(|c| c.is_ascii_digit()) {
        return format!("127.0.0.1:{}", raw);
    }
    if raw.starts_with(':') {
        return format!("127.0.0.1{}", raw);
    }
    raw.to_string()
}

/// 服务端对象：`端口`（属性）、`接受 超时毫秒`、`关闭`、`已关闭`。
///
/// `接受` 返回与 `$创建TCP连接$` 同款的套接字对象，可直接 `.写` / `.读` / `.读满` / `.关闭`。
/// 监听设为非阻塞 + 轮询，因此 `关闭` 能打断正在等待的 `接受`（返回空值）。
fn server_class(state: Arc<Mutex<SrvState>>, port: u16) -> Value {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    {
        let st = state.clone();
        m.insert(
            "接受".to_string(),
            method(move |d| {
                // 超时 0 / 缺省表示一直等。
                let timeout = d
                    .inputs
                    .int_checked_opt(1, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                let deadline = if timeout == 0 {
                    None
                } else {
                    Some(Instant::now() + Duration::from_millis(timeout))
                };
                loop {
                    {
                        let s = st.lock().unwrap();
                        if s.closed {
                            return Ok(Value::Null);
                        }
                        let Some(listener) = s.listener.as_ref() else {
                            return Ok(Value::Null);
                        };
                        match listener.accept() {
                            Ok((stream, _peer)) => {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                                let sock = Arc::new(Mutex::new(SockState {
                                    inner: Some(Inner::Plain(stream)),
                                    closed: false,
                                    buf: Vec::new(),
                                }));
                                return Ok(socket_class(sock));
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                            Err(e) => {
                                return Err(EngineError::new(format!("接受连接失败：{e}")));
                            }
                        }
                    }
                    if let Some(dl) = deadline {
                        if Instant::now() >= dl {
                            return Ok(Value::Null);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "关闭".to_string(),
            method(move |_d| {
                let mut s = st.lock().unwrap();
                s.listener = None;
                s.closed = true;
                Ok(Value::Str(String::new()))
            }),
        );
    }

    {
        let st = state.clone();
        m.insert(
            "已关闭".to_string(),
            method(move |_d| {
                let s = st.lock().unwrap();
                Ok(Value::Bool(s.closed || s.listener.is_none()))
            }),
        );
    }

    let local = Val::arc();
    local.set("端口", Value::number(port as f64));
    local.set("已关闭", Value::Str("false".to_string()));
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: m.into(),
    }))
}

/// 内置函数「创建TCP服务」实现。
pub(crate) fn create_tcp_server(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let addr = listen_addr(&d.inputs.string(1));
    // 与 $创建TCP连接$ 同一套守卫：沙箱启用时监听同样受网络白名单约束。
    if crate::security::sandbox::active() {
        crate::security::sandbox::guard_net_arg(&addr)?;
    }
    let listener = TcpListener::bind(&addr)
        .map_err(|e| EngineError::new(format!("创建TCP服务：监听 {addr} 失败：{e}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| EngineError::new(format!("创建TCP服务：设置非阻塞失败：{e}")))?;
    // port=0 时由系统分配，回读实际端口写进对象，词库才能把端口告诉对方。
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let state = Arc::new(Mutex::new(SrvState {
        listener: Some(listener),
        closed: false,
    }));
    Ok(server_class(state, port))
}

/// 内置函数「创建TCP连接」实现。
pub(crate) fn create_tcp_conn(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let host = d.inputs.string(1).trim().to_string();
    let port = d
        .inputs
        .int_checked(2, 1, 65535)
        .map_err(EngineError::new)? as u16;
    if host.is_empty() {
        return Err(EngineError::new("创建TCP连接：主机不能为空"));
    }
    if crate::security::sandbox::active() {
        crate::security::sandbox::guard_net_arg(&host)?;
    }
    let tcp = connect_tcp(&host, port)?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(30)));
    let state = Arc::new(Mutex::new(SockState {
        inner: Some(Inner::Plain(tcp)),
        closed: false,
        buf: Vec::new(),
    }));
    Ok(socket_class(state))
}

/// 内置函数「创建TLS连接」实现。
pub(crate) fn create_tls_conn(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let host = d.inputs.string(1).trim().to_string();
    let port = d
        .inputs
        .int_checked(2, 1, 65535)
        .map_err(EngineError::new)? as u16;
    let sni = d.inputs.string(3).trim().to_string();
    let ca = crate::builtins::expand_at_path(&d.inputs.string(4));
    let mode = d.inputs.string_default(5, "");
    let sni = if sni.is_empty() { host.clone() } else { sni };
    if host.is_empty() {
        return Err(EngineError::new("创建TLS连接：主机不能为空"));
    }
    if crate::security::sandbox::active() {
        crate::security::sandbox::guard_net_arg(&host)?;
    }
    let inner = open_tls(&host, port, &sni, &ca, &mode)?;
    let state = Arc::new(Mutex::new(SockState {
        inner: Some(inner),
        closed: false,
        buf: Vec::new(),
    }));
    Ok(socket_class(state))
}
