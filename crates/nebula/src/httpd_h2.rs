//! HTTP/2 服务端：TLS ALPN `h2` 与明文 h2c prior knowledge。
//!
//! HTTP/2 需要异步 IO。连接线程把 socket 交给共享 tokio 运行时；请求处理仍复用
//! HTTP/1.1 的同步管线（`dispatch_request`），在阻塞线程池里执行，因此路由、网页词库、
//! 静态文件、健康检查、CORS、Cookie 等行为与 HTTP/1.1 一致。
//!
//! 限制：WebSocket 只支持 HTTP/1.1（RFC 8441 的 Extended CONNECT 尚未实现）。

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Response, StatusCode};

use super::{
    bind_client_conn, build_request, dispatch_request, install_uploads, split_target,
    take_response_cookies, take_static_response_file, write_static_body, ConnGuard, HttpServer,
    CONN_TIMEOUT,
};

/// 明文 h2c 的固定连接前导（RFC 7540 §3.5）。
const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// 探测明文连接是否以 h2c 前导开头。
///
/// 只短暂缩短读超时做一次 `peek`，不消费任何字节；超时或数据不足按 HTTP/1.1 处理，
/// 慢客户端不会因此被误判。
pub(super) fn looks_like_h2c(stream: &std::net::TcpStream) -> bool {
    let mut buf = [0u8; 24];
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let n = stream.peek(&mut buf).unwrap_or(0);
    let _ = stream.set_read_timeout(Some(CONN_TIMEOUT));
    n >= H2_PREFACE.len() && &buf[..H2_PREFACE.len()] == H2_PREFACE
}

/// 共享的 HTTP/2 运行时：连接线程 `block_on`，请求在阻塞线程池里执行。
pub(super) fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("nebula-h2")
            .enable_all()
            .build()
            .expect("HTTP/2 运行时初始化失败")
    })
}

/// 明文 h2c：把阻塞 socket 切到非阻塞后交给运行时。
pub(super) fn serve_plain(
    stream: std::net::TcpStream,
    server: Arc<HttpServer>,
    peer: Option<SocketAddr>,
    guard: ConnGuard,
) -> io::Result<()> {
    stream.set_nonblocking(true)?;
    runtime().block_on(async move {
        let stream = tokio::net::TcpStream::from_std(stream)?;
        serve_h2(stream, server, peer, false, guard).await
    })
}

/// TLS 协商出 `h2` 后的入口。
pub(super) fn serve_tls(
    stream: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    server: Arc<HttpServer>,
    peer: Option<SocketAddr>,
    guard: ConnGuard,
) -> io::Result<()> {
    runtime().block_on(serve_h2(stream, server, peer, true, guard))
}

/// TLS 协商出 http/1.1 / 无 ALPN 时的同步适配器。
///
/// HTTP/1.1 的读取与写入严格交替，单线程 `block_on` 足够；超时语义与原来在
/// TcpStream 上设置的读写超时一致。
pub(super) struct SyncTlsStream {
    stream: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    /// 底层 TCP 句柄副本：升级 WebSocket 时交给关闭钩子强制断开。
    raw: std::net::TcpStream,
}

impl SyncTlsStream {
    pub(super) fn new(
        stream: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
        raw: std::net::TcpStream,
    ) -> Self {
        SyncTlsStream { stream, raw }
    }

    /// 取出 TLS 流与底层句柄（WebSocket 升级后需要拆分读写）。
    pub(super) fn into_parts(
        self,
    ) -> (
        tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
        std::net::TcpStream,
    ) {
        (self.stream, self.raw)
    }
}

impl Read for SyncTlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let stream = &mut self.stream;
        runtime().block_on(async move {
            match tokio::time::timeout(CONN_TIMEOUT, tokio::io::AsyncReadExt::read(stream, buf))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "读取超时")),
            }
        })
    }
}

impl Write for SyncTlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let stream = &mut self.stream;
        runtime().block_on(async move {
            match tokio::time::timeout(CONN_TIMEOUT, tokio::io::AsyncWriteExt::write(stream, buf))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "写入超时")),
            }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        let stream = &mut self.stream;
        runtime().block_on(async move {
            match tokio::time::timeout(CONN_TIMEOUT, tokio::io::AsyncWriteExt::flush(stream)).await
            {
                Ok(result) => result,
                Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "刷新超时")),
            }
        })
    }
}

