use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula::net::http::http_types::{RouteRegistry, WsHandler};
use nebula::runtime::core::inputs::{Args, DicInputs};
use nebula::runtime::core::model::{BuildValue, SingleValue};
use nebula::runtime::core::value::DicVal;
use nebula::{dic_run, NebulaDic, Value};
use nebula::builtins as funcs;
use nebula::net::http as httpd;
use nebula::net::ws;

fn s(x: &str) -> Value {
    Value::Str(x.to_string())
}

fn inputs(list: Vec<Value>) -> DicInputs {
    DicInputs::new(
        Arc::new(BuildValue::new()),
        DicVal::new(),
        Args { list },
        Arc::new(SingleValue::new()),
    )
}

/// 调用 WS 客户端对象的方法（监听 / 设置变量 / 启动 …）。
fn call_method(obj: &Value, method: &str, args: &[&str]) -> Value {
    let Value::Class(cls) = obj else {
        panic!("不是对象");
    };
    let f = cls
        .fn_map
        .get(method)
        .unwrap_or_else(|| panic!("缺少方法 {method}"));
    let mut list = vec![s(method)];
    list.extend(args.iter().map(|a| s(a)));
    let mut d = inputs(list);
    (f)(&mut d).unwrap_or_else(|e| panic!("{method} 失败：{}", e.message))
}

/// 取一个空闲端口（绑定后释放；有小概率被抢占，测试用足够）。
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn close_code(payload: &[u8]) -> Option<u16> {
    if payload.len() >= 2 {
        Some(u16::from_be_bytes([payload[0], payload[1]]))
    } else {
        None
    }
}

/// 发起一次原始 WebSocket 握手并返回响应头（用于断言拒绝分支）。
fn raw_handshake(port: u16, path: &str, protocol: &str) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {}\r\n\r\n",
        path, port, protocol
    );
    sock.write_all(req.as_bytes()).unwrap();
    sock.flush().unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        if find_sub(&buf, b"\r\n\r\n").is_some() {
            return String::from_utf8_lossy(&buf).to_string();
        }
        let n = sock.read(&mut tmp).unwrap();
        assert!(n > 0, "握手过程中连接断开");
        buf.extend_from_slice(&tmp[..n]);
    }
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

struct TestClient {
    sock: TcpStream,
    buf: Vec<u8>,
}

impl TestClient {
    fn connect(port: u16, path: &str) -> TestClient {
        Self::connect_with_headers(port, path, &[]).0
    }

    fn connect_with_headers(port: u16, path: &str, extra: &[(&str, &str)]) -> (TestClient, String) {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n",
            path, port
        );
        for (k, v) in extra {
            req.push_str(&format!("{}: {}\r\n", k, v));
        }
        req.push_str("\r\n");
        sock.write_all(req.as_bytes()).unwrap();
        sock.flush().unwrap();
        let mut c = TestClient {
            sock,
            buf: Vec::new(),
        };
        let head = c.read_header();
        assert!(head.contains("101"), "握手未返回 101：{}", head);
        assert!(
            head.to_ascii_lowercase().contains("sec-websocket-accept:"),
            "握手缺少 Accept 头：{}",
            head
        );
        (c, head)
    }

    fn fill(&mut self) -> bool {
        let mut tmp = [0u8; 4096];
        match self.sock.read(&mut tmp) {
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

    /// 从缓冲解析一帧；数据不足返回 None。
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
        self.sock.write_all(&client_frame(opcode, payload)).unwrap();
        self.sock.flush().unwrap();
    }

    fn send_text(&mut self, t: &str) {
        self.send(0x1, t.as_bytes());
    }
}

#[test]
fn ws_subprotocol_negotiation_and_rejection() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_proto_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dic = dir.join("server.n");
    std::fs::write(&dic, "\n[内部]连接成功\nok\n").unwrap();

    let port = free_port();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![
        s("创建WS"),
        s("/proto"),
        s(&dic.to_string_lossy()),
        Value::Bool(true),
        Value::list(vec![s("chat"), s("superchat")]),
    ]);
    let _obj = (f.func)(&mut d).expect("create_ws 失败");
    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let (mut c, head) = TestClient::connect_with_headers(
        port,
        "/proto",
        &[("Sec-WebSocket-Protocol", "superchat, chat")],
    );
    let lower = head.to_ascii_lowercase();
    assert!(
        lower.contains("sec-websocket-protocol: chat"),
        "未协商服务端优先的子协议：{}",
        head
    );
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&payload), "ok");

    let rejected = raw_handshake(port, "/proto", "other");
    assert!(
        rejected.starts_with("HTTP/1.1 400"),
        "不支持的子协议应拒绝：{}",
        rejected
    );
    srv.close();
}

