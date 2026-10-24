//! WebSocket 相关功能测试。
//!
//! 覆盖：握手 `Sec-WebSocket-Accept`、升级判定、`WsConn` 帧编解码（含长度分支 / 心跳 / 关闭）、
//! WS 路由表（精确 / 前缀 / 注销）、内置函数参数校验、`create_ws` 服务端端到端收发、
//! 以及客户端 `ws_connect` / `ws_send` / `ws_close`。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula_engine::inputs::{Args, DicInputs};
use nebula_engine::model::{BuildValue, SingleValue};
use nebula_engine::plugin::{RouteRegistry, WsHandler};
use nebula_engine::value::DicVal;
use nebula_engine::{funcs, httpd, ws, Value};

// ===================== 辅助 =====================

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

/// 调用 WS 客户端对象的方法（`设置词库` / `设置变量` / `启动` …）。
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

/// 客户端→服务端帧（RFC6455 要求客户端必须掩码）。
fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    const MASK: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
    let mut f = Vec::new();
    f.push(0x80 | opcode); // FIN + opcode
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

/// 极简 WS 客户端（手动握手 + 帧读写），避免为测试引入额外依赖。
struct TestClient {
    sock: TcpStream,
    buf: Vec<u8>,
}

impl TestClient {
    fn connect(port: u16, path: &str) -> TestClient {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            path, port
        );
        sock.write_all(req.as_bytes()).unwrap();
        sock.flush().unwrap();
        let mut c = TestClient {
            sock,
            buf: Vec::new(),
        };
        let head = c.read_header();
        assert!(head.contains("101"), "握手未返回 101：{}", head);
        assert!(
            head.contains("Sec-WebSocket-Accept:"),
            "握手缺少 Accept 头：{}",
            head
        );
        c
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

// ===================== 1. 握手 / 升级判定 =====================

#[test]
fn accept_key_matches_rfc6455_vector() {
    // RFC6455 §1.3 官方示例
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

    // 缺 Connection 头：不算升级（对齐 gorilla IsWebSocketUpgrade）
    let mut only_upgrade = HashMap::new();
    only_upgrade.insert("upgrade".to_string(), "websocket".to_string());
    assert!(
        !ws::is_upgrade(&only_upgrade),
        "缺少 Connection 不应判定为升级"
    );

    // Connection 为多令牌（keep-alive, Upgrade）
    let mut tok = HashMap::new();
    tok.insert("upgrade".to_string(), "websocket".to_string());
    tok.insert("connection".to_string(), "keep-alive, Upgrade".to_string());
    assert!(ws::is_upgrade(&tok), "Connection 多令牌应识别 upgrade");

    h.insert("upgrade".to_string(), "h2c".to_string());
    assert!(!ws::is_upgrade(&h));

    assert!(!ws::is_upgrade(&HashMap::new()));
}

// ===================== 2. WsConn 帧编解码 =====================

#[test]
fn ws_conn_frame_roundtrip_all_opcodes_and_lengths() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // 先消费握手请求头（真实 httpd 在 handle_conn 中已消费，避免被当作帧）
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
                        ws::WsMessage::Close => ("c", 0),
                    };
                    kinds.push(k.to_string());
                    lens.push(l);
                }
                None => break,
            }
        }
        // 回发超大 payload：覆盖服务端 127 长度分支
        conn.send_text(&"z".repeat(65536)).unwrap();
        (kinds, lens)
    });

    let mut c = TestClient::connect(port, "/");
    c.send(0x1, b"hello");
    c.send(0x2, b"bin");
    c.send(0x1, &vec![b'a'; 125]);
    c.send(0x1, &vec![b'b'; 126]);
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

// ===================== 3. WS 路由表 =====================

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

// ===================== 4. 内置函数参数校验 =====================

#[test]
fn create_ws_validates_arguments_and_returns_object() {
    nebula_engine::init();
    let f = funcs::get_func("创建WS").expect("create_ws 未注册");

    // 空访问路径
    let mut d = inputs(vec![s("创建WS"), s(""), s("x.n")]);
    assert!((f.func)(&mut d).is_err(), "空访问路径应报错");

    // 空词库路径
    let mut d = inputs(vec![s("创建WS"), s("/wsx"), s("")]);
    assert!((f.func)(&mut d).is_err(), "空词库路径应报错");

    // 正常：返回对象，含四个方法，局部变量正确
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
    for m in ["设置跨域", "设置词库路径", "设置访问路径", "设置变量"] {
        assert!(cls.fn_map.contains_key(m), "缺少方法：{}", m);
    }
}

