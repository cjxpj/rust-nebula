use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use sha1::{Digest, Sha1};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// 默认单条消息上限（4 MiB）。来自 crate::host::settings::WS_MAX_MESSAGE_BYTES。
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// 单条消息上限的硬上限。
pub const MAX_CONFIGURED_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// 控制帧载荷上限。
pub const MAX_CONTROL_PAYLOAD: usize = 125;
/// 默认发送队列字节上限。
pub const DEFAULT_SEND_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// 发送队列字节上限的硬上限。
pub const MAX_SEND_QUEUE_BYTES: usize = 32 * 1024 * 1024;
/// 协商成功时回写的扩展响应值：双向都不保留压缩上下文。
pub const DEFLATE_RESPONSE: &str =
    "permessage-deflate; server_no_context_takeover; client_no_context_takeover";
/// 压缩比哨兵：解压后体积超过压缩载荷的该倍数且大于 1 MiB 时拒绝。
pub const DEFLATE_MAX_RATIO: usize = 32;
/// 压缩比检查启用的解压体积门槛（1 MiB）。
pub const DEFLATE_RATIO_MIN_BYTES: usize = 1024 * 1024;
/// RFC 7692：消息在 Sync 刷新处结尾，传输时需去掉/补回的 4 字节尾部。
const DEFLATE_TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];
/// 读轮询间隔：阻塞读定期醒来检查取消标记，停机时无需依赖关闭对端套接字。
const READ_POLL: Duration = Duration::from_millis(500);

/// 读取进程级单条消息上限，越界值回退默认值。
pub fn max_message_bytes() -> usize {
    let v = crate::host::settings::ws_max_message_bytes();
    if (1024..=MAX_CONFIGURED_MESSAGE_BYTES).contains(&v) {
        v
    } else {
        DEFAULT_MAX_MESSAGE_BYTES
    }
}

/// 读取进程级发送队列上限，越界值回退默认值。
pub fn max_queue_bytes() -> usize {
    let v = crate::host::settings::ws_max_queue_bytes();
    if (64 * 1024..=MAX_SEND_QUEUE_BYTES).contains(&v) {
        v
    } else {
        DEFAULT_SEND_QUEUE_BYTES
    }
}

/// 判断请求头是否为 WebSocket 升级请求（不区分大小写）。
pub fn is_upgrade(headers: &HashMap<String, String>) -> bool {
    let connection_ok = headers
        .get("connection")
        .map(|v| {
            v.split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        })
        .unwrap_or(false);
    let upgrade_ok = headers
        .get("upgrade")
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false);
    connection_ok && upgrade_ok
}

/// 校验 Sec-WebSocket-Key：base64 解码后必须正好 16 字节。
pub fn valid_sec_key(key: &str) -> bool {
    base64::engine::general_purpose::STANDARD
        .decode(key.trim())
        .map(|b| b.len() == 16)
        .unwrap_or(false)
}

/// 计算 Sec-WebSocket-Accept。
pub fn accept_key(sec_key: &str) -> String {
    let mut h = Sha1::new();
    h.update(sec_key.as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// 客户端提供的子协议列表（逗号分隔，去空白，拒绝空项与重复项）。
pub fn parse_protocols(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let p = part.trim();
        if p.is_empty() || !valid_protocol_token(p) || out.iter().any(|x| x == p) {
            continue;
        }
        out.push(p.to_string());
    }
    out
}

/// 从客户端列表里选服务端配置中优先级最高的子协议。
pub fn select_protocol(offered: &[String], supported: &[String]) -> Option<String> {
    supported
        .iter()
        .find(|p| offered.iter().any(|s| s == *p))
        .cloned()
}

/// 子协议 token 的保守校验（RFC 6455 允许的 token 字符）。
pub fn valid_protocol_token(s: &str) -> bool {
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
                        | b'\x60'
                        | b'|'
                        | b'~'
                )
        })
}