#[test]
fn ws_close_code_is_echoed_and_bad_utf8_closes_1007() {
    nebula::init();
    let (port, srv) = start_ws_server("/codes", "\n[内部]连接成功\nhi\n", "codes");

    let mut c = TestClient::connect(port, "/codes");
    let (op, _) = c.read_frame();
    assert_eq!(op, 0x1);
    let mut close_payload = 4000u16.to_be_bytes().to_vec();
    close_payload.extend_from_slice(b"bye");
    c.send(0x8, &close_payload);
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x8, "客户端关闭应回关闭帧");
    assert_eq!(close_code(&payload), Some(4000), "关闭码应回显");

    let mut bad = TestClient::connect(port, "/codes");
    let (op, _) = bad.read_frame();
    assert_eq!(op, 0x1);
    bad.send(0x1, &[0xff, 0xfe]);
    let (op, payload) = bad.read_frame();
    assert_eq!(op, 0x8, "非法 UTF-8 应回关闭帧");
    assert_eq!(
        close_code(&payload),
        Some(1007),
        "非法 UTF-8 关闭码应为 1007"
    );
    srv.close();
}

#[test]
fn ws_oversized_message_closes_1009() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut hdr = Vec::new();
        let mut tmp = [0u8; 1024];
        while find_sub(&hdr, b"\r\n\r\n").is_none() {
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0);
            hdr.extend_from_slice(&tmp[..n]);
        }
        let mut conn =
            ws::WsConn::accept_with(stream, "dGhlIHNhbXBsZSBub25jZQ==", None, 1024).unwrap();
        let err = conn.read_message().expect_err("超限消息应报错");
        match err {
            ws::WsError::Protocol { code, .. } => assert_eq!(code, 1009),
            other => panic!("错误类型异常：{:?}", other),
        }
        conn.send_close_with(1009, "too large").unwrap();
    });

    let mut c = TestClient::connect(port, "/");
    c.send_text(&"x".repeat(1025));
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x8, "超限消息应回关闭帧");
    assert_eq!(close_code(&payload), Some(1009));
    server.join().unwrap();
}

#[test]
fn accept_key_matches_rfc6455_vector() {
    assert_eq!(
        ws::accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn is_upgrade_detects_websocket_header() {
    let mut h = HashMap::new();
    h.insert("upgrade".to_string(), "WebSocket".to_string());
    h.insert("connection".to_string(), "Upgrade".to_string());
    assert!(
        ws::is_upgrade(&h),
        "大小写应不敏感（Connection 含 upgrade）"
    );

    let mut only_upgrade = HashMap::new();
    only_upgrade.insert("upgrade".to_string(), "websocket".to_string());
    assert!(
        !ws::is_upgrade(&only_upgrade),
        "缺少 Connection 不应判定为升级"
    );

    let mut tok = HashMap::new();
    tok.insert("upgrade".to_string(), "websocket".to_string());
    tok.insert("connection".to_string(), "keep-alive, Upgrade".to_string());
    assert!(ws::is_upgrade(&tok), "Connection 多令牌应识别 upgrade");

    h.insert("upgrade".to_string(), "h2c".to_string());
    assert!(!ws::is_upgrade(&h));

    assert!(!ws::is_upgrade(&HashMap::new()));
}

#[test]
fn ws_conn_frame_roundtrip_all_opcodes_and_lengths() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut hdr = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp).unwrap();
            if n == 0 {
                break;
            }
            hdr.extend_from_slice(&tmp[..n]);
            if find_sub(&hdr, b"\r\n\r\n").is_some() {
                break;
            }
        }
        let mut conn = ws::WsConn::accept(stream, "dGhlIHNhbXBsZSBub25jZQ==").unwrap();

        let mut kinds = Vec::new();
        let mut lens = Vec::new();
        for _ in 0..9 {
            match conn.read_message().unwrap() {
                Some(m) => {
                    let (k, l) = match &m {
                        ws::WsMessage::Text(t) => ("t", t.len()),
                        ws::WsMessage::Binary(b) => ("b", b.len()),
                        ws::WsMessage::Ping(b) => ("i", b.len()),
                        ws::WsMessage::Pong(b) => ("o", b.len()),
                        ws::WsMessage::Close(_) => ("c", 0),
                    };
                    kinds.push(k.to_string());
                    lens.push(l);
                }
                None => break,
            }
        }
        conn.send_text(&"z".repeat(65536)).unwrap();
        (kinds, lens)
    });

    let mut c = TestClient::connect(port, "/");
    c.send(0x1, b"hello");
    c.send(0x2, b"bin");
    c.send(0x1, &[b'a'; 125]);
    c.send(0x1, &[b'b'; 126]);
    c.send(0x1, &vec![b'c'; 65535]);
    c.send(0x1, &vec![b'd'; 65536]);
    c.send(0x9, b"pp");
    c.send(0xA, b"pp");
    c.send(0x8, b"");

    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1, "回发应为文本帧");
    assert_eq!(payload.len(), 65536, "服务端 65536 字节应走 127 长度分支");

    let (kinds, lens) = server.join().unwrap();
    assert_eq!(kinds, vec!["t", "b", "t", "t", "t", "t", "i", "o", "c"]);
    assert_eq!(lens, vec![5, 3, 125, 126, 65535, 65536, 2, 2, 0]);
}

