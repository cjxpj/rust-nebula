//! permessage-deflate（RFC 7692）协商、编解码与拒绝路径的集成测试。
//!
//! 测试用原始 TcpListener 完成握手与帧收发，避免依赖 httpd 内部结构；
//! 压缩/解压助手按 RFC 7692 的“sync flush 去掉 00 00 FF FF 尾”方式构造数据。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use nebula::http_types::{HttpRequest, WsHandler};
use nebula::ws::{self, WsConn, WsMessage};

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 原始 WebSocket 客户端：握手、掩码发送、解析服务端帧。
struct Client {
    sock: TcpStream,
    buf: Vec<u8>,
    head: String,
}

impl Client {
    fn connect(port: u16, path: &str, extensions: Option<&str>) -> Client {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut req = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n"
        );
        if let Some(ext) = extensions {
            req.push_str(&format!("Sec-WebSocket-Extensions: {ext}\r\n"));
        }
        req.push_str("\r\n");
        sock.write_all(req.as_bytes()).unwrap();
        sock.flush().unwrap();
        let mut client = Client {
            sock,
            buf: Vec::new(),
            head: String::new(),
        };
        client.head = client.read_head();
        assert!(
            client.head.starts_with("HTTP/1.1 101"),
            "握手失败：{}",
            client.head
        );
        client
    }

    fn read_head(&mut self) -> String {
        loop {
            if let Some(pos) = find(&self.buf, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&self.buf[..pos]).to_string();
                self.buf.drain(..pos + 4);
                return head;
            }
            let mut tmp = [0u8; 1024];
            let n = self.sock.read(&mut tmp).expect("读取握手响应失败");
            assert!(n > 0, "握手响应未完整即断开");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    fn fill(&mut self, n: usize) {
        while self.buf.len() < n {
            let mut tmp = [0u8; 4096];
            let k = self.sock.read(&mut tmp).expect("读取帧失败");
            assert!(k > 0, "等待帧时连接断开");
            self.buf.extend_from_slice(&tmp[..k]);
        }
    }

    fn read_n(&mut self, n: usize) -> Vec<u8> {
        self.fill(n);
        self.buf.drain(..n).collect()
    }

    /// 发送一帧；rsv1 表示压缩消息首帧，fin 控制分片结束。
    fn send_frame(&mut self, opcode: u8, rsv1: bool, fin: bool, payload: &[u8]) {
        const MASK: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push((if fin { 0x80 } else { 0 }) | (if rsv1 { 0x40 } else { 0 }) | opcode);
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else if len < 65536 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&MASK);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ MASK[i % 4]));
        self.sock.write_all(&frame).unwrap();
        self.sock.flush().unwrap();
    }

    fn send_close(&mut self) {
        self.send_frame(0x8, false, true, &1000u16.to_be_bytes());
    }

    /// 读取服务端一帧；服务端帧必须不掩码、不得使用 RSV2/RSV3。
    fn read_frame(&mut self) -> (u8, bool, Vec<u8>) {
        let head = self.read_n(2);
        let b0 = head[0];
        let b1 = head[1];
        assert_eq!(b0 & 0x30, 0, "服务端帧不应设置 RSV2/RSV3");
        assert_eq!(b1 & 0x80, 0, "服务端帧不应掩码");
        let rsv1 = b0 & 0x40 != 0;
        let opcode = b0 & 0x0f;
        let mut len = (b1 & 0x7f) as usize;
        if len == 126 {
            let b = self.read_n(2);
            len = u16::from_be_bytes([b[0], b[1]]) as usize;
        } else if len == 127 {
            let b = self.read_n(8);
            let mut a = [0u8; 8];
            a.copy_from_slice(&b);
            len = u64::from_be_bytes(a) as usize;
        }
        (opcode, rsv1, self.read_n(len))
    }
}

