use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula::http_types::RouteRegistry;
use nebula::httpd;
use nebula::{dic_run, NebulaDic};

#[test]
fn server_class_exposes_per_ip_connection_limit() {
    nebula::init();
    let d = NebulaDic::from_text(
        "conn_limit.n",
        "[f]main\n甲:$创建服务器 127.0.0.1:0$\n设:$甲.设置每IP连接上限 2$\n值:$甲.每IP连接上限$\n%设%|%值%\n",
    );
    assert_eq!(dic_run(&d, "main"), "true|2");
}

#[test]
fn zero_means_unlimited() {
    nebula::init();
    let d = NebulaDic::from_text(
        "conn_limit_zero.n",
        "[f]main\n甲:$创建服务器 127.0.0.1:0$\n设:$甲.设置每IP连接上限 0$\n值:$甲.每IP连接上限$\n零=%值%\n",
    );
    assert_eq!(dic_run(&d, "main"), "零=0");
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn wait_ready(addr: &str) {
    for _ in 0..100 {
        if TcpStream::connect(addr).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("服务器未就绪：{addr}");
}

#[test]
fn listener_drops_connections_over_the_per_ip_limit() {
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, Arc::new(RouteRegistry::default()));
    srv.set_max_conns_per_ip(1).unwrap();
    srv.start().unwrap();
    wait_ready(&addr);
    std::thread::sleep(Duration::from_millis(50));

    let mut held = TcpStream::connect(&addr).unwrap();
    held.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));

    let mut second = TcpStream::connect(&addr).unwrap();
    second
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = [0u8; 1];
    let closed = second.read(&mut buf).map(|n| n == 0).unwrap_or(true);
    assert!(closed, "超过每 IP 上限的连接应被直接关闭");

    drop(held);
    srv.close();
}
