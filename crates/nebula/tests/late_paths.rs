use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::http_types::HttpRequest;
use nebula::{dic_run, httpd, webdic, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_late_paths_{}_{}_{}",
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

fn get_req(path: &str) -> HttpRequest {
    HttpRequest {
        method: "GET".to_string(),
        path: path.to_string(),
        params: Default::default(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
        remote_addr: "127.0.0.1".to_string(),
    }
}

/// `设置路由词库` 只登记路径：文件还没生成（默认文件在启动编排结束后才加载）时不报错，文件就绪后按请求执行。
#[test]
fn router_dic_path_can_be_set_before_file_exists() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("router");
    let old = std::env::current_dir().unwrap();
    nebula::layout::set_app_dir(&base.to_string_lossy());
    std::env::set_current_dir(&base).unwrap();

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n甲:$创建服务器 127.0.0.1:0$\n结:$甲.设置路由词库 private/system/router.n$\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        !out.contains("不存在"),
        "设置路由词库不应因词库文件缺失报错：{out}"
    );

    let servers = httpd::all();
    let srv = servers.last().expect("未创建服务器");
    assert_eq!(
        srv.router_dic().as_deref(),
        Some("private/system/router.n"),
        "路由词库路径应已登记"
    );

    // 默认文件就绪后（启动编排结束），路由词库按请求执行。
    std::fs::create_dir_all("private/system").unwrap();
    std::fs::write("private/system/router.n", "\n.*\n路由命中 %括号0%\n").unwrap();
    let resp = webdic::serve_with_router(
        Some("private/system/router.n"),
        None,
        "/hello",
        &get_req("/hello"),
    )
    .expect("路由词库应处理请求");
    let body = String::from_utf8_lossy(&resp.body).to_string();
    assert!(body.contains("路由命中 /hello"), "路由词库输出异常：{body}");

    for s in httpd::all() {
        s.close();
    }
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}

/// `创建WS` 不再按默认路径自动释放内嵌会话词库：只登记路径，默认文件由 `pkg/cjxpj/初始化` 加载。
#[test]
fn create_ws_does_not_release_default_dic() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("ws");
    let old = std::env::current_dir().unwrap();
    nebula::layout::set_app_dir(&base.to_string_lossy());
    std::env::set_current_dir(&base).unwrap();

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n甲:$创建WS /late private/websocket/server.n$\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        !std::path::Path::new("private/websocket/server.n").exists(),
        "创建WS 不应自动释放默认会话词库：{out}"
    );

    httpd::routes().unregister_ws("/late");
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}