#[test]
fn route_registry_ws_exact_prefix_and_unregister() {
    let r = RouteRegistry::default();
    let h: WsHandler = Arc::new(|_c, _r| {});
    r.register_ws("/a", h.clone());
    r.register_ws("/pfx/*", h.clone());

    assert!(r.find_ws("/a").is_some(), "精确匹配");
    assert!(r.find_ws("/pfx/1").is_some(), "前缀匹配（*）");
    assert!(r.find_ws("/pfx/x/y").is_some(), "前缀匹配多级");
    assert!(r.find_ws("/missing").is_none());

    r.unregister_ws("/a");
    assert!(r.find_ws("/a").is_none(), "注销后不应命中");
    assert!(r.find_ws("/pfx/1").is_some(), "注销不应影响其它路由");
}

#[test]
fn create_ws_validates_arguments_and_returns_object() {
    nebula::init();
    let f = funcs::get_func("创建WS").expect("create_ws 未注册");

    let mut d = inputs(vec![s("创建WS"), s(""), s("x.n")]);
    assert!((f.func)(&mut d).is_err(), "空访问路径应报错");

    let mut d = inputs(vec![s("创建WS"), s("/wsx"), s("")]);
    assert!((f.func)(&mut d).is_err(), "空词库路径应报错");

    let mut d = inputs(vec![s("创建WS"), s("ws_test_path"), s("x.n")]);
    let out = (f.func)(&mut d).expect("create_ws 正常路径应成功");
    let Value::Class(cls) = out else {
        panic!("create_ws 应返回对象");
    };
    match cls.local_value.get("访问路径") {
        Some(Value::Str(p)) => assert_eq!(p, "/ws_test_path", "访问路径应自动补前导 /"),
        other => panic!("访问路径异常：{:?}", other),
    }
    match cls.local_value.get("跨域") {
        Some(Value::Bool(b)) => assert!(b, "跨域默认应为 true"),
        other => panic!("跨域异常：{:?}", other),
    }
    for m in [
        "设置跨域",
        "监听",
        "设置访问路径",
        "设置子协议",
        "设置变量",
        "设置心跳",
    ] {
        assert!(cls.fn_map.contains_key(m), "缺少方法：{}", m);
    }

    let mut d = inputs(vec![
        s("创建WS"),
        s("/badproto"),
        s("x.n"),
        Value::Bool(true),
        s("bad token"),
    ]);
    assert!((f.func)(&mut d).is_err(), "非法子协议应报错");
}

/// 旧的 WS 前缀操作函数已移除：统一改走连接对象方法，只保留 WS连接 / WS广播。
#[test]
fn ws_prefixed_operation_functions_are_removed() {
    nebula::init();
    for name in ["WS发送", "WS断开", "WS等待", "WS请求", "WSPing"] {
        assert!(funcs::get_func(name).is_none(), "{name} 应已移除");
    }
    assert!(funcs::get_func("WS连接").is_some(), "WS连接 应保留");
    assert!(funcs::get_func("WS广播").is_some(), "WS广播 应保留");
}