/// HTTP/2 连接主循环：接受流、并发处理，空闲时回收。
async fn serve_h2<S>(
    io: S,
    server: Arc<HttpServer>,
    peer: Option<SocketAddr>,
    secure: bool,
    mut guard: ConnGuard,
) -> io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut builder = h2::server::Builder::new();
    builder.max_concurrent_streams(crate::settings::HTTP2_MAX_STREAMS);
    let mut conn = match builder.handshake::<S, Bytes>(io).await {
        Ok(conn) => conn,
        Err(_) => return Ok(()),
    };

    let idle = Duration::from_millis(crate::settings::HTTP2_IDLE_TIMEOUT_MS);
    let inflight = Arc::new(AtomicUsize::new(0));
    let mut bound = peer.is_none();
    let mut remote = peer.map(|a| a.to_string()).unwrap_or_default();

    loop {
        let accepted = if inflight.load(Ordering::Relaxed) == 0 {
            match tokio::time::timeout(idle, conn.accept()).await {
                Ok(next) => next,
                // 空闲超时：服务器还在运行就继续等，否则关闭连接。
                Err(_) => {
                    if !server.is_running() {
                        break;
                    }
                    continue;
                }
            }
        } else {
            conn.accept().await
        };
        let Some(next) = accepted else {
            break;
        };
        let (request, respond) = match next {
            Ok(pair) => pair,
            Err(_) => break,
        };

        // 与 HTTP/1.1 一致：每连接只在首个请求上按转发头补占每 IP 名额。
        if !bound {
            if let Some(peer) = peer {
                let headers = request_headers(&request);
                if !bind_client_conn(&server, peer, &headers, &mut guard, &mut remote) {
                    break;
                }
            }
            bound = true;
        }

        inflight.fetch_add(1, Ordering::Relaxed);
        let counter = inflight.clone();
        let task_server = server.clone();
        let task_remote = remote.clone();
        tokio::spawn(async move {
            let _ = handle_stream(task_server, request, respond, secure, task_remote).await;
            counter.fetch_sub(1, Ordering::Relaxed);
        });
    }
    Ok(())
}

/// 处理单个 HTTP/2 流：读正文 → 同步分发 → 写响应（支持静态文件流式发送）。
async fn handle_stream(
    server: Arc<HttpServer>,
    request: http::Request<h2::RecvStream>,
    mut respond: h2::server::SendResponse<Bytes>,
    secure: bool,
    remote: String,
) -> Result<(), h2::Error> {
    let (parts, mut body) = request.into_parts();
    let max_body = server.max_body();
    let mut buf: Vec<u8> = Vec::new();
    let mut too_large = false;
    while let Some(chunk) = body.data().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => return Ok(()),
        };
        if buf.len().saturating_add(chunk.len()) > max_body {
            too_large = true;
            break;
        }
        buf.extend_from_slice(&chunk);
    }
    drop(body);

    if too_large {
        let response = Response::builder()
            .status(StatusCode::PAYLOAD_TOO_LARGE)
            .header("content-type", "text/plain; charset=utf-8")
            .header("content-length", "17")
            .body(())
            .expect("413 响应头合法");
        let mut send = respond.send_response(response, false)?;
        send.send_data(Bytes::from_static(b"Payload Too Large"), true)?;
        return Ok(());
    }

    let method = parts.method.as_str().to_string();
    let target = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let (path, query) = split_target(&target);
    let mut headers = request_headers_from(&parts.headers);
    // HTTP/2 用 :authority 代替 Host；补成 host 头，保持词库侧行为一致。
    if !headers.contains_key("host") {
        if let Some(authority) = parts.uri.authority() {
            headers.insert("host".to_string(), authority.as_str().to_string());
        }
    }
    let head_only = method.eq_ignore_ascii_case("HEAD");
    let req = build_request(&method, &path, query, headers, buf, &remote);

    let dispatched = tokio::task::spawn_blocking(move || {
        let _uploads = install_uploads(None);
        let (resp, extra) = dispatch_request(&server, &req, secure);
        let cookies = take_response_cookies();
        let file = take_static_response_file();
        (resp, extra, cookies, file)
    })
    .await;

    let (resp, extra, cookies, file) = match dispatched {
        Ok(value) => value,
        Err(_) => {
            let response = Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "text/plain; charset=utf-8")
                .header("content-length", "21")
                .body(())
                .expect("500 响应头合法");
            let mut send = respond.send_response(response, false)?;
            send.send_data(Bytes::from_static(b"Internal Server Error"), true)?;
            return Ok(());
        }
    };

    let (status, content_length) = match &file {
        Some(plan) => (plan.status, plan.len),
        None => (resp.status, resp.body.len() as u64),
    };
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    builder = builder.header("content-type", safe_content_type(&resp.content_type));
    builder = builder.header("content-length", content_length.to_string());
    builder = builder.header("x-content-type-options", "nosniff");
    for (k, v) in &extra {
        builder = push_header(builder, k, v);
    }
    if super::cors_enabled() {
        builder = builder.header("access-control-allow-origin", "*");
        builder = builder.header("access-control-allow-headers", "*");
        builder = builder.header("access-control-allow-methods", "*");
    }
    for cookie in cookies {
        if cookie.contains(['\r', '\n', '\0']) {
            continue;
        }
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            builder = builder.header("set-cookie", value);
        }
    }

    let no_body = head_only
        || status == 204
        || status == 304
        || (100..200).contains(&status)
        || (file.is_none() && resp.body.is_empty());
    let response = builder.body(()).expect("HTTP/2 响应头合法");
    let mut send = respond.send_response(response, no_body)?;
    if no_body {
        return Ok(());
    }

    match file {
        Some(plan) => {
            // 静态文件在阻塞线程里按原逻辑读文件，通过有界通道逐块交给异步侧发送。
            let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
            tokio::task::spawn_blocking(move || {
                let mut writer = ChannelWriter { tx };
                let _ = write_static_body(&mut writer, plan);
            });
            while let Some(chunk) = rx.recv().await {
                if chunk.is_empty() {
                    continue;
                }
                // 显式申请发送窗口，避免大量数据在 h2 内部无限缓冲。
                let len = chunk.len();
                while send.capacity() < len {
                    send.reserve_capacity(len);
                    match std::future::poll_fn(|cx| send.poll_capacity(cx)).await {
                        Some(Ok(_)) => {}
                        _ => return Ok(()),
                    }
                }
                send.send_data(Bytes::from(chunk), false)?;
            }
            send.send_data(Bytes::new(), true)?;
        }
        None => {
            send.send_data(Bytes::from(resp.body), true)?;
        }
    }
    Ok(())
}

