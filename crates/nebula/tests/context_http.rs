//! 上下文截止时间收紧 HTTP 客户端超时（`$访问$` / `创建访问` / `$下载文件$`）。
#![cfg(feature = "http-client")]

use std::io::Read;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("context_http.n", src);
    dic_run(&dic, "main")
}

/// 黑洞服务器：接受连接后不回包，客户端只能靠自身超时退出；
/// 最多陪跑到 2 秒（让「未收紧超时」的失败用例也尽快结束）。
fn spawn_blackhole() -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let mut buf = [0u8; 4096];
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(2000) {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => break,
            }
        }
    });
    (port, handle)
}

/// 1. 上下文已取消时 `$访问$` 发起前直接报错，不进入网络等待。
#[test]
fn access_fails_fast_when_context_already_cancelled() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带取消$
取消结果:$子.取消 停$
try=错:
    $在上下文中执行 %子% 拉 127.0.0.1:1$
结尾
错=%错%

[函数]拉 地址
    $访问 http://%地址%/$
结尾
");
    assert!(out.contains("错=上下文已取消：停"), "输出={out:?}");
}

/// 2. `$访问$` 的 30 秒默认超时被上下文剩余时间收紧。
#[test]
fn access_timeout_is_clamped_by_context_remaining() {
    let (port, server) = spawn_blackhole();
    let started = Instant::now();
    let out = run(&format!(
        "\n[f]main
根:$创建上下文$
短:$根.带超时 80$
try=错:
    $在上下文中执行 %短% 拉 127.0.0.1:{port}$
结尾
错=%错%

[函数]拉 地址
    $访问 http://%地址%/$
结尾
"
    ));
    let elapsed = started.elapsed();
    let _ = server.join();
    assert!(
        elapsed < Duration::from_secs(1),
        "未按上下文剩余时间收紧，耗时 {elapsed:?}"
    );
    assert!(out.contains("错=上下文超时"), "输出={out:?}");
}

/// 3. `创建访问` 对象显式设置的超时同样受上下文剩余时间约束（只收紧不放宽）。
#[test]
fn access_object_timeout_is_clamped_by_context_remaining() {
    let (port, server) = spawn_blackhole();
    let started = Instant::now();
    let out = run(&format!(
        "\n[f]main
根:$创建上下文$
短:$根.带超时 80$
try=错:
    $在上下文中执行 %短% 拉 127.0.0.1:{port}$
结尾
错=%错%

[函数]拉 地址
    a:$创建访问 http://%地址%/$
    $a.设置超时 30000$
    $a.发送$
    $a.内容$
结尾
"
    ));
    let elapsed = started.elapsed();
    let _ = server.join();
    assert!(
        elapsed < Duration::from_secs(1),
        "创建访问 未被上下文剩余时间收紧，耗时 {elapsed:?}"
    );
    assert!(out.contains("错=上下文超时"), "输出={out:?}");
}