/// 在 127.0.0.1:0 起一个只服务单连接的“裸” WebSocket 服务端。
///
/// 先消费 HTTP 请求头再交给 WsConn::accept_with_deflate，与 httpd 的行为一致；
/// 若不消费，残留的请求字节会让后续 close 触发 RST。
fn spawn_ws<T, F>(deflate: bool, max_message: usize, handler: F) -> (u16, thread::JoinHandle<T>)
where
    T: Send + 'static,
    F: FnOnce(&mut WsConn) -> T + Send + 'static,
{
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut head = Vec::new();
        let mut tmp = [0u8; 256];
        while find(&head, b"\r\n\r\n").is_none() {
            let n = stream.read(&mut tmp).expect("读取握手请求失败");
            assert!(n > 0, "握手请求不完整");
            head.extend_from_slice(&tmp[..n]);
        }
        let mut conn = WsConn::accept_with_deflate(stream, KEY, None, max_message, deflate)
            .expect("WsConn 握手失败");
        handler(&mut conn)
    });
    (port, handle)
}

/// 按 RFC 7692 构造一条压缩消息：raw deflate + sync flush，并去掉 00 00 FF FF。
fn deflate_raw(data: &[u8]) -> Vec<u8> {
    let mut c = Compress::new(Compression::fast(), false);
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    let mut pos = 0;
    let mut idle = 0;
    loop {
        let before_in = c.total_in();
        let before_out = c.total_out();
        let status = c
            .compress(&data[pos..], &mut buf, FlushCompress::Sync)
            .expect("压缩失败");
        let consumed = (c.total_in() - before_in) as usize;
        let produced = (c.total_out() - before_out) as usize;
        pos += consumed;
        out.extend_from_slice(&buf[..produced]);
        if status == Status::StreamEnd {
            break;
        }
        if consumed == 0 {
            idle += 1;
            // sync flush 后可能还会再吐一个空块；避免空输入时无限循环。
            if idle > 2 {
                break;
            }
        } else {
            idle = 0;
        }
        if pos == data.len() && produced == 0 {
            break;
        }
    }
    assert!(
        out.len() >= 4 && out[out.len() - 4..] == [0x00, 0x00, 0xff, 0xff],
        "缺少 sync flush 尾巴：{:?}",
        &out[out.len().saturating_sub(8)..]
    );
    out.truncate(out.len() - 4);
    out
}

/// 解析服务端压缩消息：补回 00 00 FF FF 后用 raw inflate 解压。
fn inflate_raw(data: &[u8]) -> Vec<u8> {
    let mut input = data.to_vec();
    input.extend_from_slice(&[0x00, 0x00, 0xff, 0xff]);
    let mut d = Decompress::new(false);
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    let mut pos = 0;
    loop {
        let before_in = d.total_in();
        let before_out = d.total_out();
        let status = d
            .decompress(&input[pos..], &mut buf, FlushDecompress::Sync)
            .expect("解压失败");
        let consumed = (d.total_in() - before_in) as usize;
        let produced = (d.total_out() - before_out) as usize;
        pos += consumed;
        out.extend_from_slice(&buf[..produced]);
        if status == Status::StreamEnd {
            break;
        }
        if pos == input.len() && produced == 0 {
            break;
        }
        assert!(
            consumed > 0 || produced > 0,
            "解压器没有进展（pos={pos}, len={}）",
            input.len()
        );
    }
    out
}

#[test]
fn handshake_negotiation_response() {
    let (port, server) = spawn_ws(true, 64 * 1024, |conn| {
        assert!(conn.uses_deflate(), "协商成功后 uses_deflate 应为 true");
    });
    let client = Client::connect(
        port,
        "/ws",
        Some("permessage-deflate; client_max_window_bits"),
    );
    let expected = format!("Sec-WebSocket-Extensions: {}", ws::DEFLATE_RESPONSE);
    assert!(
        client.head.contains(&expected),
        "协商成功应返回固定扩展响应：\n{}",
        client.head
    );
    server.join().unwrap();

    let (port, server) = spawn_ws(false, 64 * 1024, |conn| {
        assert!(!conn.uses_deflate(), "未协商时 uses_deflate 应为 false");
    });
    let client = Client::connect(port, "/ws", Some("permessage-deflate"));
    assert!(
        !client
            .head
            .to_ascii_lowercase()
            .contains("sec-websocket-extensions"),
        "未开启压缩时不得回扩展头：\n{}",
        client.head
    );
    server.join().unwrap();
}