/// 客户端扩展头里是否存在能安全接受的 permessage-deflate 提议。
///
/// 只接受不带参数、或仅带 `server_no_context_takeover` / `client_no_context_takeover` /
/// `client_max_window_bits` 的提议；`server_max_window_bits`（服务端无法保证缩小窗口）、
/// 未知参数和格式错误一律忽略该条提议。同头里的其它扩展按 RFC 7692 忽略，
/// 多个提议中只要有一条可接受即协商。
pub fn accepts_deflate(header: &str) -> bool {
    header.split(',').any(|offer| {
        let mut parts = offer.split(';');
        let name = match parts.next() {
            Some(n) => n.trim(),
            None => return false,
        };
        if !name.eq_ignore_ascii_case("permessage-deflate") {
            return false;
        }
        for param in parts {
            let param = param.trim();
            if param.is_empty() {
                continue;
            }
            let mut kv = param.splitn(2, '=');
            let key = kv.next().unwrap_or("").trim();
            let value = kv.next().map(|v| v.trim());
            match (key.to_ascii_lowercase().as_str(), value) {
                ("server_no_context_takeover", None) | ("client_no_context_takeover", None) => {}
                ("client_max_window_bits", None) => {}
                ("client_max_window_bits", Some(v)) => {
                    let v = v.trim_matches('"');
                    match v.parse::<u8>() {
                        Ok(bits) if (8..=15).contains(&bits) => {}
                        _ => return false,
                    }
                }
                _ => return false,
            }
        }
        true
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseFrame {
    pub code: u16,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<CloseFrame>),
}

/// 读取/协议错误：协议错误带应回发的关闭码。
#[derive(Debug)]
pub enum WsError {
    Io(io::Error),
    Protocol { code: u16, reason: &'static str },
}

impl WsError {
    pub fn close_code(&self) -> u16 {
        match self {
            WsError::Protocol { code, .. } => *code,
            WsError::Io(_) => 1002,
        }
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsError::Io(e) => write!(f, "{}", e),
            WsError::Protocol { code, reason } => write!(f, "{} ({})", reason, code),
        }
    }
}

impl std::error::Error for WsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WsError::Io(e) => Some(e),
            WsError::Protocol { .. } => None,
        }
    }
}

impl From<io::Error> for WsError {
    fn from(e: io::Error) -> Self {
        WsError::Io(e)
    }
}

fn protocol_error(code: u16, reason: &'static str) -> WsError {
    WsError::Protocol { code, reason }
}

/// 构造 101 握手响应；子协议名非法时返回错误。
fn handshake_response(
    sec_key: &str,
    protocol: Option<&str>,
    deflate: bool,
) -> std::io::Result<Vec<u8>> {
    if let Some(p) = protocol {
        if !valid_protocol_token(p) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "子协议名称不合法",
            ));
        }
    }
    let mut resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n",
        accept_key(sec_key)
    );
    if let Some(p) = protocol {
        resp.push_str("Sec-WebSocket-Protocol: ");
        resp.push_str(p);
        resp.push_str("\r\n");
    }
    if deflate {
        resp.push_str("Sec-WebSocket-Extensions: ");
        resp.push_str(DEFLATE_RESPONSE);
        resp.push_str("\r\n");
    }
    resp.push_str("\r\n");
    Ok(resp.into_bytes())
}

pub struct WsConn {
    /// 读端与写端分开保存：明文连接是同一个 socket 的两个句柄，
    /// TLS 连接则是拆分后的同步适配器（见 `wss` 模块）。
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    frag_opcode: u8,
    frag_compressed: bool,
    frag: Vec<u8>,
    max_message: usize,
    protocol: Option<String>,
    cancel: Arc<AtomicBool>,
    deflate: bool,
    /// 服务端空闲超时：超过该时长收不到任何完整帧即关闭，避免握手后静默占位。
    idle_timeout: Duration,
}

impl WsConn {
    /// 完成握手（发送 101 响应），使用默认消息上限且不协商子协议/压缩。
    pub fn accept(stream: TcpStream, sec_key: &str) -> std::io::Result<WsConn> {
        Self::accept_with(stream, sec_key, None, max_message_bytes())
    }

    /// 完成握手：写入选中的子协议与消息上限，不协商压缩扩展。
    pub fn accept_with(
        stream: TcpStream,
        sec_key: &str,
        protocol: Option<&str>,
        max_message: usize,
    ) -> std::io::Result<WsConn> {
        Self::accept_with_deflate(stream, sec_key, protocol, max_message, false)
    }

    /// 完成握手；`deflate` 为真时在响应里声明 permessage-deflate 协商成功。
    pub fn accept_with_deflate(
        stream: TcpStream,
        sec_key: &str,
        protocol: Option<&str>,
        max_message: usize,
        deflate: bool,
    ) -> std::io::Result<WsConn> {
        Self::accept_with_cancel(
            stream,
            sec_key,
            protocol,
            max_message,
            crate::host::settings::ws_idle_timeout_ms(),
            Arc::new(AtomicBool::new(false)),
            deflate,
        )
    }

