use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use nebula::net::http::http_types::RouteRegistry;
use nebula::net::http;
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

#[test]
fn server_class_proxy_protocol_methods() {
    nebula::init();
    // 单一方法：无参读，有参设置；null/空值归一为清空回退。
    let d = NebulaDic::from_text(
        "proxy_protocol.n",
        "[f]main\n甲:$创建服务器 127.0.0.1:0$\n默认:$甲.代理协议$\n设:$甲.代理协议 nginx$\n始:$甲.代理协议$\n改:$甲.代理协议 cloudflare$\n后:$甲.代理协议$\n清:$甲.代理协议 null$\n尾:$甲.代理协议$\n默认[%默认%]|%始%|%后%|尾[%尾%]\n",
    );
    assert_eq!(dic_run(&d, "main"), "默认[]|nginx|cloudflare|尾[]");
}

#[test]
fn server_class_proxy_protocol_null_variants_clear() {
    nebula::init();
    // null/NULL/none/无/默认/off 都归一为清空；设置后再清，读回应为空串。
    let d = NebulaDic::from_text(
        "proxy_protocol_null.n",
        "[f]main\n甲:$创建服务器 127.0.0.1:0$\n_:$甲.代理协议 nginx$\n_:$甲.代理协议 NULL$\na:$甲.代理协议$\n_:$甲.代理协议 nginx$\n_:$甲.代理协议 none$\nb:$甲.代理协议$\n_:$甲.代理协议 nginx$\n_:$甲.代理协议 off$\nc:$甲.代理协议$\na[%a%]|b[%b%]|c[%c%]\n",
    );
    assert_eq!(dic_run(&d, "main"), "a[]|b[]|c[]");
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
    let srv = http::create(&addr, Arc::new(RouteRegistry::default()));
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

/// 默认 TRUST_PROXY=false：伪造 X-Forwarded-For 不得绕过每 IP 上限。
#[test]
fn forwarded_headers_cannot_bypass_per_ip_limit_by_default() {
    nebula::init();
    let addr = format!("127.0.0.1:{}", free_port());
    let srv = http::create(&addr, Arc::new(RouteRegistry::default()));
    srv.set_max_conns_per_ip(1).unwrap();
    srv.start().unwrap();
    wait_ready(&addr);
    std::thread::sleep(Duration::from_millis(50));

    let mut held = TcpStream::connect(&addr).unwrap();
    held.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 203.0.113.1\r\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));

    let mut second = TcpStream::connect(&addr).unwrap();
    second
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 203.0.113.2\r\n")
        .unwrap();
    second
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = [0u8; 1];
    let closed = second.read(&mut buf).map(|n| n == 0).unwrap_or(true);
    assert!(
        closed,
        "未开启 TRUST_PROXY 时伪造转发头不得绕过每 IP 上限"
    );

    drop(held);
    srv.close();
}