/// 把阻塞写转成异步通道；接收端关闭时停止读文件。
struct ChannelWriter {
    tx: tokio::sync::mpsc::Sender<Vec<u8>>,
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx
            .blocking_send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "HTTP/2 响应已关闭"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 读请求头为小写名 → 文本（重复头用 `, ` 合并）。
fn request_headers<B>(request: &http::Request<B>) -> HashMap<String, String> {
    request_headers_from(request.headers())
}

fn request_headers_from(headers: &http::HeaderMap) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    for (name, value) in headers.iter() {
        let key = name.as_str().to_ascii_lowercase();
        let value = String::from_utf8_lossy(value.as_bytes()).to_string();
        match out.entry(key) {
            Entry::Occupied(mut entry) => {
                if !entry.get().is_empty() {
                    entry.get_mut().push_str(", ");
                }
                entry.get_mut().push_str(&value);
            }
            Entry::Vacant(entry) => {
                entry.insert(value);
            }
        }
    }
    out
}

/// 与 `write_response` 一致的 Content-Type 兜底。
fn safe_content_type(raw: &str) -> &str {
    if raw.is_empty() || raw.contains(['\r', '\n', '\0']) {
        "application/octet-stream"
    } else {
        raw
    }
}

/// 业务响应头透传；连接管理 / 长度 / 类型由本函数统一写，与 HTTP/1.1 保持一致。
fn push_header(
    mut builder: http::response::Builder,
    key: &str,
    value: &str,
) -> http::response::Builder {
    let key = key.trim();
    if key.is_empty()
        || value.contains(['\r', '\n'])
        || key.eq_ignore_ascii_case("content-type")
        || key.eq_ignore_ascii_case("content-length")
        || key.eq_ignore_ascii_case("transfer-encoding")
        || key.eq_ignore_ascii_case("connection")
        || key.eq_ignore_ascii_case("keep-alive")
        || key.eq_ignore_ascii_case("upgrade")
        || key.eq_ignore_ascii_case("proxy-connection")
    {
        return builder;
    }
    match (
        HeaderName::from_bytes(key.as_bytes()),
        HeaderValue::from_str(value.trim()),
    ) {
        (Ok(name), Ok(value)) => {
            builder = builder.header(name, value);
            builder
        }
        _ => builder,
    }
}
