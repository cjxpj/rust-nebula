//! 最小 WebSocket 服务端实现（RFC6455 握手 + 基础帧收发）。
//!
//! 供 HTTP 插件在收到 `Upgrade: websocket` 时完成握手，并把连接交给路由注册的
//! WS 处理函数（如控制面板 `/nebula` 的 `{id,type,data}` 协议）。
//! 本实现覆盖服务端所需子集：
//! 文本/二进制/心跳/关闭帧与分片数据帧，客户端→服务端必须掩码，服务端→客户端不掩码。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;

use base64::Engine;
use sha1::{Digest, Sha1};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// 判断请求头是否为 WebSocket 升级请求（不区分大小写）。
///
/// 对齐 `gorilla/websocket` 的 `IsWebSocketUpgrade`：`Connection` 需包含 `upgrade`
/// 令牌**且** `Upgrade` 为 `websocket`，二者缺一不可。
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

/// 计算 `Sec-WebSocket-Accept`。
pub fn accept_key(sec_key: &str) -> String {
    let mut h = Sha1::new();
    h.update(sec_key.as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// 一条已解析的 WebSocket 消息。
#[derive(Debug, Clone)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

/// 已握手的 WebSocket 连接。
pub struct WsConn {
    stream: TcpStream,
    /// 正在进行的分片数据消息的 opcode（0 表示无分片）。
    frag_opcode: u8,
    /// 已累积的分片载荷。
    frag: Vec<u8>,
}

/// 单帧/单条消息载荷上限（防止 `len == 127` 分支触发超大分配）。
const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

impl WsConn {
    /// 完成握手（发送 101 响应）。
    pub fn accept(mut stream: TcpStream, sec_key: &str) -> std::io::Result<WsConn> {
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept_key(sec_key)
        );
        stream.write_all(resp.as_bytes())?;
        stream.flush()?;
        Ok(WsConn {
            stream,
            frag_opcode: 0,
            frag: Vec::new(),
        })
    }

    /// 读取一条消息；返回 `Ok(None)` 表示连接已关闭/EOF。
    ///
    /// 按 RFC6455 服务端语义处理：校验 RSV 位、强制客户端帧掩码、控制帧须
    /// FIN 且载荷 ≤125、按 FIN 拼接分片数据帧。
    pub fn read_message(&mut self) -> std::io::Result<Option<WsMessage>> {
        loop {
            let mut head = [0u8; 2];
            if !read_exact_or_eof(&mut self.stream, &mut head)? {
                return Ok(None);
            }
            let fin = head[0] & 0x80 != 0;
            let rsv = head[0] & 0x70;
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            if rsv != 0 {
                return Err(invalid("RSV 位必须为 0"));
            }
            if !masked {
                // RFC6455：服务端收到未掩码的客户端帧必须关闭连接。
                return Err(invalid("客户端帧必须掩码"));
            }
            let mut len = (head[1] & 0x7f) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.stream.read_exact(&mut b)?;
                len = u16::from_be_bytes(b) as usize;
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.stream.read_exact(&mut b)?;
                let v = u64::from_be_bytes(b);
                if v > MAX_MESSAGE_SIZE as u64 {
                    return Err(invalid("消息过大"));
                }
                len = v as usize;
            }
            if len > MAX_MESSAGE_SIZE {
                return Err(invalid("消息过大"));
            }
            if opcode >= 0x8 && (!fin || len > 125) {
                // 控制帧必须 FIN 且载荷 ≤125。
                return Err(invalid("控制帧不合法"));
            }

            let mut mask = [0u8; 4];
            self.stream.read_exact(&mut mask)?;
            let mut payload = vec![0u8; len];
            if len > 0 {
                self.stream.read_exact(&mut payload)?;
            }
            for i in 0..len {
                payload[i] ^= mask[i % 4];
            }

            match opcode {
                0x8 => return Ok(Some(WsMessage::Close)),
                0x9 => return Ok(Some(WsMessage::Ping(payload))),
                0xA => return Ok(Some(WsMessage::Pong(payload))),
                0x0 => {
                    // 续帧
                    if self.frag_opcode == 0 {
                        return Err(invalid("未开始分片却收到续帧"));
                    }
                    if self.frag.len() + payload.len() > MAX_MESSAGE_SIZE {
                        return Err(invalid("分片消息过大"));
                    }
                    self.frag.extend_from_slice(&payload);
                    if fin {
                        let op = self.frag_opcode;
                        let data = std::mem::take(&mut self.frag);
                        self.frag_opcode = 0;
                        return Ok(Some(data_message(op, data)));
                    }
                }
                0x1 | 0x2 => {
                    if self.frag_opcode != 0 {
                        return Err(invalid("分片未完成时收到新数据帧"));
                    }
                    if fin {
                        return Ok(Some(data_message(opcode, payload)));
                    }
                    self.frag_opcode = opcode;
                    self.frag = payload;
                }
                // 其它/保留 opcode：忽略。
                _ => {}
            }
        }
    }

    /// 发送文本帧。
    pub fn send_text(&mut self, s: &str) -> std::io::Result<()> {
        self.send_frame(0x1, s.as_bytes())
    }

    /// 发送二进制帧。
    pub fn send_binary(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.send_frame(0x2, data)
    }

    /// 发送 Ping 帧。
    pub fn send_ping(&mut self) -> std::io::Result<()> {
        self.send_frame(0x9, &[])
    }

    /// 发送 Pong 帧（payload 通常回显 Ping 的 payload）。
    pub fn send_pong(&mut self, payload: &[u8]) -> std::io::Result<()> {
        self.send_frame(0xA, payload)
    }

    /// 发送关闭帧。
    pub fn send_close(&mut self) -> std::io::Result<()> {
        self.send_frame(0x8, &[])
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(0x80 | opcode);
        let len = payload.len();
        if len < 126 {
            frame.push(len as u8);
        } else if len < 65536 {
            frame.push(126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }
}

fn read_exact_or_eof(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut read = 0;
    while read < buf.len() {
        match stream.read(&mut buf[read..]) {
            Ok(0) => return Ok(false),
            Ok(n) => read += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// 构造协议错误（读取方据此关闭连接）。
fn invalid(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg)
}

/// 由 opcode + 载荷构造数据消息（文本按 UTF-8 宽松解码）。
fn data_message(opcode: u8, payload: Vec<u8>) -> WsMessage {
    match opcode {
        0x2 => WsMessage::Binary(payload),
        _ => WsMessage::Text(String::from_utf8_lossy(&payload).to_string()),
    }
}