    /// 完成握手，并共享一个取消标记：标记置位后阻塞读在下一个轮询周期返回关闭。
    pub(crate) fn accept_with_cancel(
        mut stream: TcpStream,
        sec_key: &str,
        protocol: Option<&str>,
        max_message: usize,
        idle_timeout_ms: u64,
        cancel: Arc<AtomicBool>,
        deflate: bool,
    ) -> std::io::Result<WsConn> {
        let resp = handshake_response(sec_key, protocol, deflate)?;
        stream.write_all(&resp)?;
        stream.flush()?;
        // 读循环用短轮询检查取消标记，空闲连接由心跳发送 1001。
        let _ = stream.set_read_timeout(Some(READ_POLL));
        let reader: Box<dyn Read + Send> = Box::new(stream.try_clone()?);
        let writer: Box<dyn Write + Send> = Box::new(stream);
        Ok(Self::from_parts(
            reader,
            writer,
            protocol,
            max_message,
            idle_timeout_ms,
            cancel,
            deflate,
        ))
    }

    /// 用已拆分的读写端完成握手（TLS 连接复用同一套帧协议）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn accept_split(
        mut writer: Box<dyn Write + Send>,
        reader: Box<dyn Read + Send>,
        sec_key: &str,
        protocol: Option<&str>,
        max_message: usize,
        idle_timeout_ms: u64,
        cancel: Arc<AtomicBool>,
        deflate: bool,
    ) -> std::io::Result<WsConn> {
        let resp = handshake_response(sec_key, protocol, deflate)?;
        writer.write_all(&resp)?;
        writer.flush()?;
        Ok(Self::from_parts(
            reader,
            writer,
            protocol,
            max_message,
            idle_timeout_ms,
            cancel,
            deflate,
        ))
    }

    fn from_parts(
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        protocol: Option<&str>,
        max_message: usize,
        idle_timeout_ms: u64,
        cancel: Arc<AtomicBool>,
        deflate: bool,
    ) -> WsConn {
        let max_message = max_message.clamp(1024, MAX_CONFIGURED_MESSAGE_BYTES);
        WsConn {
            reader,
            writer,
            frag_opcode: 0,
            frag_compressed: false,
            frag: Vec::new(),
            max_message,
            protocol: protocol.map(|s| s.to_string()),
            cancel,
            deflate,
            idle_timeout: if idle_timeout_ms == 0 {
                // 0 表示不限制：用一个足够长的上限替代无限等待，避免计时溢出。
                Duration::from_secs(24 * 60 * 60)
            } else {
                Duration::from_millis(idle_timeout_ms)
            },
        }
    }

    /// 握手选中的子协议（客户端未请求或未匹配时为 None）。
    pub fn protocol(&self) -> Option<&str> {
        self.protocol.as_deref()
    }

    /// 本次连接是否协商了 permessage-deflate。
    pub fn uses_deflate(&self) -> bool {
        self.deflate
    }

    /// 读取一条消息；返回 Ok(None) 表示连接已关闭/EOF。
    pub fn read_message(&mut self) -> Result<Option<WsMessage>, WsError> {
        let deadline = Instant::now() + self.idle_timeout;
        loop {
            let mut head = [0u8; 2];
            match read_exact_cancellable(&mut *self.reader, &mut head, &self.cancel, deadline)? {
                ReadStatus::Complete => {}
                ReadStatus::Eof | ReadStatus::Cancelled => return Ok(None),
            }
            let fin = head[0] & 0x80 != 0;
            let rsv1 = head[0] & 0x40 != 0;
            let rsv_rest = head[0] & 0x30;
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            if rsv_rest != 0 {
                return Err(protocol_error(1002, "RSV2/RSV3 位必须为 0"));
            }
            if rsv1 {
                // 压缩只允许出现在数据消息首帧（文本/二进制），续帧与控制帧不得置位。
                if !self.deflate {
                    return Err(protocol_error(1002, "未协商压缩扩展时 RSV1 必须为 0"));
                }
                if opcode != 0x1 && opcode != 0x2 {
                    return Err(protocol_error(1002, "RSV1 只能用于数据消息首帧"));
                }
            }
            if !masked {
                return Err(protocol_error(1002, "客户端帧必须掩码"));
            }
            let mut len = (head[1] & 0x7f) as usize;
            let is_control = opcode >= 0x8;
            if is_control && (len == 126 || len == 127) {
                return Err(protocol_error(1002, "控制帧不合法"));
            }
            if len == 126 {
                let mut b = [0u8; 2];
                if !read_exact_required(&mut *self.reader, &mut b, &self.cancel, deadline)? {
                    return Ok(None);
                }
                len = u16::from_be_bytes(b) as usize;
                if len < 126 {
                    return Err(protocol_error(1002, "非最短长度编码"));
                }
            } else if len == 127 {
                let mut b = [0u8; 8];
                if !read_exact_required(&mut *self.reader, &mut b, &self.cancel, deadline)? {
                    return Ok(None);
                }
                let v = u64::from_be_bytes(b);
                if v < 65536 {
                    return Err(protocol_error(1002, "非最短长度编码"));
                }
                if v > self.max_message as u64 {
                    return Err(protocol_error(1009, "消息过大"));
                }
                len = v as usize;
            }
            if is_control {
                if !fin || len > MAX_CONTROL_PAYLOAD {
                    return Err(protocol_error(1002, "控制帧不合法"));
                }
            } else if len > self.max_message {
                return Err(protocol_error(1009, "消息过大"));
            }

            let mut mask = [0u8; 4];
            if !read_exact_required(&mut *self.reader, &mut mask, &self.cancel, deadline)? {
                return Ok(None);
            }
            // 不按声明长度一次性预分配：慢客户端用 14 字节帧头就能钉住最多 4MiB。
            let mut payload = Vec::with_capacity(len.min(64 * 1024));
            if len > 0
                && !read_payload(
                    &mut *self.reader,
                    len,
                    &self.cancel,
                    deadline,
                    &mut payload,
                )?
            {
                return Ok(None);
            }
            for i in 0..len {
                payload[i] ^= mask[i % 4];
            }

            match opcode {
                0x8 => return Ok(Some(WsMessage::Close(parse_close_frame(&payload)?))),
                0x9 => return Ok(Some(WsMessage::Ping(payload))),
                0xA => return Ok(Some(WsMessage::Pong(payload))),
                0x0 => {
                    if self.frag_opcode == 0 {
                        return Err(protocol_error(1002, "未开始分片却收到续帧"));
                    }
                    if self.frag.len().saturating_add(payload.len()) > self.max_message {
                        return Err(protocol_error(1009, "分片消息过大"));
                    }
                    self.frag.extend_from_slice(&payload);
                    if fin {
                        let op = self.frag_opcode;
                        let compressed = self.frag_compressed;
                        let data = std::mem::take(&mut self.frag);
                        self.frag_opcode = 0;
                        self.frag_compressed = false;
                        return Ok(Some(data_message(op, data, compressed, self.max_message)?));
                    }
                }
                0x1 | 0x2 => {
                    if self.frag_opcode != 0 {
                        return Err(protocol_error(1002, "分片未完成时收到新数据帧"));
                    }
                    if fin {
                        return Ok(Some(data_message(opcode, payload, rsv1, self.max_message)?));
                    }
                    self.frag_opcode = opcode;
                    self.frag_compressed = rsv1;
                    self.frag = payload;
                }
                _ => return Err(protocol_error(1002, "保留操作码")),
            }
        }
    }

    /// 发送文本帧。
    pub fn send_text(&mut self, s: &str) -> std::io::Result<()> {
        self.send_checked(0x1, s.as_bytes())
    }

    /// 发送二进制帧。
    pub fn send_binary(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.send_checked(0x2, data)
    }

    /// 发送 Ping 帧。
    pub fn send_ping(&mut self) -> std::io::Result<()> {
        self.send_checked(0x9, &[])
    }

    /// 发送 Pong 帧（payload 通常回显 Ping 的 payload）。
    pub fn send_pong(&mut self, payload: &[u8]) -> std::io::Result<()> {
        self.send_checked(0xA, payload)
    }

    /// 发送关闭帧（1000 正常关闭）。
    pub fn send_close(&mut self) -> std::io::Result<()> {
        self.send_close_with(1000, "")
    }

    /// 发送带关闭码与原因的关闭帧。
    pub fn send_close_with(&mut self, code: u16, reason: &str) -> std::io::Result<()> {
        let payload = close_payload(code, reason)?;
        write_frame(&mut *self.writer, 0x8, &payload)
    }

    fn send_checked(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let control = opcode >= 0x8;
        let limit = if control {
            MAX_CONTROL_PAYLOAD
        } else {
            self.max_message
        };
        if payload.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                if control {
                    "控制帧载荷过大"
                } else {
                    "发送消息过大"
                },
            ));
        }
        if !control && self.deflate && payload.len() >= crate::host::settings::ws_deflate_min_bytes() {
            if let Some(compressed) = deflate_payload(payload) {
                if compressed.len() < payload.len() {
                    return write_frame_rsv1(&mut *self.writer, opcode, true, &compressed);
                }
            }
        }
        write_frame_rsv1(&mut *self.writer, opcode, false, payload)
    }
}

