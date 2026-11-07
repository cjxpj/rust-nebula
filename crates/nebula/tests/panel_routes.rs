mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use nebula::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_panel_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// 发一条原始 HTTP 请求，返回整个响应文本（含状态行与响应头）。
fn http_get(port: u16, path: &str) -> String {
    http_get_with_headers(port, path, &[])
}

/// 带附加请求头的原始 GET。
fn http_get_with_headers(port: u16, path: &str, extra: &[(&str, &str)]) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("连接失败");
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    sock.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    sock.read_to_end(&mut buf).unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

fn wait_route(method: &str, path: &str) {
    for _ in 0..1000 {
        if nebula::httpd::routes().find(method, path).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("路由未注册：{method} {path}");
}

fn wait_ws(path: &str) {
    for _ in 0..1000 {
        if nebula::httpd::routes().find_ws(path).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("WS 路由未注册：{path}");
}

/// `pkg/管理面板` 从库内 `资源/前端` 直出前端构建产物：MIME 正确、压缩协商保留响应头、
/// 二进制直出、`..` 拒绝；没有构建产物时 `/nebula` 回退内置占位页。
#[test]
fn panel_serves_built_frontend_from_library() {
    let _g = serial();
    nebula::init();

    let base = temp_dir("routes");
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&pkg).unwrap();

    // 真实的 pkg/管理面板 库 + 一份模拟的 vite 产物（不污染仓库）。
    // 管理面板会引入各机器人库，复制到临时 pkg 才能完成编译。
    let repo_pkg =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../nebula-launcher/assets/pkg");
    copy_dir(&repo_pkg.join("管理面板"), &pkg.join("管理面板"));
    for lib in [
        "AI",
        "扩展部署",
        "QQ官方机器人",
        "云湖机器人",
        "飞书机器人",
        "Secluded机器人",
    ] {
        copy_dir(&repo_pkg.join(lib), &pkg.join(lib));
    }
    let front = pkg.join("管理面板/资源/前端");
    std::fs::create_dir_all(front.join("assets")).unwrap();
    std::fs::write(
        front.join("index.html"),
        "<!doctype html><div id=\"app\"></div>\n",
    )
    .unwrap();
    std::fs::write(front.join("assets/app-abc.js"), "console.log(1)\n").unwrap();
    std::fs::write(front.join("assets/app-abc.js.br"), "BR-BYTES").unwrap();
    std::fs::write(front.join("assets/favicon.ico"), [0u8, 1, 2, 3]).unwrap();
    std::fs::create_dir_all(front.join("assets/blockly-media")).unwrap();
    std::fs::write(front.join("assets/blockly-media/sprites.svg"), "<svg/>").unwrap();
    std::fs::write(base.join("secret.txt"), "secret").unwrap();

    let port = free_port();
    let start = app.join("start.n");
    std::fs::write(
        &start,
        format!(
            "面板:$引入 管理面板$\n\n[f]初始化\n服务器:$创建服务器 127.0.0.1:{port}$\n$服务器.启动$\n\n[f]main\n$@服务器启动 %服务器%$\n"
        ),
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");

    // 路由由库的广播函数注入；广播函数在独立线程执行，继续等路由登记完成。
    wait_route("GET", "/nebula");
    wait_route("GET", "/nebula/assets/*");
    // WS 端点由 管理面板 → WS 库的 [广播函数]服务器启动 注册到同一张路由表。
    wait_ws("/nebula");

    let root = http_get(port, "/nebula");
    assert!(root.starts_with("HTTP/1.1 200"), "首页状态不对：{root}");
    assert!(
        root.to_lowercase()
            .contains("content-type: text/html; charset=utf-8"),
        "库内 index.html 应以 text/html 发出：{root}"
    );
    assert!(
        root.contains("<div id=\"app\"></div>"),
        "首页应直出库内产物：{root}"
    );

    let js = http_get(port, "/nebula/assets/app-abc.js");
    assert!(
        js.to_lowercase()
            .contains("content-type: text/javascript; charset=utf-8"),
        "assets 应按扩展名给 MIME：{js}"
    );
    assert!(
        js.ends_with("console.log(1)\n"),
        "静态文件应按原始字节直出：{js}"
    );

    // 面板只保留 /nebula 与 /nebula/assets/*：旧根路径不再注册。
    let old = http_get(port, "/assets/app-abc.js");
    assert!(
        old.starts_with("HTTP/1.1 404"),
        "旧 /assets/* 路由应已移除：{old}"
    );

    // 预压缩表示必须同时带 Content-Encoding，否则浏览器会把 .br 字节当明文解析。
    let br = http_get_with_headers(
        port,
        "/nebula/assets/app-abc.js",
        &[("Accept-Encoding", "br")],
    );
    assert!(
        br.to_lowercase().contains("content-encoding: br"),
        "预压缩资源必须声明 Content-Encoding：{br}"
    );
    assert!(
        br.ends_with("BR-BYTES"),
        "预压缩资源应按 .br 字节直出：{br}"
    );
    assert!(
        br.to_lowercase().contains("vary: accept-encoding"),
        "预压缩资源应带 Vary：{br}"
    );

    let media = http_get(port, "/nebula/assets/blockly-media/sprites.svg");
    assert!(
        media.ends_with("<svg/>"),
        "积木媒体资源应走 /nebula/assets/*：{media}"
    );

    let icon = http_get(port, "/nebula/assets/favicon.ico");
    assert!(
        icon.contains("Content-Type: image/x-icon"),
        "favicon 应按 ico 发出：{icon}"
    );

    let traversal = http_get(port, "/nebula/assets/../secret.txt");
    assert!(
        traversal.starts_with("HTTP/1.1 404"),
        "静态直出必须拒绝 `..`：{traversal}"
    );

    // 删掉构建产物：`/nebula` 回退内置占位页，而不是 404。
    if common::deletes_are_virtualized() {
        eprintln!("[测试跳过] 当前环境的删除被系统虚拟化，跳过占位页回退断言");
    } else {
        std::fs::remove_file(front.join("index.html")).unwrap();
        let fallback = http_get(port, "/nebula");
        assert!(
            fallback.to_lowercase().contains("content-type: text/html"),
            "没有产物时占位页也应是 text/html：{fallback}"
        );
        assert!(
            fallback.contains("<h1>Nebula</h1>"),
            "占位页内容丢失：{fallback}"
        );
    }

    for s in nebula::httpd::all() {
        s.close();
    }
    let _ = std::fs::remove_dir_all(&base);
}
