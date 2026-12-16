use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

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

fn get(addr: &str, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let raw = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    s.write_all(raw.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

/// `pkg/管理面板` 自己注册 `/nebula` 与 `/nebula/*`，直接直出库内 `public/`，
/// 不再把产物复制到数据目录的网站根（压缩协商、MIME 与目录 index.html 由 `静态.n` 负责）。
#[test]
fn panel_serves_frontend_from_library() {
    let _g = serial();
    nebula::init();
    nebula::runner::clear_lib_init_done();

    let base = temp_dir("serve");
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&pkg).unwrap();

    // 真实的面板库（内置 assets/pkg）+ 机器人云库（各自独立仓库，本地检出后由 NEBULA_CLOUD_LIBS_DIR 指定）
    // 复制到临时 pkg 才能完成编译；没有检出云库源码时跳过本用例。
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let builtin_pkg = repo.join("crates/nebula-launcher/assets/pkg");
    let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| repo.join("cloud-pkg"));
    let cloud_libs = ["QQ官方机器人", "云湖机器人", "飞书机器人", "Secluded机器人"];
    if !cloud_libs
        .iter()
        .all(|lib| cloud_dir.join(lib).is_dir())
    {
        eprintln!(
            "跳过：未找到云库源码目录 {}（设置 NEBULA_CLOUD_LIBS_DIR 后可运行）",
            cloud_dir.display()
        );
        return;
    }
    copy_dir(&builtin_pkg.join("管理面板"), &pkg.join("管理面板"));
    for lib in cloud_libs {
        copy_dir(&cloud_dir.join(lib), &pkg.join(lib));
    }

    // 模拟 vite 产物（库内 public/），覆盖真实构建产物，保证断言稳定。
    let front = pkg.join("管理面板/public");
    let _ = std::fs::remove_dir_all(&front);
    std::fs::create_dir_all(front.join("assets/media")).unwrap();
    std::fs::write(
        front.join("index.html"),
        "<!doctype html><div id=\"app\"></div>\n",
    )
    .unwrap();
    std::fs::write(front.join("assets/app-abc.js"), "console.log(1)\n").unwrap();
    std::fs::write(front.join("assets/app-abc.js.br"), "BR-BYTES").unwrap();
    std::fs::write(front.join("assets/media/sprites.svg"), "<svg/>").unwrap();

    let port = free_port();
    let start = app.join("start.n");
    // 面板 `[f]初始化` 要读面板配置（`$db_读 panel …`），与生产 start.n 一样先打开全局数据库再建服务器。
    let db = app.join("data.db").to_string_lossy().replace('\\', "/");
    std::fs::write(
        &start,
        format!(
            "*:$引入 管理面板$\n\n[f]初始化\n全局数据库:$打开sqlite {db}$\n$全局变量 全局数据库 %全局数据库%$\n服务器:$创建服务器 127.0.0.1:{port}$\n$服务器.启动$\n\n[f]main\n广播 $服务器启动 %服务器%$\n"
        ),
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");

    // 不再发布到网站根。
    assert!(
        !app.join("public/nebula").exists(),
        "面板产物不应再复制到数据目录 public/nebula"
    );

    let addr = format!("127.0.0.1:{port}");
    wait_ready(&addr);

    // 广播在独立线程里异步注册路由，等它落到全局路由表再发请求。
    let mut registered = false;
    for _ in 0..200 {
        if nebula::httpd::routes().find("GET", "/nebula").is_some() {
            registered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(registered, "面板 /nebula 路由未注册");

    let (status, body) = get(&addr, "/nebula");
    assert_eq!(status, 200, "面板首页应直出：{body}");
    assert!(body.contains("div id=\"app\""), "首页内容不正确：{body}");

    let (status, body) = get(&addr, "/nebula/");
    assert_eq!(status, 200, "带斜杠的首页应直出：{body}");

    let (status, body) = get(&addr, "/nebula/assets/app-abc.js");
    assert_eq!(status, 200, "静态资源应直出：{body}");
    assert_eq!(body, "console.log(1)\n");

    let (status, body) = get(&addr, "/nebula/assets/media/sprites.svg");
    assert_eq!(status, 200, "子目录静态资源应直出：{body}");
    assert_eq!(body, "<svg/>");

    for s in nebula::httpd::all() {
        s.close();
    }
    let _ = std::fs::remove_dir_all(&base);
}