#[test]
fn create_ws_server_end_to_end() {
    nebula::init();

    let dir = std::env::temp_dir().join(format!("nebula_ws_e2e_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bye = dir.join("bye.txt");
    let dic = dir.join("server.n");
    std::fs::write(
        &dic,
        format!(
            "\n[内部]连接成功\n欢迎\n\n[内部]断开连接\n$写文件 {} bye$\n\n[函数]消息\n收到：%参数1%\n",
            bye.to_string_lossy()
        ),
    )
    .unwrap();

    let port = free_port();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![s("创建WS"), s("/e2e"), s(&dic.to_string_lossy())]);
    let _ws_obj = (f.func)(&mut d).expect("create_ws 失败");

    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut c = TestClient::connect(port, "/e2e");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "欢迎");

    c.send_text("你好");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "收到：你好");

    c.send(0x2, "你好".as_bytes());
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&p),
        "收到：你好",
        "二进制消息应经 `消息` 函数分发"
    );

    c.send(0x9, b"hb");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0xA, "Ping 应回 Pong");
    assert_eq!(p, b"hb");

    c.send(0x8, b"");
    let mut disconnected = false;
    for _ in 0..30 {
        if bye.is_file() {
            disconnected = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(disconnected, "断开时服务端未执行 [内部]断开连接 触发词");

    srv.close();
}

/// `$创建WS` 第 2 参支持函数值：每条消息调用该函数，输出即回帧。
#[test]
fn create_ws_accepts_function_value() {
    nebula::init();
    let port = free_port();
    let d = NebulaDic::from_text(
        "ws_func.n",
        "\n[f]main\n$创建WS /fws_func %函数@处理%$\n\n[函数]处理 文本\n收到：%文本%|%ws.旧%|%类型%\n$ws.设置变量 旧 %文本%$\n",
    );
    dic_run(&d, "main");

    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut c = TestClient::connect(port, "/fws_func");
    c.send_text("甲");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "收到：甲||文本消息");

    c.send_text("乙");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&p),
        "收到：乙|甲|文本消息",
        "同一连接的 ws 变量应跨消息保留"
    );

    c.send(0x2, "丙".as_bytes());
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&p),
        "收到：丙|乙|二进制消息",
        "二进制消息也应调用函数值"
    );

    c.send(0x8, b"");
    srv.close();
}

/// `设置心跳` 开启后，对端不回 Pong 的连接应在超时后收到 1001。
#[test]
fn create_ws_heartbeat_closes_unresponsive_client() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_hb_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dic = dir.join("server.n");
    std::fs::write(&dic, "\n[内部]连接成功\nok\n").unwrap();

    let port = free_port();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![s("创建WS"), s("/hb"), s(&dic.to_string_lossy())]);
    let obj = (f.func)(&mut d).expect("create_ws 失败");
    call_method(&obj, "设置心跳", &["200", "400"]);

    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut c = TestClient::connect(port, "/hb");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "ok");

    let payload = loop {
        let (op, payload) = c.read_frame();
        if op == 0x8 {
            break payload;
        }
    };
    assert_eq!(close_code(&payload), Some(1001), "心跳超时应发 1001");

    srv.close();
}

/// 会话词库里的 `$ws.断开连接$` 应关闭当前连接（与引擎注入的 `$断开连接$` 等价）。
#[test]
fn ws_session_object_closes_connection() {
    nebula::init();
    let (port, srv) = start_ws_server("/bye_cmd", "\n[函数]消息\n$ws.断开连接$\n", "bye_cmd");
    let mut c = TestClient::connect(port, "/bye_cmd");
    c.send_text("bye");
    let (op, _payload) = c.read_frame();
    assert_eq!(op, 0x8, "服务端应回关闭帧");
    srv.close();
}

