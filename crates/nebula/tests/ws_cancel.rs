//! WebSocket 等待的取消与关闭唤醒（R2 切片）。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nebula::runtime::core::inputs::{Args, DicInputs};
use nebula::runtime::core::model::{BuildValue, SingleValue};
use nebula::runtime::core::value::DicVal;
use nebula::builtins as funcs;
use nebula::Value;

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

/// 调用客户端对象方法，失败时返回错误文本而不是 panic（取消用例需要断言 Err）。
fn call_method_res(obj: &Value, method: &str, args: &[&str]) -> Result<Value, String> {
    let Value::Class(cls) = obj else {
        return Err("不是对象".to_string());
    };
    let f = cls
        .fn_map
        .get(method)
        .ok_or_else(|| format!("缺少方法 {method}"))?;
    let mut list = vec![s(method)];
    list.extend(args.iter().map(|a| s(a)));
    let mut d = inputs(list);
    (f)(&mut d).map_err(|e| e.message)
}

fn make_client(url: &str) -> Value {
    let f = funcs::get_func("WS连接").expect("WS连接 未注册");
    let mut d = inputs(vec![s("WS连接"), s(url)]);
    (f.func)(&mut d).expect("WS连接 不应失败")
}

/// 取出文本值，非文本视为测试失败。
fn as_text(v: Value) -> String {
    match v {
        Value::Str(s) => s,
        other => panic!("期望文本，实际：{:?}", other),
    }
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 解析握手请求里的 Sec-WebSocket-Key（大小写不敏感）。
fn ws_key(head: &str) -> String {
    head.lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                Some(v.trim().to_string())
            } else {
                None
            }
        })
        .expect("握手缺少 Sec-WebSocket-Key")
}

/// 完成握手（客户端读线程随后直接读帧）。
fn handshake(sock: &mut TcpStream) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        if find_sub(&buf, b"\r\n\r\n").is_some() {
            break;
        }
        let n = sock.read(&mut tmp).expect("读取握手失败");
        assert!(n > 0, "握手过程中连接断开");
        buf.extend_from_slice(&tmp[..n]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let accept = nebula::net::ws::accept_key(&ws_key(&head));
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept
    );
    sock.write_all(resp.as_bytes()).expect("写握手响应失败");
    sock.flush().expect("刷新握手响应失败");
}

/// 服务端→客户端帧（服务端不掩码）。
fn server_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | opcode];
    let len = payload.len();
    if len < 126 {
        f.push(len as u8);
    } else if len < 65536 {
        f.push(126);
        f.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        f.push(127);
        f.extend_from_slice(&(len as u64).to_be_bytes());
    }
    f.extend_from_slice(payload);
    f
}

/// 最小 WS 服务端：监听 127.0.0.1:0，接受一个连接、握手后执行 behavior。
struct RawServer {
    port: u16,
}

impl RawServer {
    fn start<F>(behavior: F) -> RawServer
    where
        F: FnOnce(TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口失败");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept 失败");
            sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            sock.set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            handshake(&mut sock);
            behavior(sock);
        });
        RawServer { port }
    }

    fn url(&self, path: &str) -> String {
        format!("ws://127.0.0.1:{}{}", self.port, path)
    }
}

/// 消息到达：等待返回文本。
#[test]
fn wait_returns_message_when_it_arrives() {
    nebula::init();
    let srv = RawServer::start(|mut sock| {
        sock.write_all(&server_frame(0x1, "你好".as_bytes()))
            .unwrap();
        sock.flush().unwrap();
        std::thread::sleep(Duration::from_secs(2));
    });
    let obj = make_client(&srv.url("/msg"));
    call_method_res(&obj, "启动", &[]).expect("启动失败");

    let got = call_method_res(&obj, "等待", &["3000"]).expect("等待不应失败");
    assert_eq!(as_text(got), "你好");
}

