use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use nebula::net::http::http_types::HttpRequest;
use nebula::{dic_run, NebulaDic};
use nebula::net::http as httpd;
use nebula::net::webdic;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn form_req(query: HashMap<String, String>, body: &str) -> HttpRequest {
    let mut headers = HashMap::new();
    headers.insert(
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    HttpRequest {
        method: "POST".to_string(),
        path: "/".to_string(),
        params: Default::default(),
        query,
        headers,
        body: body.as_bytes().to_vec(),
        remote_addr: "127.0.0.1".to_string(),
    }
}

/// 网页词库请求级函数：`$get$` / `$post$` 取全部，`$get 键$` 默认值可留空。
#[test]
fn lowercase_get_post_in_web_dic() {
    let _g = serial();
    nebula::init();
    let mut query = HashMap::new();
    query.insert("名字".to_string(), "张三".to_string());
    let req = form_req(query, "甲=1&乙=2");
    let src = "\n[f]main\n单：$get 名字 访客$\n缺：$get 没有 兜底$\n裸：$get 没有$\n全：$get$\n表：$post 甲 默认$\n表全：$post$\n";
    let out = webdic::serve_content("t.n", ".n", src, ".", "main", &req).expect("执行失败");
    let body = &out.body;
    assert!(body.contains("单：张三"), "{body}");
    assert!(body.contains("缺：兜底"), "{body}");
    assert!(
        body.contains("裸：全："),
        "读不到且无默认值应返回空串：{body}"
    );
    assert!(body.contains("全：{\"名字\":\"张三\"}"), "{body}");
    assert!(body.contains("表：1"), "{body}");
    assert!(body.contains("表全：{\"乙\":\"2\",\"甲\":\"1\"}"), "{body}");
}

/// 普通词库（HTTP 请求上下文里）：同一套小写函数与默认值规则。
#[test]
fn lowercase_get_post_in_plain_dic() {
    let _g = serial();
    nebula::init();
    let mut query = HashMap::new();
    query.insert("a".to_string(), "1".to_string());
    httpd::set_request_info(httpd::ServerRequestInfo {
        url_path: "/x".to_string(),
        method: "GET".to_string(),
        query,
        remote_addr: "127.0.0.1".to_string(),
    });
    httpd::set_request_body(b"x=1&y=2".to_vec());

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\ng：$get a$\n裸：$get b$\n全：$get$\np：$post y$\n表全：$post$\n",
    );
    let out = dic_run(&d, "main");
    assert!(out.contains("g：1"), "{out}");
    assert!(out.contains("裸：全："), "{out}");
    assert!(out.contains("全：{\"a\":\"1\"}"), "{out}");
    assert!(out.contains("p：2"), "{out}");
    assert!(out.contains("表全：{\"x\":\"1\",\"y\":\"2\"}"), "{out}");
}

/// 访问数据里的访问者 IP：`ip` / `IP` 两种写法都读到同一个来源地址。
#[test]
fn access_data_ip_both_case() {
    let _g = serial();
    nebula::init();
    let req = HttpRequest {
        method: "GET".to_string(),
        path: "/ip".to_string(),
        params: Default::default(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: Vec::new(),
        remote_addr: "203.0.113.9:4567".to_string(),
    };
    let src = "\n[f]main\n小：%访问数据.ip%\n大：%访问数据.IP%\n";
    let out = webdic::serve_content("t.n", ".n", src, ".", "main", &req).expect("执行失败");
    let body = &out.body;
    assert!(body.contains("小：203.0.113.9:4567"), "{body}");
    assert!(body.contains("大：203.0.113.9:4567"), "{body}");
}

/// JSON 请求体：`$post$` 返回整个对象，`$post 键$` 取顶层字段。
#[test]
fn lowercase_post_reads_json_body() {
    let _g = serial();
    nebula::init();
    let mut headers = HashMap::new();
    headers.insert("content-type".to_string(), "application/json".to_string());
    let req = HttpRequest {
        method: "POST".to_string(),
        path: "/".to_string(),
        params: Default::default(),
        query: HashMap::new(),
        headers,
        body: r#"{"甲":1,"乙":"二"}"#.as_bytes().to_vec(),
        remote_addr: "127.0.0.1".to_string(),
    };
    let src = "\n[f]main\n单：$post 乙$\n全：$post$\n";
    let out = webdic::serve_content("t.n", ".n", src, ".", "main", &req).expect("执行失败");
    let body = &out.body;
    assert!(body.contains("单：二"), "{body}");
    assert!(body.contains("全：{\"甲\":1,\"乙\":\"二\"}"), "{body}");
}

/// 普通词库（路由词库 / 自定义路由）的 `$post$` 与网页词库一致：JSON 体保留嵌套结构。
#[test]
fn plain_dic_post_all_keeps_json_body() {
    let _g = serial();
    nebula::init();
    httpd::set_request_info(httpd::ServerRequestInfo {
        url_path: "/x".to_string(),
        method: "POST".to_string(),
        query: HashMap::new(),
        remote_addr: "127.0.0.1".to_string(),
    });
    httpd::set_request_body(r#"{"a":{"b":1}}"#.as_bytes().to_vec());

    let d = NebulaDic::from_text("t.n", "\n[f]main\n全：$post$\n");
    let out = dic_run(&d, "main");
    assert!(out.contains("全：{\"a\":{\"b\":1}}"), "{out}");
}