/// 在指定路径上启动一个 create_ws 服务端（返回监听端口与服务器句柄）。
fn start_ws_server(path: &str, dic_content: &str, tag: &str) -> (u16, Arc<httpd::HttpServer>) {
    let dir = std::env::temp_dir().join(format!("nebula_ws_{}_{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dic = dir.join("server.n");
    std::fs::write(&dic, dic_content).unwrap();

    let port = free_port();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![s("创建WS"), s(path), s(&dic.to_string_lossy())]);
    let _obj = (f.func)(&mut d).expect("create_ws 失败");
    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    (port, srv)
}

/// ws_connect 应能连上服务端并返回带 发送 / 断开连接 方法的句柄对象。
#[test]
fn ws_client_connect_returns_handle() {
    nebula::init();
    let (port, srv) = start_ws_server("/cli_ok", "\n[内部]连接成功\nwelcome\n", "conn");

    let conn = funcs::get_func("WS连接").expect("ws_connect 未注册");
    let mut d = inputs(vec![
        s("WS连接"),
        s(&format!("ws://127.0.0.1:{}/cli_ok", port)),
    ]);
    let obj = (conn.func)(&mut d).expect("ws_connect 失败");
    let Value::Class(cls) = obj else {
        panic!("ws_connect 应返回对象");
    };
    assert!(cls.fn_map.contains_key("发送"));
    assert!(cls.fn_map.contains_key("断开连接"));
    assert!(cls.fn_map.contains_key("监听"));
    assert!(cls.fn_map.contains_key("设置变量"));
    assert!(cls.fn_map.contains_key("设置心跳"));
    assert!(cls.fn_map.contains_key("启动"));
    match cls.local_value.get("地址") {
        Some(Value::Str(a)) => assert!(a.contains("/cli_ok")),
        other => panic!("地址异常：{:?}", other),
    }

    srv.close();
}

/// 客户端发送/接收往返：WS连接 + 句柄 `发送` 触发服务端回包，客户端收到后落文件；句柄 `断开连接` 应即时返回（不阻塞）。
#[test]
fn ws_client_send_receive_and_close() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_rt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let (port, srv) = start_ws_server("/rt", "\n[内部]连接成功\nwelcome\n\n[函数]消息\nho\n", "rt");

    let got = dir.join("got.txt");
    let client_dic = dir.join("client.n");
    std::fs::write(
        &client_dic,
        format!(
            "\n[内部]连接成功\n\n[函数]消息\n$写文件 {} ok%参数1%$\n",
            got.to_string_lossy()
        ),
    )
    .unwrap();

    let conn = funcs::get_func("WS连接").unwrap();
    let mut d = inputs(vec![s("WS连接"), s(&format!("ws://127.0.0.1:{}/rt", port))]);
    let obj = (conn.func)(&mut d).expect("ws_connect 失败");
    let client_dic_s = client_dic.to_string_lossy().to_string();
    call_method(&obj, "监听", &[&client_dic_s]);
    call_method(&obj, "启动", &[]);
    std::thread::sleep(Duration::from_millis(200));

    call_method(&obj, "发送", &["hi"]);

    let mut ok = false;
    for _ in 0..40 {
        if got.is_file()
            && std::fs::read_to_string(&got)
                .unwrap_or_default()
                .contains("ok")
        {
            ok = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ok, "客户端未收到服务端 `ho` 回包");

    call_method(&obj, "断开连接", &[]);

    srv.close();
}

/// 客户端会话可直接传函数值：连接事件经 `事件` 回调（连接成功 / 消息 / 心跳），`设置变量` 注入回调作用域。
#[test]
fn ws_client_func_session_receives_events() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_func_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = dir.join("events.txt");
    let mark_s = mark.to_string_lossy().replace('\\', "/");

    let (port, srv) = start_ws_server(
        "/fcli",
        "\n[内部]连接成功\nwelcome\n\n[函数]消息\nho\n",
        "fcli",
    );

    let src = format!(
        "\n[f]main\nW:$WS连接 ws://127.0.0.1:{port}/fcli false 200$\n$W.监听 %函数@处理%$\n$W.设置变量 标记 甲$\n$W.启动$\n$延迟 700$\n$W.断开连接$\n\n[函数]处理 参数1\n$追加写文件 {mark_s} %事件%|%参数1%|%标记%$\n如果:%事件%==心跳\n    心\n    返回\n如果尾\n"
    );
    let d = NebulaDic::from_text("client_func.n", &src);
    dic_run(&d, "main");
    std::thread::sleep(Duration::from_millis(200));

    let text = std::fs::read_to_string(&mark).unwrap_or_default();
    assert!(text.contains("连接成功"), "缺少连接成功回调：{text}");
    assert!(text.contains("消息|welcome"), "缺少消息回调：{text}");
    assert!(text.contains("|甲"), "设置变量 未注入回调作用域：{text}");
    assert!(text.contains("心跳"), "缺少心跳回调：{text}");

    srv.close();
}

