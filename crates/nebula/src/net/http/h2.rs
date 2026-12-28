//! HTTP/2 服务端：TLS ALPN `h2` 与明文 h2c prior knowledge。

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
    let srv_limits = server.limits();
    let mut builder = h2::server::Builder::new();
    builder.max_concurrent_streams(srv_limits.h2_max_streams);
    // 单流头部列表上限：避免对端用超大头部在 h2 内部堆积内存。
    builder.max_header_list_size(srv_limits.h2_max_header_list);
    let mut conn = match builder.handshake::<S, Bytes>(io).await {
        Ok(conn) => conn,
        Err(_) => return Ok(()),
    };
    // 前导已读完，归还半开配额；后续流按正常连接计数。
    guard.mark_headers_done();

    let inflight = Arc::new(AtomicUsize::new(0));
    let started = std::time::Instant::now();
    // 最近一次连接活动时间（接受流或完成流），毫秒。
    let activity = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut last_activity = 0u64;
    let mut bound = peer.is_none();
    let mut remote = peer.map(|a| a.to_string()).unwrap_or_default();

    loop {
        // 0 表示不按空闲时间回收，只在连接没有活动或服务停机时退出；每次等待重新读取全局变量。
        let idle_ms = server.limits().h2_idle_timeout_ms;
        // 无论是否有在途流都带超时等待：只要整段时间没有任何活动就回收连接，
        // 防止一条永远不完成的流把连接永久钉住。
        let accepted = if idle_ms == 0 {
            conn.accept().await
        } else {
            match tokio::time::timeout(Duration::from_millis(idle_ms), conn.accept()).await {
                Ok(next) => next,
                Err(_) => {
                    if !server.is_running() {
                        break;
                    }
                    let current = activity.load(Ordering::Relaxed);
                    if current == last_activity {
                        break;
                    }
                    last_activity = current;
                    continue;
                }
            }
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
        let now_ms = started.elapsed().as_millis() as u64;
        activity.store(now_ms, Ordering::Relaxed);
        last_activity = now_ms;
        let counter = inflight.clone();
        let task_activity = activity.clone();
        let task_started = started;
        let task_server = server.clone();
        let task_remote = remote.clone();
        tokio::spawn(async move {
            let _ = handle_stream(task_server, request, respond, secure, task_remote).await;
            counter.fetch_sub(1, Ordering::Relaxed);
            task_activity.store(
                task_started.elapsed().as_millis() as u64,
                Ordering::Relaxed,
            );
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
    let request_origin = parts
        .headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let max_body = server.max_body();
    let mut buf: Vec<u8> = Vec::new();
    let mut too_large = false;
    // 单流正文的绝对截止时间：对端只发头部不发正文时，不能永久占住阻塞线程。
    let body_timeout = server.limits().h2_body_timeout_ms;
    let body_deadline = if body_timeout > 0 {
        Some(tokio::time::Instant::now() + Duration::from_millis(body_timeout))
    } else {
        None
    };
    loop {
        let next = match body_deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, body.data()).await {
                Ok(next) => next,
                Err(_) => return Ok(()),
            },
            None => body.data().await,
        };
        let Some(chunk) = next else { break };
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

    let (tx, mut rx) = tokio::sync::mpsc::channel::<StreamMsg>(16);
    let blocking = tokio::task::spawn_blocking(move || {
        let _uploads = install_uploads(None);
        let scope = if head_only {
            None
        } else {
            Some(super::StreamScope::install(Box::new(ChannelSink { tx })))
        };
        let (resp, extra) = dispatch_request(&server, &req, secure);
        let streamed = match &scope {
            Some(s) => s.finish(),
            None => false,
        };
        drop(scope);
        let cookies = take_response_cookies();
        let file = take_static_response_file();
        (resp, extra, cookies, file, streamed)
    });

    // 流式响应：边收片段边发 DATA；不流式时通道很快结束，回落到普通响应。
    let mut respond = Some(respond);
    let mut send_stream: Option<h2::SendStream<Bytes>> = None;
    while let Some(msg) = rx.recv().await {
        match msg {
            StreamMsg::Start(status, content_type, extra) => {
                let mut builder = Response::builder()
                    .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
                    .header("content-type", safe_content_type(&content_type))
                    .header("x-content-type-options", "nosniff");
                for (k, v) in &extra {
                    builder = push_header(builder, k, v);
                }
                let response = builder.body(()).expect("HTTP/2 流式响应头合法");
                let send = respond
                    .take()
                    .expect("流式响应需要未使用的响应端")
                    .send_response(response, false)?;
                send_stream = Some(send);
            }
            StreamMsg::Chunk(data) => {
                if let Some(send) = send_stream.as_mut() {
                    send_stream_data(send, data).await?;
                }
            }
            StreamMsg::End => {
                if let Some(mut send) = send_stream.take() {
                    send.send_data(Bytes::new(), true)?;
                }
                break;
            }
        }
    }

    let (resp, extra, cookies, file, streamed) = match blocking.await {
        Ok(value) => value,
        Err(_) => {
            if let Some(mut send) = send_stream.take() {
                let _ = send.send_data(Bytes::new(), true);
            }
            if respond.is_none() {
                return Ok(());
            }
            let response = Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "text/plain; charset=utf-8")
                .header("content-length", "21")
                .body(())
                .expect("500 响应头合法");
            let mut send = respond.take().expect("响应端只取一次").send_response(response, false)?;
            send.send_data(Bytes::from_static(b"Internal Server Error"), true)?;
            return Ok(());
        }
    };
    if streamed {
        return Ok(());
    }
    let mut respond = respond.expect("普通响应需要可用的响应端");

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
        if let Some(origin) = super::cors_origin_for(request_origin.as_deref()) {
            builder = builder.header("access-control-allow-origin", origin.clone());
            builder = builder.header(
                "access-control-allow-headers",
                "authorization, content-type, x-csrf-token, x-requested-with, x-ws-token",
            );
            builder = builder.header(
                "access-control-allow-methods",
                "GET, POST, PUT, PATCH, DELETE, OPTIONS",
            );
            if origin != "*" {
                builder = builder.header("vary", "origin");
            }
        }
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

/// 流式响应从阻塞线程交给异步侧的三种消息。
enum StreamMsg {
    /// 首次片段之前：状态、Content-Type 与附加响应头。
    Start(u16, String, Vec<(String, String)>),
    /// 一段正文。
    Chunk(Vec<u8>),
    /// 正文结束。
    End,
}

/// 流式输出端：把片段送进有界通道，由连接任务写成 DATA 帧。
struct ChannelSink {
    tx: tokio::sync::mpsc::Sender<StreamMsg>,
}

fn stream_closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "流式响应通道已关闭")
}

impl super::StreamSink for ChannelSink {
    fn start(
        &mut self,
        status: u16,
        content_type: &str,
        extra: &[(String, String)],
    ) -> io::Result<()> {
        self.tx
            .blocking_send(StreamMsg::Start(
                status,
                content_type.to_string(),
                extra.to_vec(),
            ))
            .map_err(|_| stream_closed())
    }

    fn chunk(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.tx
            .blocking_send(StreamMsg::Chunk(data.to_vec()))
            .map_err(|_| stream_closed())
    }

    fn end(&mut self) -> io::Result<()> {
        self.tx
            .blocking_send(StreamMsg::End)
            .map_err(|_| stream_closed())
    }
}

/// 发送一段流式 DATA：显式申请发送窗口，避免数据在 h2 内部无限缓冲。
async fn send_stream_data(
    send: &mut h2::SendStream<Bytes>,
    data: Vec<u8>,
) -> Result<(), h2::Error> {
    let len = data.len();
    while send.capacity() < len {
        send.reserve_capacity(len);
        match std::future::poll_fn(|cx| send.poll_capacity(cx)).await {
            Some(Ok(_)) => {}
            _ => return Ok(()),
        }
    }
    send.send_data(Bytes::from(data), false)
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