/// 超时：没有消息时返回空串，且确实等到了超时时间。
#[test]
fn wait_times_out_with_empty_string() {
    nebula::init();
    let srv = RawServer::start(|_sock| {
        // 保持连接存活，确保走的是超时分支而不是 EOF 唤醒。
        std::thread::sleep(Duration::from_secs(2));
    });
    let obj = make_client(&srv.url("/timeout"));
    call_method_res(&obj, "启动", &[]).expect("启动失败");

    let t0 = Instant::now();
    let got = call_method_res(&obj, "等待", &["150"]).expect("等待不应失败");
    let elapsed = t0.elapsed();
    assert_eq!(as_text(got), "");
    assert!(
        elapsed >= Duration::from_millis(100),
        "超时返回过早：{:?}",
        elapsed
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "超时返回过晚：{:?}",
        elapsed
    );
}

/// 取消：令牌置位后等待在 1 秒内返回「执行已取消」，且不是 panic。
#[test]
fn wait_returns_cancel_error_within_one_second() {
    nebula::init();
    // 不启动连接：等待完全阻塞在收件箱上，便于观察取消唤醒。
    let obj = make_client("ws://127.0.0.1:1/unused");
    let token = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let token2 = token.clone();
    let obj2 = obj.clone();
    let waiter = std::thread::spawn(move || {
        let _guard = nebula::base::cancel::enter(token2);
        started_tx.send(()).unwrap();
        call_method_res(&obj2, "等待", &["30000"])
    });

    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("等待线程未启动");
    std::thread::sleep(Duration::from_millis(50));

    let t0 = Instant::now();
    token.store(true, Ordering::SeqCst);
    let out = waiter.join().expect("等待线程 panic");
    let elapsed = t0.elapsed();

    match out {
        Err(e) => assert_eq!(e, "执行已取消"),
        Ok(v) => panic!("取消后不应返回值：{:?}", v),
    }
    assert!(
        elapsed < Duration::from_secs(1),
        "取消返回过慢：{:?}",
        elapsed
    );
}

/// 取消传播到接收线程：宿主取消后读线程退出并 close，阻塞中的等待返回空串。
/// 等待线程自身没有令牌，因此这里验证的是接收线程的继承链，而不是等待者取消。
#[test]
fn receive_thread_cancel_wakes_waiter() {
    nebula::init();
    let srv = RawServer::start(|_sock| {
        std::thread::sleep(Duration::from_secs(2));
    });
    let obj = make_client(&srv.url("/reader_cancel"));
    let token = Arc::new(AtomicBool::new(false));
    {
        let _guard = nebula::base::cancel::enter(token.clone());
        call_method_res(&obj, "启动", &[]).expect("启动失败");
    }

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<Result<Value, String>>();
    let obj2 = obj.clone();
    std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let _ = done_tx.send(call_method_res(&obj2, "等待", &["3000"]));
    });
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("等待线程未启动");
    std::thread::sleep(Duration::from_millis(100));

    let t0 = Instant::now();
    token.store(true, Ordering::SeqCst);
    let out = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("接收线程取消后等待者未被唤醒");
    let elapsed = t0.elapsed();
    assert_eq!(as_text(out.expect("接收线程取消后等待不应报错")), "");
    assert!(
        elapsed < Duration::from_secs(1),
        "接收线程取消未及时 close：{:?}",
        elapsed
    );
}

/// 连接关闭：服务端发关闭帧后，阻塞中的等待被唤醒并返回空串。
#[test]
fn close_frame_wakes_waiter() {
    nebula::init();
    let srv = RawServer::start(|mut sock| {
        // 等客户端先发点东西（下面的“发送”），再回关闭帧。
        let mut buf = [0u8; 1024];
        let _ = sock.read(&mut buf);
        std::thread::sleep(Duration::from_millis(50));
        sock.write_all(&server_frame(0x8, &[0x03, 0xE8])).unwrap();
        sock.flush().unwrap();
        std::thread::sleep(Duration::from_millis(300));
    });
    let obj = make_client(&srv.url("/close"));
    call_method_res(&obj, "启动", &[]).expect("启动失败");
    std::thread::sleep(Duration::from_millis(100));

    let obj2 = obj.clone();
    let waiter = std::thread::spawn(move || {
        let t0 = Instant::now();
        let out = call_method_res(&obj2, "等待", &["3000"]);
        (out, t0.elapsed())
    });
    std::thread::sleep(Duration::from_millis(100));
    call_method_res(&obj, "发送", &["go"]).expect("发送失败");

    let (out, elapsed) = waiter.join().expect("等待线程 panic");
    match out {
        Ok(v) => assert_eq!(as_text(v), ""),
        Err(e) => panic!("关闭帧后等待不应报错：{}", e),
    }
    assert!(
        elapsed < Duration::from_secs(2),
        "关闭帧未及时唤醒等待：{:?}",
        elapsed
    );
}