/// WS 函数值回调的词库变量是回调级快照：模块变量写入随回调结束丢弃（QQ 官方机器人库
/// 曾因此心跳发不出去、被网关反复断连）；`$临时写` / `$临时读` 是进程级存储，跨回调、
/// 跨读帧线程 / 心跳线程可靠。回调之间用临时值接力，后一次回调必须读到前一次的写入。
#[test]
fn ws_client_func_session_temp_store_persists_across_callbacks() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_state_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = dir.join("state.txt");
    let mark_s = mark.to_string_lossy().replace('\\', "/");

    let (port, srv) = start_ws_server(
        "/stexp",
        "\n[内部]连接成功\n\n[函数]消息\nho\n",
        "stexp",
    );

    // 每次回调先落一行「本次事件~上次事件」，再把本次事件写进临时值。
    // 首次回调的「上次」为空；之后任何一次读到非空「上次」都证明临时值跨回调保留。
    let src = format!(
        "\n[f]main\nW:$WS连接 ws://127.0.0.1:{port}/stexp false 200$\n$W.监听 %函数@处理%$\n$W.启动$\n$延迟 1500$\n$W.断开连接$\n\n[函数]处理 参数1\n上:$临时读 状态2$\n$追加写文件 {mark_s} %事件%~%上%$|\n$临时写 状态2 %事件%$\n如果:%事件%==心跳\n    心\n    返回\n如果尾\n"
    );
    let d = NebulaDic::from_text("client_state.n", &src);
    dic_run(&d, "main");
    std::thread::sleep(Duration::from_millis(200));

    let text = std::fs::read_to_string(&mark).unwrap_or_default();
    assert!(text.contains("连接成功~"), "缺少连接成功回调：{text}");
    assert!(
        text.contains("~连接成功") || text.contains("~消息"),
        "回调之间读不到上次写入的临时值（跨回调状态丢失）：{text}"
    );

    srv.close();
}

