use std::io::{Read, Write};
use std::net::TcpListener;

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// 极简 HTTP 服务器：/redirect -> 302 /final，/final -> FINAL。
fn start_redirect_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/");
            let resp = if path.starts_with("/redirect") {
                "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 13\r\nConnection: close\r\n\r\nREDIRECT-BODY"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nFINAL"
            };
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    port
}

#[test]
fn redirects_are_not_followed_by_default() {
    let port = start_redirect_server();
    let src = format!(
        "
[f]main
直接:$访问 http://127.0.0.1:{port}/redirect$
%直接%
"
    );
    let out = run_src(&src);
    assert!(out.contains("REDIRECT-BODY"), "output was {out:?}");
    assert!(!out.contains("FINAL"), "output was {out:?}");
}

#[test]
fn request_object_can_opt_in_to_followed_redirects() {
    let port = start_redirect_server();
    let src = format!(
        "
[f]main
a:$创建访问 http://127.0.0.1:{port}/redirect$
$a.发送$
c1:$a.内容$
默认=%c1%
$a.启用跳转$
$a.发送$
c2:$a.内容$
跳转=%c2%
c3:$a.全部内容$
全部=%c3%
"
    );
    let out = run_src(&src);
    assert!(out.contains("默认=REDIRECT-BODY"), "output was {out:?}");
    assert!(out.contains("跳转=FINAL"), "output was {out:?}");
    assert!(out.contains("\"Status\":200"), "output was {out:?}");
    assert!(
        out.contains("\"FollowRedirects\":true"),
        "output was {out:?}"
    );
}

/// 回显服务器：把请求体原样作为响应体返回（二进制安全）。
fn start_echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos + 4);
                }
            };
            let Some(header_end) = header_end else { break };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while buf.len() < header_end + len {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = &buf[header_end..buf.len().min(header_end + len)];
            let mut resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            resp.extend_from_slice(body);
            let _ = stream.write_all(&resp);
        }
    });
    port
}

/// 请求体传字节值时按二进制发送，`内容字节` 取回原始响应体（非 UTF-8 不被破坏）。
#[test]
fn byte_body_and_raw_response_are_binary_safe() {
    let port = start_echo_server();
    let src = format!(
        "
[f]main
b:$B64解码 /wA=$
a:$创建访问 http://127.0.0.1:{port}/echo$
$a.切换POST %b%$
$a.设置头部 {{\"Content-Type\":\"application/octet-stream\"}}$
$a.发送$
元:$a.全部内容$
码:%元.Res.Status%
内:$a.内容字节$
编码:$B64编码字节 %内%$
码=%码%
回=%编码%
"
    );
    let out = run_src(&src);
    assert!(out.contains("码=200"), "output was {out:?}");
    assert!(out.contains("回=/wA="), "output was {out:?}");
}
