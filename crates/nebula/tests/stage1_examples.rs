use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use nebula::http_types::HttpRequest;
use nebula::{dic_run, httpd, init, webdic, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn stage1_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("仓库根")
        .join("examples")
        .join("stage1")
}

fn example_dir(name: &str) -> PathBuf {
    stage1_root().join(name)
}

fn prepare(name: &str) -> PathBuf {
    init();
    let dir = example_dir(name);
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    dir
}

fn run_trigger(name: &str, trigger: &str) -> String {
    let dir = prepare(name);
    let main = dir.join("main.n");
    let dic = NebulaDic::from_file(main.to_str().unwrap()).expect("加载示例失败");
    dic_run(&dic, trigger)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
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

fn send(addr: &str, raw: &str) -> (u16, HashMap<String, String>, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    (status, headers, body.to_string())
}

fn http_req(method: &str, path: &str) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        params: Default::default(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: Vec::new(),
        remote_addr: "127.0.0.1".to_string(),
    }
}

#[test]
fn login_example_argon2_strings_null_and_typed_error() {
    let _g = serial();
    let out = run_trigger("login", "演示");
    assert!(out.contains("对=true"), "Argon2id 正确口令应通过：{out}");
    assert!(out.contains("错口令=false"), "Argon2id 错误口令应拒绝：{out}");
    assert!(
        out.contains("标题=示例：匿名"),
        "L1 字符串拼接与 L4 ?? 回退异常：{out}"
    );
    assert!(out.contains("清理=已执行"), "L6 finally 未执行：{out}");
    assert!(
        out.contains("错误类型=类型"),
        "L10 参数类型错误未触发：{out}"
    );
}

#[test]
fn login_page_sets_csrf_and_escapes_query() {
    let _g = serial();
    let dir = prepare("login");
    let page = read(&dir.join("login.wn"));
    let mut req = http_req("GET", "/login.wn");
    req.query.insert("账号".to_string(), "<script>alert(1)</script>".to_string());
    let out = webdic::serve_content(
        "login.wn",
        ".wn",
        &page,
        dir.to_str().unwrap(),
        "main",
        &req,
    )
    .expect("渲染登录页失败");
    assert!(out.status == 200, "status={}", out.status);
    assert!(
        out.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("set-cookie") && v.starts_with("__csrf=")),
        "登录页应下发 __csrf Cookie：{:?}",
        out.headers
    );
    assert!(
        !out.body.contains("<script>alert(1)</script>"),
        "查询参数必须被模板转义：{}",
        out.body
    );
    assert!(
        out.body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "缺少 HTML 转义结果：{}",
        out.body
    );
    assert!(
        out.body.contains("name=\"_csrf\" value=\""),
        "表单缺少 CSRF 隐藏字段：{}",
        out.body
    );
}

fn login_post(cookie: &str, csrf: &str, body: &str) -> String {
    let dir = example_dir("login");
    let main = dir.join("main.n");
    let src = read(&main);
    let mut req = http_req("POST", "/examples/stage1/login");
    req.headers
        .insert("content-type".to_string(), "application/x-www-form-urlencoded".to_string());
    req.headers.insert("cookie".to_string(), cookie.to_string());
    req.headers.insert("x-csrf-token".to_string(), csrf.to_string());
    req.body = body.as_bytes().to_vec();
    let out = webdic::serve_content(
        main.to_str().unwrap(),
        ".n",
        &src,
        dir.to_str().unwrap(),
        "登录接口",
        &req,
    )
    .expect("执行登录接口失败");
    out.body
}

