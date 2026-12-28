use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::net::http::http_types::HttpRequest;
use nebula::{dic_run, NebulaDic};
use nebula::net::http as httpd;
use nebula::net::webdic;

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

/// `设置路由` 只登记路径：文件还没生成（默认文件在启动编排结束后才加载）时不报错，文件就绪后按请求执行。
#[test]
fn router_dic_path_can_be_set_before_file_exists() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("router");
    let old = std::env::current_dir().unwrap();
    nebula::base::paths::set_app_dir(&base.to_string_lossy());
    std::env::set_current_dir(&base).unwrap();

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n甲:$创建服务器 127.0.0.1:0$\n结:$甲.设置路由 private/system/router.n$\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        !out.contains("不存在"),
        "设置路由不应因词库文件缺失报错：{out}"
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

/// `设置路由` 接受 `$编译词库$` 的编译产物：直接登记编译数据，不按源码再次编译。
#[test]
fn router_dic_accepts_compiled_data() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("router_compiled");
    let old = std::env::current_dir().unwrap();
    nebula::base::paths::set_app_dir(&base.to_string_lossy());
    std::env::set_current_dir(&base).unwrap();

    let src_path = base.join("router_src.n");
    std::fs::write(&src_path, "\n.*\n路由命中 %括号0%\n").unwrap();
    let src_path = src_path.to_string_lossy().replace('\\', "/");
    let d = NebulaDic::from_text(
        "t.n",
        &format!(
            "\n[f]main\n源:$读文件 {src_path}$\n编:$编译词库 %源%$\n甲:$创建服务器 127.0.0.1:0$\n结:$甲.设置路由 %编%$\n"
        ),
    );
    let out = dic_run(&d, "main");
    assert!(
        out.trim().is_empty() || !out.contains("Error"),
        "设置路由不应把编译产物当源码：{out}"
    );

    let servers = httpd::all();
    let srv = servers.last().expect("未创建服务器");
    let compiled = srv.router_compiled().expect("应登记编译数据");
    assert!(srv.router_dic().is_none(), "不应登记词库路径");

    let resp = webdic::serve_with_router(None, Some(&compiled), "/hello", &get_req("/hello"))
        .expect("编译路由词库应处理请求");
    let body = String::from_utf8_lossy(&resp.body).to_string();
    assert!(body.contains("路由命中 /hello"), "路由词库输出异常：{body}");

    for s in httpd::all() {
        s.close();
    }
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}

/// `设置路由` 接受函数值：`%函数@名%` 直接取同词库函数，路由表未命中时按请求路径调用。
#[test]
fn route_func_handles_request() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("route_func");
    let old = std::env::current_dir().unwrap();
    nebula::base::paths::set_app_dir(&base.to_string_lossy());
    std::env::set_current_dir(&base).unwrap();

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n甲:$创建服务器 127.0.0.1:0$\n结:$甲.设置路由 %函数@路由处理%$\n\n[函数]路由处理 路径\n路由函数命中 %参数1%\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        out.trim().is_empty() || !out.contains("Error"),
        "设置路由不应把函数值当源码：{out}"
    );

    let servers = httpd::all();
    let srv = servers.last().expect("未创建服务器");
    let handler = srv.route_handler().expect("应登记路由函数");
    assert!(srv.router_dic().is_none(), "不应登记词库路径");
    assert!(srv.router_compiled().is_none(), "不应登记编译数据");

    let resp = webdic::serve_with_route_func(&handler, "/hello", &get_req("/hello"));
    let body = String::from_utf8_lossy(&resp.body).to_string();
    assert!(body.contains("路由函数命中 /hello"), "路由函数输出异常：{body}");

    for s in httpd::all() {
        s.close();
    }
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}

/// `注册路由` 接受函数值：`%函数@名%` 直接登记，无需指定词库文件，请求上下文变量照常注入。
#[test]
fn register_route_accepts_function_value() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("register_route_func");
    let old = std::env::current_dir().unwrap();
    nebula::base::paths::set_app_dir(&base.to_string_lossy());
    std::env::set_current_dir(&base).unwrap();

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n$注册路由 POST /hook %函数@事件%$\n\n[函数]事件\n%请求体%|%请求路径%\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        !out.contains("Error") && !out.contains("错误"),
        "注册路由不应拒绝函数值：{out}"
    );

    let mut req = get_req("/hook");
    req.method = "POST".to_string();
    req.body = b"hello".to_vec();
    let handler = httpd::routes().find("POST", "/hook").expect("应登记路由");
    let resp = handler(&req);
    let body = String::from_utf8_lossy(&resp.body).to_string();
    assert!(
        body.contains("hello|/hook"),
        "函数值路由应注入请求上下文：{body}"
    );

    httpd::routes().unregister("POST", "/hook");
    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}

/// `取消路由` / `服务器.取消路由` 按方法 + 路径撤回路由，撤回后路由表不再命中。
#[test]
fn unregister_route_removes_route() {
    let _g = serial();
    nebula::init();
    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n$注册路由 GET /gone %函数@处理%$\n$取消路由 GET /gone$\n$注册路由 GET /gone2 %函数@处理%$\n甲:$创建服务器 127.0.0.1:0$\n$甲.取消路由 GET /gone2$\n\n[函数]处理\nok\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        !out.contains("Error") && !out.contains("错误"),
        "取消路由不应报错：{out}"
    );
    assert!(
        httpd::routes().find("GET", "/gone").is_none(),
        "全局取消路由应撤回 /gone"
    );
    assert!(
        httpd::routes().find("GET", "/gone2").is_none(),
        "服务器.取消路由应撤回 /gone2"
    );
    for s in httpd::all() {
        s.close();
    }
}

/// `创建WS` 不再按默认路径自动释放内嵌会话词库：只登记路径，默认文件由启动器按模板补齐。
#[test]
fn create_ws_does_not_release_default_dic() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("ws");
    let old = std::env::current_dir().unwrap();
    nebula::base::paths::set_app_dir(&base.to_string_lossy());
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