/// 已进入等待后关闭：close（经「断开连接」）必须立刻唤醒等待者，不能睡到超时。
/// 这是 close 与 wait 之间丢唤醒竞态的回归用例。
#[test]
fn close_wakes_waiter_immediately() {
    nebula::init();
    let obj = make_client("ws://127.0.0.1:1/unused");
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<Result<Value, String>>();
    let obj2 = obj.clone();
    std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let out = call_method_res(&obj2, "等待", &["30000"]);
        let _ = done_tx.send(out);
    });

    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("等待线程未启动");
    // 给等待线程足够时间真正进入 condvar（而不是还停在参数解析）。
    std::thread::sleep(Duration::from_millis(100));

    let t0 = Instant::now();
    call_method_res(&obj, "断开连接", &[]).expect("断开连接失败");
    let out = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("close 后等待者未被唤醒");
    let elapsed = t0.elapsed();

    match out {
        Ok(v) => assert_eq!(as_text(v), ""),
        Err(e) => panic!("close 后等待不应报错：{}", e),
    }
    assert!(
        elapsed < Duration::from_millis(500),
        "close 唤醒过慢（可能丢了通知）：{:?}",
        elapsed
    );
}

/// close 先于 wait：等待应立即返回空串，而不是阻塞到超时。
#[test]
fn wait_returns_immediately_when_already_closed() {
    nebula::init();
    let obj = make_client("ws://127.0.0.1:1/unused");
    call_method_res(&obj, "断开连接", &[]).expect("断开连接失败");

    let t0 = Instant::now();
    let got = call_method_res(&obj, "等待", &["30000"]).expect("等待不应失败");
    let elapsed = t0.elapsed();
    assert_eq!(as_text(got), "");
    assert!(
        elapsed < Duration::from_millis(500),
        "已关闭的收件箱不应阻塞：{:?}",
        elapsed
    );
}

/// 请求内的等待同样响应取消：令牌置位后在 1 秒内返回「执行已取消」。
#[test]
fn request_returns_cancel_error_within_one_second() {
    nebula::init();
    // 不启动连接：请求先入发送队列，随后阻塞在收件箱上。
    let obj = make_client("ws://127.0.0.1:1/unused");
    let token = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let token2 = token.clone();
    let obj2 = obj.clone();
    let waiter = std::thread::spawn(move || {
        let _guard = nebula::base::cancel::enter(token2);
        started_tx.send(()).unwrap();
        call_method_res(&obj2, "请求", &["ping", "30000"])
    });

    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("请求线程未启动");
    std::thread::sleep(Duration::from_millis(50));

    let t0 = Instant::now();
    token.store(true, Ordering::SeqCst);
    let out = waiter.join().expect("请求线程 panic");
    let elapsed = t0.elapsed();

    match out {
        Err(e) => assert_eq!(e, "执行已取消"),
        Ok(v) => panic!("取消后不应返回值：{:?}", v),
    }
    assert!(
        elapsed < Duration::from_secs(1),
        "取消返回过慢：{:?}",
        elapsed
    );
}