#[test]
fn accepts_deflate_parser_rules() {
    assert!(ws::accepts_deflate("permessage-deflate"));
    assert!(ws::accepts_deflate(
        "PerMessage-Deflate; server_no_context_takeover; client_no_context_takeover"
    ));
    assert!(ws::accepts_deflate(
        "permessage-deflate; client_max_window_bits"
    ));
    assert!(ws::accepts_deflate(
        "permessage-deflate; client_max_window_bits=15"
    ));
    // 服务端无法满足 server_max_window_bits、未知参数、非法窗口值：安全忽略该条提议。
    assert!(!ws::accepts_deflate(
        "permessage-deflate; server_max_window_bits=10"
    ));
    assert!(!ws::accepts_deflate(
        "permessage-deflate; client_max_window_bits=16"
    ));
    assert!(!ws::accepts_deflate("permessage-deflate; unknown_param=1"));
    assert!(!ws::accepts_deflate("x-webkit-deflate-frame"));
    // 多个扩展中只要有一条可接受即可。
    assert!(ws::accepts_deflate("x-other; a=b, permessage-deflate"));
}

#[test]
fn compressed_text_is_inflated_and_echoed() {
    let text = "压缩测试-".repeat(600);
    let expected = text.clone();
    let (port, server) = spawn_ws(true, 1024 * 1024, move |conn| {
        match conn
            .read_message()
            .unwrap_or_else(|e| panic!("读消息失败：{e}"))
        {
            Some(WsMessage::Text(t)) => assert_eq!(t, expected, "解压后的文本应与原文一致"),
            other => panic!("期望文本消息，得到 {other:?}"),
        }
        conn.send_text(&expected).unwrap();
        let _ = conn.read_message();
        conn.send_close().unwrap();
    });
    let mut client = Client::connect(port, "/ws", Some("permessage-deflate"));
    let compressed = deflate_raw(text.as_bytes());
    assert!(
        compressed.len() < text.len() / 4,
        "测试数据应显著压缩（{} -> {}）",
        text.len(),
        compressed.len()
    );
    client.send_frame(0x1, true, true, &compressed);
    let (opcode, rsv1, payload) = client.read_frame();
    assert_eq!(opcode, 0x1, "回显应为文本帧");
    assert!(rsv1, "达到阈值的回显文本应压缩");
    assert_eq!(inflate_raw(&payload), text.as_bytes());
    client.send_close();
    let (opcode, _, _) = client.read_frame();
    assert_eq!(opcode, 0x8, "关闭应回关闭帧");
    server.join().unwrap();
}

#[test]
fn fragmented_compressed_message_is_reassembled() {
    let text = "分片压缩消息-".repeat(300);
    let expected = text.clone();
    let (port, server) = spawn_ws(true, 1024 * 1024, move |conn| {
        match conn
            .read_message()
            .unwrap_or_else(|e| panic!("读消息失败：{e}"))
        {
            Some(WsMessage::Text(t)) => assert_eq!(t, expected, "分片重组后应还原完整文本"),
            other => panic!("期望文本消息，得到 {other:?}"),
        }
    });
    let mut client = Client::connect(port, "/ws", Some("permessage-deflate"));
    let compressed = deflate_raw(text.as_bytes());
    let mid = compressed.len() / 2;
    // 压缩标志只在消息首帧，续帧 RSV1 必须为 0。
    client.send_frame(0x1, true, false, &compressed[..mid]);
    client.send_frame(0x0, false, true, &compressed[mid..]);
    server.join().unwrap();
}

#[test]
fn rsv1_without_negotiation_is_protocol_error() {
    let (port, server) = spawn_ws(false, 64 * 1024, |conn| match conn.read_message() {
        Err(e) => e.close_code(),
        Ok(_) => panic!("未协商压缩时 RSV1 必须被拒绝"),
    });
    let mut client = Client::connect(port, "/ws", None);
    client.send_frame(0x1, true, true, b"hello");
    assert_eq!(server.join().unwrap(), 1002);
}

