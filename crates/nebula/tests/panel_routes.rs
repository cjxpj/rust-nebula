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

/// `pkg/管理面板` 不再注册 HTTP 路由：库内 `public/` 产物在库初始化时发布到网站根
/// `public/nebula`，由启动词库的通用静态路由直出（压缩协商、MIME 与目录 index.html 由该路由负责）。
#[test]
fn panel_publishes_frontend_to_public_without_routes() {
    let _g = serial();
    nebula::init();
    nebula::runner::clear_lib_init_done();

    let base = temp_dir("publish");
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&pkg).unwrap();

    // 真实的面板库 + 机器人依赖库（复制到临时 pkg 才能完成编译）。
    let repo_pkg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nebula-launcher/assets/pkg");
    copy_dir(&repo_pkg.join("管理面板"), &pkg.join("管理面板"));
    for lib in ["QQ官方机器人", "云湖机器人", "飞书机器人", "Secluded机器人"] {
        copy_dir(&repo_pkg.join(lib), &pkg.join(lib));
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

    let start = app.join("start.n");
    std::fs::write(
        &start,
        "$引入 管理面板$\n\n[f]初始化\n服务器:$创建服务器 127.0.0.1:0$\n$服务器.启动$\n\n[f]main\n$@服务器启动 %服务器%$\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");

    // 库内 public 已在初始化阶段发布到网站根 public/nebula（含子目录与预压缩文件）。
    let published = app.join("public/nebula");
    assert!(published.join("index.html").is_file(), "入口页未发布");
    assert!(
        published.join("assets/app-abc.js").is_file(),
        "静态资源未发布"
    );
    assert!(
        published.join("assets/app-abc.js.br").is_file(),
        "预压缩资源未发布"
    );
    assert!(
        published.join("assets/media/sprites.svg").is_file(),
        "子目录静态资源未发布"
    );

    // 页面 / 静态资源不再注册路由。
    assert!(
        nebula::httpd::routes().find("GET", "/nebula").is_none(),
        "面板页面不应再注册 HTTP 路由"
    );

    for s in nebula::httpd::all() {
        s.close();
    }
    let _ = std::fs::remove_dir_all(&base);
}