#[test]
fn ws_send_rejects_non_ws_object_and_close_accepts_tag() {
    nebula_engine::init();

    let send = funcs::get_func("WS发送").expect("ws_send 未注册");
    let mut d = inputs(vec![s("WS发送"), s("not-a-ws"), s("hi")]);
    assert!((send.func)(&mut d).is_err(), "参数非 WS 对象应报错");

    // `WS断开` 还接受「标签」字符串：未知标签按空操作成功（供跨执行回收连接）。
    let close = funcs::get_func("WS断开").expect("ws_close 未注册");
    let mut d = inputs(vec![s("WS断开"), s("not-a-ws")]);
    assert!((close.func)(&mut d).is_ok(), "未知标签应静默成功");
    let mut d = inputs(vec![s("WS断开"), s("")]);
    assert!((close.func)(&mut d).is_err(), "空标签应报错");
}

// ===================== 5. `create_ws` 服务端端到端 =====================

#[test]
fn create_ws_server_end_to_end() {
    nebula_engine::init();

    let dir = std::env::temp_dir().join(format!("nebula_ws_e2e_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bye = dir.join("bye.txt");
    let dic = dir.join("server.n");
    // 首行空行结束「头部」；`[内部]` 触发词走私有运行（连接成功/断开连接），
    // 消息按 `[函数]消息` 分发（实参为消息原文，`%参数1%` 即原文；无回退：不再匹配触发词）。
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
    // 「连接成功」（内部触发词）输出
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "欢迎");

    // 文本消息经 `[函数]消息` 分发并回发（`%参数1%` 为消息原文）
    c.send_text("你好");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(String::from_utf8_lossy(&p), "收到：你好");

    // 二进制消息同样经 `[函数]消息` 分发
    c.send(0x2, "你好".as_bytes());
    let (op, p) = c.read_frame();
    assert_eq!(op, 0x1);
    assert_eq!(
        String::from_utf8_lossy(&p),
        "收到：你好",
        "二进制消息应经 `消息` 函数分发"
    );

    // 客户端 Ping 应收到 Pong 回显
    c.send(0x9, b"hb");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0xA, "Ping 应回 Pong");
    assert_eq!(p, b"hb");

    // 关闭连接：服务端应执行「[内部]断开连接」触发词（写文件为证）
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

// ===================== 6. 客户端 ws_connect / ws_send / ws_close =====================

/// 在指定路径上启动一个 `create_ws` 服务端（返回监听端口与服务器句柄）。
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

/// `ws_connect` 应能连上服务端并返回带 `发送` / `断开连接` 方法的句柄对象。
#[test]
fn ws_client_connect_returns_handle() {
    nebula_engine::init();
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
    assert!(cls.fn_map.contains_key("设置词库"));
    assert!(cls.fn_map.contains_key("设置变量"));
    assert!(cls.fn_map.contains_key("启动"));
    match cls.local_value.get("地址") {
        Some(Value::Str(a)) => assert!(a.contains("/cli_ok")),
        other => panic!("地址异常：{:?}", other),
    }

    srv.close();
}

/// 客户端发送/接收往返：`ws_connect` + `ws_send` 触发服务端回包，客户端收到后落文件；
/// `ws_close` 应即时返回（不阻塞）。
#[test]
fn ws_client_send_receive_and_close() {
    nebula_engine::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_rt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 服务端：连接成功（内部触发词）+ `[函数]消息` 回 `ho`
    let (port, srv) = start_ws_server("/rt", "\n[内部]连接成功\nwelcome\n\n[函数]消息\nho\n", "rt");

    // 客户端词库：连接成功（内部）留空；收到消息（经 `[函数]消息`）后写文件作为可观测证据。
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
    let mut d = inputs(vec![
        s("WS连接"),
        s(&format!("ws://127.0.0.1:{}/rt", port)),
    ]);
    let obj = (conn.func)(&mut d).expect("ws_connect 失败");
    let client_dic_s = client_dic.to_string_lossy().to_string();
    call_method(&obj, "设置词库", &[&client_dic_s]);
    call_method(&obj, "启动", &[]);
    std::thread::sleep(Duration::from_millis(200));

    // ws_send：修复后为非阻塞投递，应立即返回。
    let send = funcs::get_func("WS发送").unwrap();
    let mut d = inputs(vec![s("WS发送"), obj.clone(), s("hi")]);
    assert!((send.func)(&mut d).is_ok(), "ws_send 应成功且不阻塞");

    // 等待客户端收到 `ho` 并落文件。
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

    // ws_close：应立即返回。
    let close = funcs::get_func("WS断开").unwrap();
    let mut d = inputs(vec![s("WS断开"), obj]);
    assert!((close.func)(&mut d).is_ok(), "ws_close 应成功且不阻塞");

    srv.close();
}

/// 自动重连：`ws_connect` 第 2 参数为真时后台反复重连 —— 服务端尚未启动不报错，随后出现即连上并完成往返。
#[test]
fn ws_client_auto_reconnect_when_server_appears() {
    nebula_engine::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_auto_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let port = free_port();
    let mark = dir.join("mark.txt");
    let client_dic = dir.join("client.n");
    // 客户端：连上即发「连上了」；收到服务端回包（经 `[函数]消息`）后写文件作为可观测证据。
    std::fs::write(
        &client_dic,
        format!(
            "\n[内部]连接成功\n连上了\n\n[函数]消息\n$写文件 {} %参数1%$\n",
            mark.to_string_lossy()
        ),
    )
    .unwrap();

    // 服务端尚未启动：自动重连模式下不应报错，句柄立即可用。
    let conn = funcs::get_func("WS连接").expect("ws_connect 未注册");
    let mut d = inputs(vec![
        s("WS连接"),
        s(&format!("ws://127.0.0.1:{}/auto", port)),
        s("true"),
    ]);
    let obj = (conn.func)(&mut d).expect("自动重连不应因连不上报错");
    assert!(matches!(obj, Value::Class(_)), "应返回句柄对象");
    let client_dic_s = client_dic.to_string_lossy().to_string();
    call_method(&obj, "设置词库", &[&client_dic_s]);
    call_method(&obj, "启动", &[]);

    // 服务端随后出现（回声会话词库）。
    let srv_dic = dir.join("server.n");
    std::fs::write(&srv_dic, "\n[函数]消息\n收到%参数1%\n").unwrap();
    let f = funcs::get_func("创建WS").unwrap();
    let mut d = inputs(vec![s("创建WS"), s("/auto"), s(&srv_dic.to_string_lossy())]);
    let _obj = (f.func)(&mut d).expect("create_ws 失败");
    let srv = httpd::create(&format!("127.0.0.1:{}", port), httpd::routes());
    srv.start().unwrap();

    // 等待重连成功 + 消息往返（客户端写文件为证）。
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

    // ws_close：停止重连并立即返回。
    let close = funcs::get_func("WS断开").unwrap();
    let mut d = inputs(vec![s("WS断开"), obj]);
    assert!((close.func)(&mut d).is_ok(), "ws_close 应成功且不阻塞");
    srv.close();
}

// ===================== 7. WS 消息按 `[函数]消息` 分发（无回退）=====================

/// WS 消息改按 `[函数]消息` 分发：实参为消息原文（`%参数1%` / `%括号0%` 均为原文）。
#[test]
fn ws_message_dispatches_to_message_function() {
    nebula_engine::init();
    let d = nebula_engine::NebulaDic::from_text("s.n", "\n[函数]消息\n收到：%参数1%|%括号0%\n");
    let out = nebula_engine::runner::call_func(&d, "消息", &["你好 世界".to_string()]);
    assert_eq!(out, "收到：你好 世界|你好 世界");
}

/// 无回退：会话词库只有 `.*`（无 `消息` 函数）时消息不再被处理（输出空）。
#[test]
fn ws_message_no_fallback_without_message_function() {
    nebula_engine::init();
    let d = nebula_engine::NebulaDic::from_text("s.n", "\n.*\n不该出现:%括号0%\n");
    assert_eq!(
        nebula_engine::runner::call_func(&d, "消息", &["你好".to_string()]),
        "",
        "只有 `.*` 时不应命中 `消息` 函数（无回退）"
    );
}

/// 端到端：会话词库只有 `.*` 时 WS 消息不再触发（不写文件），但连接仍存活（Ping→Pong）。
#[test]
fn create_ws_server_no_fallback_for_star_only_dic() {
    nebula_engine::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_nofb_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = dir.join("mark.txt");
    let dic = dir.join("server.n");
    // 只有 `.*`（旧兜底触发词）+ 「连接成功」；无 `[函数]消息`。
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

    // 发消息：无 `消息` 函数 → 不走 `.*`、不写文件（无回退），也不回包。
    c.send_text("你好");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!mark.is_file(), "只有 `.*` 时消息不应被处理（无回退）");
    // 连接仍存活：Ping 应回 Pong（且此前无文本回包，故读到的第一帧即 Pong）。
    c.send(0x9, b"hb");
    let (op, p) = c.read_frame();
    assert_eq!(op, 0xA, "Ping 应回 Pong（消息未回包）");
    assert_eq!(p, b"hb");

    srv.close();
}