/// 服务端→客户端的帧编码（不掩码）。控制帧上限由调用方检查。
/// 分头部与载荷两次写出，避免把整帧再复制一份。
pub(crate) fn write_frame(
    stream: &mut (impl Write + ?Sized),
    opcode: u8,
    payload: &[u8],
) -> io::Result<()> {
    write_frame_rsv1(stream, opcode, false, payload)
}

/// 与 `write_frame` 相同，但可按需置 RSV1（压缩消息首帧）。
pub(crate) fn write_frame_rsv1(
    stream: &mut (impl Write + ?Sized),
    opcode: u8,
    rsv1: bool,
    payload: &[u8],
) -> io::Result<()> {
    let mut head = [0u8; 10];
    head[0] = 0x80 | if rsv1 { 0x40 } else { 0x00 } | opcode;
    let len = payload.len();
    let n = if len < 126 {
        head[1] = len as u8;
        2
    } else if len < 65536 {
        head[1] = 126;
        head[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        4
    } else {
        head[1] = 127;
        head[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        10
    };
    stream.write_all(&head[..n])?;
    stream.write_all(payload)?;
    stream.flush()
}

pub(crate) fn close_payload(code: u16, reason: &str) -> io::Result<Vec<u8>> {
    if !valid_close_code(code) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "关闭码不合法"));
    }
    if reason.len() > MAX_CONTROL_PAYLOAD - 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "关闭原因过长"));
    }
    let mut payload = Vec::with_capacity(2 + reason.len());
    payload.extend_from_slice(&code.to_be_bytes());
    payload.extend_from_slice(reason.as_bytes());
    Ok(payload)
}

