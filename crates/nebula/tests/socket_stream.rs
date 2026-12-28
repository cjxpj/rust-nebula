//! 套接字统一缓冲流：读行留下的残留字节可被读满 / 读继续消费，重复字节按次数复制。

use std::io::Write;
use std::net::TcpListener;

use nebula::{dic_run, NebulaDic};

/// 起一个一次性 TCP 服务：先发一行文本，紧跟 5 个原始字节。
fn spawn_line_then_bytes() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut sock, _)) = listener.accept() {
            let mut payload: Vec<u8> = b"PING\r\n".to_vec();
            payload.extend_from_slice(&[1, 2, 3, 4, 5]);
            let _ = sock.write_all(&payload);
            let _ = sock.flush();
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    });
    port
}

#[test]
fn read_after_line_keeps_buffered_bytes() {
    nebula::init();
    let port = spawn_line_then_bytes();
    let src = format!(
        r#"
[f]main
连:$创建TCP连接 127.0.0.1 {port}$
行:$连.读行 2000$
头:$连.读满 2 2000$
体:$连.读 16 2000$
$连.关闭$
%行%|$编码 十六进制 %头%$|$编码 十六进制 %体%$
"#
    );
    let d = NebulaDic::from_text("socket_stream.n", &src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "PING|0102|030405", "残留缓冲未共享：{out:?}");
}

#[test]
fn repeat_bytes_builds_padding() {
    nebula::init();
    let src = r#"
[f]main
零:$整数转字节 0 1$
填:$重复字节 %零% 4$
二:$重复字节 "ab" 3$
$编码 十六进制 %填%$
$编码 十六进制 %二%$
"#;
    let d = NebulaDic::from_text("repeat_bytes.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "00000000616261626162", "重复字节结果不对：{out:?}");
}