/// 客户端 `设置心跳` 后按时发 Ping；对端不回 Pong 时判定死链并执行 `[内部]断开连接`。
#[test]
fn ws_client_heartbeat_pings_and_closes_dead_link() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_cli_hb_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = dir.join("mark.txt");
    let client_dic = dir.join("client.n");
    std::fs::write(
        &client_dic,
        format!(
            "\n[内部]断开连接\n$写文件 {} down$\n",
            mark.to_string_lossy()
        ),
    )
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut hdr = Vec::new();
        let mut tmp = [0u8; 1024];
        while find_sub(&hdr, b"\r\n\r\n").is_none() {
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0);
            hdr.extend_from_slice(&tmp[..n]);
        }
        let key = String::from_utf8_lossy(&hdr)
            .split("\r\n")
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_string())
            })
            .expect("握手缺少 Sec-WebSocket-Key");
        let mut conn = ws::WsConn::accept(stream, &key).unwrap();
        let mut pings = 0;
        // 只读取、不回 Pong：客户端应在超时后判定死链并关闭。
        loop {
            match conn.read_message() {
                Ok(Some(ws::WsMessage::Ping(_))) => pings += 1,
                Ok(Some(ws::WsMessage::Close(_))) | Ok(None) => break,
                Ok(Some(_)) => {}
                Err(_) => break,
            }
        }
        pings
    });

    let conn = funcs::get_func("WS连接").expect("ws_connect 未注册");
    let mut d = inputs(vec![s("WS连接"), s(&format!("ws://127.0.0.1:{}/", port))]);
    let obj = (conn.func)(&mut d).expect("ws_connect 失败");
    let client_dic_s = client_dic.to_string_lossy().to_string();
    call_method(&obj, "监听", &[&client_dic_s]);
    call_method(&obj, "设置心跳", &["150", "300"]);
    call_method(&obj, "启动", &[]);

    let mut down = false;
    for _ in 0..40 {
        if mark.is_file() {
            down = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(down, "心跳超时应执行 [内部]断开连接");
    let pings = server.join().unwrap();
    assert!(pings >= 1, "客户端应按间隔发送 Ping");
}

/// 自动重连：ws_connect 第 2 参数为真时后台反复重连 —— 服务端尚未启动不报错，随后出现即连上并完成往返。
#[test]
fn ws_client_auto_reconnect_when_server_appears() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_auto_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let port = free_port();
    let mark = dir.join("mark.txt");
    let client_dic = dir.join("client.n");
    std::fs::write(
        &client_dic,
        format!(
            "\n[内部]连接成功\n连上了\n\n[函数]消息\n$写文件 {} %参数1%$\n",
            mark.to_string_lossy()
        ),
    )
    .unwrap();

    let conn = funcs::get_func("WS连接").expect("ws_connect 未注册");
    let mut d = inputs(vec![
        s("WS连接"),
        s(&format!("ws://127.0.0.1:{}/auto", port)),
        s("true"),
    ]);
    let obj = (conn.func)(&mut d).expect("自动重连不应因连不上报错");
    assert!(matches!(obj, Value::Class(_)), "应返回句柄对象");
    let client_dic_s = client_dic.to_string_lossy().to_string();
    call_method(&obj, "监听", &[&client_dic_s]);
    call_method(&obj, "启动", &[]);

    let srv_dic = dir.join("server.n");
    std::fs::write(&srv_dic, "\n[函数]消息\n收到%参数1%\n").unwrap();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![s("创建WS"), s("/auto"), s(&srv_dic.to_string_lossy())]);
    let _obj = (f.func)(&mut d).expect("create_ws 失败");
    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();

    let mut ok = false;
    for _ in 0..60 {
        if let Ok(t) = std::fs::read_to_string(&mark) {
            if t.contains("收到连上了") {
                ok = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(ok, "自动重连后未完成消息往返");

    call_method(&obj, "断开连接", &[]);
    srv.close();
}

/// WS 消息改按 [函数]消息 分发：实参为消息原文（%参数1% / %括号0% 均为原文）。
#[test]
fn ws_message_dispatches_to_message_function() {
    nebula::init();
    let d = nebula::NebulaDic::from_text("s.n", "\n[函数]消息\n收到：%参数1%|%括号0%\n");
    let out = nebula::runtime::dict::runner::call_func(&d, "消息", &["你好 世界".to_string()]);
    assert_eq!(out, "收到：你好 世界|你好 世界");
}

/// 无回退：会话词库只有 .*（无 消息 函数）时消息不再被处理（输出空）。
#[test]
fn ws_message_no_fallback_without_message_function() {
    nebula::init();
    let d = nebula::NebulaDic::from_text("s.n", "\n.*\n不该出现:%括号0%\n");
    assert_eq!(
        nebula::runtime::dict::runner::call_func(&d, "消息", &["你好".to_string()]),
        "",
        "只有 `.*` 时不应命中 `消息` 函数（无回退）"
    );
}

/// 端到端：会话词库只有 .* 时 WS 消息不再触发（不写文件），但连接仍存活（Ping→Pong）。
#[test]
fn create_ws_server_no_fallback_for_star_only_dic() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_nofb_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = dir.join("mark.txt");
    let dic = dir.join("server.n");
    std::fs::write(
        &dic,
        format!(
            "\n[内部]连接成功\n欢迎\n\n.*\n$写文件 {} 命中$\n",
            mark.to_string_lossy()
        ),
    )
    .unwrap();

    let port = free_port();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![s("创建WS"), s("/nofb"), s(&dic.to_string_lossy())]);
    let _obj = (f.func)(&mut d).expect("create_ws 失败");
    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut c = TestClient::connect(port, "/nofb");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "欢迎");

    c.send_text("你好");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!mark.is_file(), "只有 `.*` 时消息不应被处理（无回退）");
    c.send(0x9, b"hb");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0xA, "Ping 应回 Pong（消息未回包）");
    assert_eq!(p, b"hb");

    srv.close();
}

/// 同一连接的会话词库实例复用：模块变量能跨消息保留（连接级认证状态依赖这点）。
#[test]
fn ws_session_state_persists_within_one_connection() {
    nebula::init();
    let (port, srv) = start_ws_server(
        "/sess",
        "\n[内部]连接成功\n计数:0\n\n[函数]消息\n计数:[%计数%+1]\n%计数%\n",
        "sess",
    );

    let mut c = TestClient::connect(port, "/sess");
    for want in ["1", "2", "3"] {
        c.send_text("tick");
        let (op, p) = c.read_frame();
        assert_eq!(op, 0x1);
        assert_eq!(String::from_utf8_lossy(&p), want, "同一连接内状态应累加");
    }

    // 新连接是新的会话实例：计数从头开始。
    let mut c2 = TestClient::connect(port, "/sess");
    c2.send_text("tick");
    let (op, p) = c2.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&p),
        "1",
        "不同连接的会话状态必须互相隔离"
    );

    srv.close();
}