/// RFC 6455 / IANA 允许出现在线路上的关闭码。
pub fn valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

fn parse_close_frame(payload: &[u8]) -> Result<Option<CloseFrame>, WsError> {
    if payload.is_empty() {
        return Ok(None);
    }
    if payload.len() == 1 {
        return Err(protocol_error(1002, "关闭帧载荷不合法"));
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    if !valid_close_code(code) {
        return Err(protocol_error(1002, "关闭码不合法"));
    }
    let reason = String::from_utf8(payload[2..].to_vec())
        .map_err(|_| protocol_error(1007, "关闭原因不是有效 UTF-8"))?;
    Ok(Some(CloseFrame { code, reason }))
}

enum ReadStatus {
    Complete,
    Eof,
    Cancelled,
}

fn is_read_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// 读满缓冲区；超时只用于轮询取消标记，对端干净关闭返回 Eof，半帧关闭返回错误。
/// `deadline` 是整帧读取的绝对截止时间：超过后按空闲超时断开，避免静默连接永久占位。
fn read_exact_cancellable(
    stream: &mut dyn Read,
    buf: &mut [u8],
    cancel: &AtomicBool,
    deadline: Instant,
) -> io::Result<ReadStatus> {
    let mut read = 0;
    while read < buf.len() {
        if cancel.load(Ordering::SeqCst) {
            return Ok(ReadStatus::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket 空闲超时",
            ));
        }
        match stream.read(&mut buf[read..]) {
            Ok(0) if read == 0 => return Ok(ReadStatus::Eof),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "连接在帧结束前关闭",
                ))
            }
            Ok(n) => read += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted || is_read_timeout(&e) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(ReadStatus::Complete)
}