#[test]
fn rsv1_on_control_frame_is_protocol_error() {
    let (port, server) = spawn_ws(true, 64 * 1024, |conn| match conn.read_message() {
        Err(e) => e.close_code(),
        Ok(_) => panic!("控制帧带 RSV1 必须被拒绝"),
    });
    let mut client = Client::connect(port, "/ws", Some("permessage-deflate"));
    client.send_frame(0x9, true, true, b"ping");
    assert_eq!(server.join().unwrap(), 1002);
}

#[test]
fn compressed_bomb_is_rejected_with_1009() {
    // 2 MiB 全零压缩后只有约 2 KiB，解压后与压缩数据之比远超 32 倍。
    let zeros = vec![0u8; 2 * 1024 * 1024];
    let bomb = deflate_raw(&zeros);
    assert!(bomb.len() * 32 < zeros.len());
    let (port, server) = spawn_ws(true, ws::max_message_bytes(), |conn| {
        match conn.read_message() {
            Err(e) => e.close_code(),
            Ok(_) => panic!("压缩炸弹应被拒绝"),
        }
    });
    let mut client = Client::connect(port, "/ws", Some("permessage-deflate"));
    client.send_frame(0x2, true, true, &bomb);
    assert_eq!(server.join().unwrap(), 1009, "压缩比异常应关闭 1009");

    // 解压后超过 max_message 同样关闭 1009。
    let (port, server) = spawn_ws(true, 4096, |conn| match conn.read_message() {
        Err(e) => e.close_code(),
        Ok(_) => panic!("解压后超限应被拒绝"),
    });
    let mut client = Client::connect(port, "/ws", Some("permessage-deflate"));
    let over = deflate_raw(&vec![0u8; 8192]);
    client.send_frame(0x2, true, true, &over);
    assert_eq!(
        server.join().unwrap(),
        1009,
        "解压后超过 max_message 应关闭 1009"
    );
}

#[test]
fn small_messages_are_not_compressed() {
    let (port, server) = spawn_ws(true, 64 * 1024, |conn| {
        conn.send_text("hello").unwrap();
        conn.send_binary(&vec![0u8; 300]).unwrap();
        let _ = conn.read_message();
        conn.send_close().unwrap();
    });
    let mut client = Client::connect(port, "/ws", Some("permessage-deflate"));
    let (opcode, rsv1, payload) = client.read_frame();
    assert_eq!(opcode, 0x1);
    assert!(!rsv1, "低于 256 字节的文本不应压缩");
    assert_eq!(payload, b"hello");
    let (opcode, rsv1, payload) = client.read_frame();
    assert_eq!(opcode, 0x2);
    assert!(rsv1, "达到阈值的二进制应压缩");
    assert_eq!(inflate_raw(&payload), vec![0u8; 300]);
    client.send_close();
    let (opcode, _, _) = client.read_frame();
    assert_eq!(opcode, 0x8);
    server.join().unwrap();
}

#[test]
fn settings_switch_keeps_extension_disabled_by_default() {
    nebula::init();
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let routes = nebula::httpd::routes();
    let handler: WsHandler = Arc::new(|_conn: WsConn, _req: &HttpRequest| {});
    // 即使路由显式允许，settings::WS_DEFLATE=false（默认）也不得协商。
    routes.register_ws_full("/ws", handler, Vec::new(), true);
    let srv = nebula::httpd::create(&format!("127.0.0.1:{port}"), routes);
    srv.start().unwrap();
    thread::sleep(Duration::from_millis(200));

    let client = Client::connect(port, "/ws", Some("permessage-deflate"));
    assert!(
        !client
            .head
            .to_ascii_lowercase()
            .contains("sec-websocket-extensions"),
        "默认关闭时响应不得包含扩展头：\n{}",
        client.head
    );
    drop(client);
    srv.close();
}