/// 自动重连：断开先唤醒等待者；连上后 reopen 让新的等待重新阻塞，随后正常收消息。
///
/// 「[内部]连接成功」在 ws_client_auto 的 reopen() 之后执行，用例让它向同一文件
/// 追加字节：出现第二个字节即证明替换连接已经走完 reopen，而不必猜测重连时机。
#[test]
fn auto_reconnect_reopens_inbox_for_waiters() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ws_cancel_auto_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mark = dir.join("reconnected.txt");
    let client_dic = dir.join("client.n");
    std::fs::write(
        &client_dic,
        format!(
            "\n[内部]连接成功\n$追加字节 {} x$\n",
            mark.to_string_lossy()
        ),
    )
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口失败");
    let port = listener.local_addr().unwrap().port();
    let (conn2_tx, conn2_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        // 第一条连接：发一条消息后断开，触发 close 唤醒等待者。
        let (mut sock, _) = listener.accept().expect("accept conn1 失败");
        sock.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        handshake(&mut sock);
        sock.write_all(&server_frame(0x1, "第一".as_bytes())).unwrap();
        sock.flush().unwrap();
        std::thread::sleep(Duration::from_millis(150));
        drop(sock);

        // 第二条连接：先通知测试已连上，等测试确认等待已阻塞后再发消息。
        let (mut sock, _) = listener.accept().expect("accept conn2 失败");
        sock.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        handshake(&mut sock);
        conn2_tx.send(()).unwrap();
        release_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("测试未放行第二条连接");
        sock.write_all(&server_frame(0x1, "重连".as_bytes())).unwrap();
        sock.flush().unwrap();
        // 保持连接存活，避免测试结束前又触发一次断线重连。
        std::thread::sleep(Duration::from_millis(500));
    });

    let f = funcs::get_func("WS连接").expect("WS连接 未注册");
    let mut d = inputs(vec![
        s("WS连接"),
        s(&format!("ws://127.0.0.1:{}/auto", port)),
        Value::Bool(true),
    ]);
    let obj = (f.func)(&mut d).expect("自动重连不应因连不上报错");
    let client_dic_s = client_dic.to_string_lossy().to_string();
    call_method_res(&obj, "监听", &[&client_dic_s]).expect("监听失败");
    call_method_res(&obj, "启动", &[]).expect("启动失败");

    let got = call_method_res(&obj, "等待", &["3000"]).expect("等待失败");
    assert_eq!(as_text(got), "第一");

    // 断开连接必须立刻唤醒等待者，而不是睡满 3 秒超时。
    let t0 = Instant::now();
    let woke = call_method_res(&obj, "等待", &["3000"]).expect("等待失败");
    let elapsed = t0.elapsed();
    assert_eq!(as_text(woke), "", "断开后等待应返回空串");
    assert!(
        elapsed < Duration::from_secs(1),
        "断开未及时唤醒等待：{:?}",
        elapsed
    );

    // 第二个字节来自第二条连接的 [内部]连接成功：它只在 reopen() 之后执行。
    let mut reopened = false;
    for _ in 0..80 {
        if std::fs::metadata(&mark).map(|m| m.len() >= 2).unwrap_or(false) {
            reopened = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(reopened, "自动重连后未执行 [内部]连接成功，inbox 可能未 reopen");

    conn2_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("第二条连接未建立");

    // 重连后新的等待必须重新阻塞；若 reopen 丢了，这里会立即返回空串。
    let (done_tx, done_rx) = mpsc::channel::<(Result<Value, String>, Duration)>();
    let obj2 = obj.clone();
    let waiter = std::thread::spawn(move || {
        let t0 = Instant::now();
        let out = call_method_res(&obj2, "等待", &["3000"]);
        let _ = done_tx.send((out, t0.elapsed()));
    });
    match done_rx.recv_timeout(Duration::from_millis(150)) {
        Err(mpsc::RecvTimeoutError::Timeout) => {}
        other => panic!("重连后等待未阻塞（reopen 可能丢失）：{:?}", other),
    }

    release_tx.send(()).expect("放行第二条连接失败");
    let (out, elapsed) = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("重连后消息未唤醒等待");
    waiter.join().expect("等待线程 panic");
    assert_eq!(as_text(out.expect("重连后等待不应失败")), "重连");
    assert!(
        elapsed < Duration::from_secs(3),
        "重连消息返回过晚：{:?}",
        elapsed
    );

    call_method_res(&obj, "断开连接", &[]).expect("断开连接失败");
    server.join().expect("服务端线程 panic");
}