/// 服务器对象方法 `注册WS`：与 `$创建WS` 等价，登记后即可连上会话词库。
#[test]
fn server_object_register_ws_registers_endpoint() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_regobj_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dic = dir.join("session.n");
    std::fs::write(&dic, "\n[函数]消息\n答：%参数1%\n").unwrap();

    let port = free_port();
    let f = funcs::get_func("创建服务器").unwrap();
    let mut d = inputs(vec![s("创建服务器"), s(&format!("127.0.0.1:{}", port))]);
    let srv_obj = (f.func)(&mut d).expect("创建服务器 失败");

    // 路径故意不带前导 /，验证引擎自动补齐。
    call_method(
        &srv_obj,
        "注册WS",
        &["no-slash", &dic.to_string_lossy(), "true"],
    );

    call_method(&srv_obj, "启动", &[]);

    std::thread::sleep(Duration::from_millis(200));
    let mut c = TestClient::connect(port, "/no-slash");
    c.send_text("hi");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "答：hi");

    call_method(&srv_obj, "关闭", &[]);
}

/// 连接对象 ws：$ws.设置变量$ 写入的变量在同一连接内跨消息保留，连接之间互相隔离。
#[test]
fn ws_connection_vars_are_per_connection() {
    nebula::init();
    let (port, srv) = start_ws_server(
        "/sessvar",
        "\n[内部]连接成功\n$ws.设置变量 计数 0$\n\n[函数]消息\n前:%ws.计数%\n后:[%前%+1]\n$ws.设置变量 计数 %后%$\n%后%\n",
        "sessvar",
    );

    let mut c = TestClient::connect(port, "/sessvar");
    for want in ["1", "2"] {
        c.send_text("tick");
        let (op, p) = c.read_frame();
        assert_eq!(op, 0x1);
        assert_eq!(String::from_utf8_lossy(&p), want);
    }

    let mut c2 = TestClient::connect(port, "/sessvar");
    c2.send_text("tick");
    let (op, p) = c2.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&p),
        "1",
        "不同连接的 ws 变量必须互相隔离"
    );

    srv.close();
}

/// `$WS广播` 返回成功推送的连接数（整数）。
#[test]
fn ws_broadcast_returns_count() {
    nebula::init();
    let path = format!("/bcast_cnt_{}", std::process::id());
    let (port, srv) = start_ws_server(&path, "\n[内部]连接成功\nwelcome\n", "bcast_cnt");
    let mut c = TestClient::connect(port, &path);
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(payload, b"welcome");

    let f = funcs::get_func("WS广播").unwrap();
    let mut d = inputs(vec![s("WS广播"), s("/none_match"), s("x")]);
    match (f.func)(&mut d) {
        Ok(Value::Number(n)) => assert_eq!(n, bigdecimal::BigDecimal::from(0), "无匹配连接时应返回 0"),
        other => panic!("无匹配连接返回值异常：{:?}", other),
    }

    let mut d = inputs(vec![s("WS广播"), s(&path), s("hello")]);
    match (f.func)(&mut d) {
        Ok(Value::Number(n)) => assert_eq!(n, bigdecimal::BigDecimal::from(1), "应命中 1 个连接"),
        other => panic!("广播返回值异常：{:?}", other),
    }
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(payload, b"hello");

    srv.close();
}

/// `broadcast_ws_text` 只发给路径前缀匹配的连接，用于目录监视等没有连接句柄的主动推送。
#[test]
fn broadcast_ws_text_reaches_matching_scope() {
    nebula::init();
    let path = format!("/bcast_{}", std::process::id());
    let (port, srv) = start_ws_server(&path, "\n[内部]连接成功\nwelcome\n", "bcast");
    let mut c = TestClient::connect(port, &path);
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(payload, b"welcome");

    let sent = httpd::broadcast_ws_text(&path, "{\"type\":\"file_changed\"}");
    assert_eq!(sent, 1, "应命中本路径的 1 个连接");
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&payload),
        "{\"type\":\"file_changed\"}"
    );

    srv.close();
}