#[test]
fn login_interface_checks_csrf_session_and_argon2() {
    let _g = serial();
    let dir = prepare("login");
    let page = read(&dir.join("login.wn"));
    let out = webdic::serve_content(
        "login.wn",
        ".wn",
        &page,
        dir.to_str().unwrap(),
        "main",
        &http_req("GET", "/login.wn"),
    )
    .expect("渲染登录页失败");
    let token = {
        let marker = "name=\"_csrf\" value=\"";
        let start = out.body.find(marker).expect("找不到 CSRF 隐藏字段") + marker.len();
        let end = start + out.body[start..].find('"').expect("CSRF 字段未闭合");
        out.body[start..end].to_string()
    };
    let csrf_cookie = out
        .headers
        .iter()
        .find(|(k, v)| k.eq_ignore_ascii_case("set-cookie") && v.starts_with("__csrf="))
        .map(|(_, v)| v.split(';').next().unwrap().to_string())
        .expect("缺少 __csrf Cookie");

    let ok = login_post(
        &csrf_cookie,
        &token,
        "账号=demo&密码=演示口令&_csrf=",
    );
    assert!(ok.contains("登录成功：demo"), "正确口令登录失败：{ok}");

    // 会话 Cookie 必须出现在响应里；再次在纯 HTTP 上下文里断言。
    let main = dir.join("main.n");
    let src = read(&main);
    let mut req = http_req("POST", "/examples/stage1/login");
    req.headers
        .insert("content-type".to_string(), "application/x-www-form-urlencoded".to_string());
    req.headers.insert("cookie".to_string(), csrf_cookie.clone());
    req.headers.insert("x-csrf-token".to_string(), token.clone());
    req.body = b"\xe8\xb4\xa6\xe5\x8f\xb7=demo&\xe5\xaf\x86\xe7\xa0\x81=\xe6\xbc\x94\xe7\xa4\xba\xe5\x8f\xa3\xe4\xbb\xa4&_csrf=".to_vec();
    let resp = webdic::serve_content(
        main.to_str().unwrap(),
        ".n",
        &src,
        dir.to_str().unwrap(),
        "登录接口",
        &req,
    )
    .expect("执行登录接口失败");
    assert!(
        resp.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("set-cookie")
            && v.starts_with("nebula_session=")
            && v.contains("HttpOnly")),
        "登录成功应写入 HttpOnly 会话 Cookie：{:?}",
        resp.headers
    );

    let bad = login_post(&csrf_cookie, &token, "账号=demo&密码=错误口令&_csrf=");
    assert!(bad.contains("账号或密码错误"), "错误口令应拒绝：{bad}");
    let no_csrf = login_post("", "", "账号=demo&密码=演示口令");
    assert!(no_csrf.contains("CSRF 校验失败"), "缺少 CSRF 应拒绝：{no_csrf}");
}

#[test]
fn order_example_binds_parameters_and_runs_finally() {
    let _g = serial();
    let out = run_trigger("order", "演示");
    assert!(out.contains("成功="), "下单没有输出：{out}");
    assert!(out.contains("甲"), "绑定参数没有写入用户：{out}");
    assert!(out.contains("19.8"), "金额计算错误：{out}");
    assert!(
        out.contains("x'); drop table 订单; --"),
        "注入式输入应按字面值绑定：{out}"
    );
    assert!(out.contains("错误=数量必须大于 0"), "错误路径异常：{out}");
    assert!(out.contains("清理=已执行"), "finally 未执行：{out}");
    assert!(out.contains("类型=类型"), "L10 类型错误未触发：{out}");
    assert!(out.contains("参数「数量」"), "L10 错误信息缺少参数名：{out}");
}

#[test]
fn admin_example_route_params_and_template_escaping() {
    let _g = serial();
    let reg = run_trigger("admin", "注册");
    assert!(reg.contains("注册=完成"), "路由注册失败：{reg}");

    let addr = format!("127.0.0.1:{}", free_port());
    let srv = httpd::create(&addr, httpd::routes());
    srv.start().unwrap();
    wait_ready(&addr);
    let (status, _, body) = send(
        &addr,
        "GET /examples/stage1/admin/users/1 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("管理员"), "路由参数未生效：{body}");
    let (status, _, body) = send(
        &addr,
        "GET /examples/stage1/admin/users/9 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status, 404, "body={body}");
    assert!(body.contains("用户不存在"), "{body}");
    srv.close();
    httpd::routes().unregister("GET", "/examples/stage1/admin/users/:id");

    let dir = example_dir("admin");
    let page = read(&dir.join("admin.wn"));
    let mut req = http_req("GET", "/admin.wn");
    req.query.insert(
        "操作人".to_string(),
        "<script>alert(1)</script>".to_string(),
    );
    req.query.insert("名称".to_string(), "<img src=x onerror=alert(2)>".to_string());
    let out = webdic::serve_content(
        "admin.wn",
        ".wn",
        &page,
        dir.to_str().unwrap(),
        "main",
        &req,
    )
    .expect("渲染后台列表失败");
    assert!(
        out.body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "操作人未转义：{}",
        out.body
    );
    assert!(
        out.body.contains("&lt;img src=x onerror=alert(2)&gt;"),
        "名称未转义：{}",
        out.body
    );
    assert!(
        !out.body.contains("<script>alert(1)</script>"),
        "模板出现了未转义脚本：{}",
        out.body
    );
}
