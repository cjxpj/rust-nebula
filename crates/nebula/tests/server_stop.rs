//! 终止服务器：关闭进程内全部服务器，不退出主程序。

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use nebula::runtime::core::inputs::{Args, DicInputs};
use nebula::runtime::core::model::{BuildValue, SingleValue};
use nebula::runtime::core::value::DicVal;
use nebula::{Value};
use nebula::builtins as funcs;
use nebula::net::http as httpd;

fn s(x: &str) -> Value {
    Value::Str(x.to_string())
}

fn inputs(list: Vec<Value>) -> DicInputs {
    DicInputs::new(
        std::sync::Arc::new(BuildValue::new()),
        DicVal::new(),
        Args { list },
        std::sync::Arc::new(SingleValue::new()),
    )
}

/// 取一个空闲端口（绑定后释放；测试用足够）。
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// 发一个最小 HTTP 请求，确认服务器仍在监听。
fn probe(port: u16) -> bool {
    let Ok(mut sock) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let req = format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if sock.write_all(req.as_bytes()).is_err() {
        return false;
    }
    true
}

#[test]
fn stop_all_servers_closes_listeners() {
    nebula::init();

    let port = free_port();
    let srv = httpd::create(&format!("127.0.0.1:{port}"), httpd::routes());
    srv.start().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(probe(port), "服务器应先处于监听状态");

    let f = funcs::get_func("终止服务器").expect("终止服务器 未注册");
    let mut bad = inputs(vec![s("终止服务器"), s("abc")]);
    assert!((f.func)(&mut bad).is_err(), "延迟参数非法时应报错");
    let mut d = inputs(vec![s("终止服务器")]);
    (f.func)(&mut d).expect("终止服务器 应成功");

    // close() 通过一次自连接唤醒 accept 线程；等监听真正退出。
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !probe(port) {
            break;
        }
        assert!(Instant::now() < deadline, "终止服务器 后监听仍在");
        std::thread::sleep(Duration::from_millis(50));
    }
}
