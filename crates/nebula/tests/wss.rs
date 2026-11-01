use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nebula::{dic_run, init, NebulaDic};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "nebula_wss_test_{}_{}_{}",
        std::process::id(),
        tag,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_ready(addr: &str) {
    for _ in 0..100 {
        if TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("TLS 服务器未在超时内监听 {addr}");
}

fn client_config(cert_path: &Path) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_file(cert_path).unwrap())
        .unwrap();
    Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 客户端→服务端帧（RFC6455 要求客户端必须掩码）。
fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    const MASK: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
    let mut f = Vec::new();
    f.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        f.push(0x80 | len as u8);
    } else if len < 65536 {
        f.push(0x80 | 126);
        f.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        f.push(0x80 | 127);
        f.extend_from_slice(&(len as u64).to_be_bytes());
    }
    f.extend_from_slice(&MASK);
    for (i, b) in payload.iter().enumerate() {
        f.push(b ^ MASK[i % 4]);
    }
    f
}

struct WssClient {
    tls: StreamOwned<ClientConnection, TcpStream>,
    buf: Vec<u8>,
}

impl WssClient {
    fn connect(addr: &str, cert: &Path) -> WssClient {
        let cfg = client_config(cert);
        let tcp = TcpStream::connect(addr).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let conn = ClientConnection::new(cfg, ServerName::try_from("localhost").unwrap()).unwrap();
        let mut tls = StreamOwned::new(conn, tcp);
        tls.write_all(
            b"GET /wss HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .unwrap();
        tls.flush().unwrap();
        let mut client = WssClient {
            tls,
            buf: Vec::new(),
        };
        let head = client.read_header();
        assert!(
            head.starts_with("HTTP/1.1 101"),
            "TLS WebSocket 握手失败：{head}"
        );
        assert!(
            head.to_ascii_lowercase().contains("sec-websocket-accept:"),
            "握手缺少 Accept 头：{head}"
        );
        client
    }

    fn fill(&mut self) -> bool {
        let mut tmp = [0u8; 4096];
        match self.tls.read(&mut tmp) {
            Ok(0) => false,
            Ok(n) => {
                self.buf.extend_from_slice(&tmp[..n]);
                true
            }
            Err(_) => false,
        }
    }

    fn read_header(&mut self) -> String {
        loop {
            if let Some(p) = find_sub(&self.buf, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&self.buf[..p + 4]).to_string();
                self.buf.drain(..p + 4);
                return head;
            }
            assert!(self.fill(), "握手过程中连接断开");
        }
    }

    fn parse_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        if self.buf.len() < 2 {
            return None;
        }
        let masked = self.buf[1] & 0x80 != 0;
        let code = self.buf[1] & 0x7f;
        let (hdr, len) = if code < 126 {
            (2usize, code as usize)
        } else if code == 126 {
            if self.buf.len() < 4 {
                return None;
            }
            (4, u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize)
        } else {
            if self.buf.len() < 10 {
                return None;
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.buf[2..10]);
            (10, u64::from_be_bytes(b) as usize)
        };
        let mask_len = if masked { 4 } else { 0 };
        let total = hdr + mask_len + len;
        if self.buf.len() < total {
            return None;
        }
        let opcode = self.buf[0] & 0x0f;
        let mut payload = self.buf[hdr + mask_len..total].to_vec();
        if masked {
            let mask = self.buf[hdr..hdr + 4].to_vec();
            for i in 0..len {
                payload[i] ^= mask[i % 4];
            }
        }
        self.buf.drain(..total);
        Some((opcode, payload))
    }

    fn read_frame(&mut self) -> (u8, Vec<u8>) {
        loop {
            if let Some(f) = self.parse_frame() {
                return f;
            }
            assert!(self.fill(), "等待帧时连接断开");
        }
    }

    fn send(&mut self, opcode: u8, payload: &[u8]) {
        self.tls
            .write_all(&client_frame(opcode, payload))
            .unwrap();
        self.tls.flush().unwrap();
    }
}

#[test]
fn wss_echo_over_tls() {
    init();
    let dir = temp_dir("echo");
    let CertifiedKey { cert, key_pair } =
        generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();

    let handler = dir.join("handler.n");
    std::fs::write(
        &handler,
        "\n[内部]连接成功\nok\n\n[函数]消息\n收到：%参数1%\n",
    )
    .unwrap();

    let port = free_port();
    let src = format!(
        "ws:$创建WS /wss {}$\ntls:$创建TLS服务器 127.0.0.1:{}$\ncert:$tls.加载证书 {} {}$\nstart:$tls.启动$\n%ws.访问路径%|%cert%|%start%\n",
        handler.to_string_lossy().replace('\\', "/"),
        port,
        cert_path.to_string_lossy().replace('\\', "/"),
        key_path.to_string_lossy().replace('\\', "/"),
    );
    let dic_path = dir.join("server.n");
    std::fs::write(&dic_path, src).unwrap();
    let dic = NebulaDic::from_file(dic_path.to_str().unwrap()).unwrap();
    let out = dic_run(&dic, "main");
    assert!(out.contains("|true|true"), "启动输出不符合预期：{out}");
    let addr = format!("127.0.0.1:{port}");
    wait_ready(&addr);

    let mut client = WssClient::connect(&addr, &cert_path);
    let (op, payload) = client.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&payload), "ok");

    client.send(0x1, "你好".as_bytes());
    let (op, payload) = client.read_frame();
    assert_eq!(op, 0x1, "回显应为文本帧");
    assert_eq!(String::from_utf8_lossy(&payload), "收到：你好");

    client.send(0x9, b"hi");
    let (op, payload) = client.read_frame();
    assert_eq!(op, 0xA, "Ping 应返回 Pong");
    assert_eq!(payload, b"hi");

    client.send(0x8, &1000u16.to_be_bytes());
    let (op, payload) = client.read_frame();
    assert_eq!(op, 0x8, "关闭帧应被回显");
    assert_eq!(
        u16::from_be_bytes([payload[0], payload[1]]),
        1000,
        "关闭码应保持一致"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