/// 帧中间字段必须读满；取消标记置位时返回 false，其余失败报错。
fn read_exact_required(
    stream: &mut dyn Read,
    buf: &mut [u8],
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<bool, WsError> {
    match read_exact_cancellable(stream, buf, cancel, deadline)? {
        ReadStatus::Complete => Ok(true),
        ReadStatus::Cancelled => Ok(false),
        ReadStatus::Eof => {
            Err(io::Error::new(io::ErrorKind::UnexpectedEof, "连接在帧结束前关闭").into())
        }
    }
}

/// 按块读取帧载荷，避免按声明长度一次性分配，也避免停机时永久阻塞。
fn read_payload(
    stream: &mut dyn Read,
    len: usize,
    cancel: &AtomicBool,
    deadline: Instant,
    payload: &mut Vec<u8>,
) -> Result<bool, WsError> {
    let mut remaining = len;
    let mut buf = [0u8; 16 * 1024];
    while remaining > 0 {
        if cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket 空闲超时",
            )
            .into());
        }
        let want = remaining.min(buf.len());
        match stream.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(
                    io::Error::new(io::ErrorKind::UnexpectedEof, "连接在帧载荷结束前关闭").into(),
                )
            }
            Ok(n) => {
                payload.extend_from_slice(&buf[..n]);
                remaining -= n;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted || is_read_timeout(&e) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

fn data_message(
    opcode: u8,
    payload: Vec<u8>,
    compressed: bool,
    max_message: usize,
) -> Result<WsMessage, WsError> {
    let payload = if compressed {
        inflate_payload(&payload, max_message)?
    } else {
        payload
    };
    match opcode {
        0x2 => Ok(WsMessage::Binary(payload)),
        _ => String::from_utf8(payload)
            .map(WsMessage::Text)
            .map_err(|_| protocol_error(1007, "文本帧不是有效 UTF-8")),
    }
}

/// raw deflate（RFC 7692 消息压缩）：使用 Sync 刷新并以去掉尾部 4 字节的形式返回。
/// 返回 None 表示压缩器失败，调用方回退明文。
pub(crate) fn deflate_payload(payload: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = Compress::new(Compression::fast(), false);
    let mut buf = [0u8; 16 * 1024];
    let mut out: Vec<u8> = Vec::with_capacity(payload.len() / 2 + 32);
    let mut pos = 0usize;
    loop {
        let before_in = encoder.total_in();
        let before_out = encoder.total_out();
        let status = encoder
            .compress(&payload[pos..], &mut buf, FlushCompress::Sync)
            .ok()?;
        let consumed = (encoder.total_in() - before_in) as usize;
        let produced = (encoder.total_out() - before_out) as usize;
        pos += consumed;
        out.extend_from_slice(&buf[..produced]);
        if status == Status::StreamEnd {
            break;
        }
        if pos >= payload.len() && produced == 0 {
            break;
        }
        if consumed == 0 && produced == 0 {
            return None;
        }
    }
    if out.ends_with(&DEFLATE_TAIL) {
        out.truncate(out.len() - DEFLATE_TAIL.len());
        Some(out)
    } else {
        None
    }
}

/// 解压 permessage-deflate 消息：补回被去掉的 4 字节尾部，限制解压体积并检查压缩比。
fn inflate_payload(data: &[u8], max_message: usize) -> Result<Vec<u8>, WsError> {
    let mut input = Vec::with_capacity(data.len() + DEFLATE_TAIL.len());
    input.extend_from_slice(data);
    input.extend_from_slice(&DEFLATE_TAIL);
    let mut decoder = Decompress::new(false);
    let mut buf = [0u8; 16 * 1024];
    let mut out: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    loop {
        let before_in = decoder.total_in();
        let before_out = decoder.total_out();
        let status = match decoder.decompress(&input[pos..], &mut buf, FlushDecompress::Sync) {
            Ok(s) => s,
            Err(_) => return Err(protocol_error(1002, "压缩数据无效")),
        };
        let consumed = (decoder.total_in() - before_in) as usize;
        let produced = (decoder.total_out() - before_out) as usize;
        pos += consumed;
        if out.len().saturating_add(produced) > max_message {
            return Err(protocol_error(1009, "解压后消息过大"));
        }
        out.extend_from_slice(&buf[..produced]);
        if status == Status::StreamEnd {
            break;
        }
        if pos >= input.len() && produced == 0 {
            break;
        }
        if consumed == 0 && produced == 0 {
            return Err(protocol_error(1002, "压缩数据无效"));
        }
    }
    if out.len() > DEFLATE_RATIO_MIN_BYTES
        && out.len() > data.len().saturating_mul(DEFLATE_MAX_RATIO)
    {
        return Err(protocol_error(1009, "压缩比异常"));
    }
    Ok(out)
}
