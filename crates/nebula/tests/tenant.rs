use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use nebula::{dic_run, httpd, layout, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());
static BASE: OnceLock<PathBuf> = OnceLock::new();

/// 应用数据目录在进程内只能锁定一次，所有用例共用同一个根，避免互相覆盖。
fn test_base() -> PathBuf {
    BASE.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("nebula_tenant_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        layout::lock_app_dir(&base.to_string_lossy());
        base
    })
    .clone()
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

fn request(addr: &str, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (name, value) in headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .map(|(h, b)| (h, b.to_string()))
        .unwrap_or((text.as_str(), String::new()));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (status, head.to_ascii_lowercase(), body)
}

fn send(addr: &str, path: &str) -> String {
    request(addr, "GET", path, &[]).2
}

fn start_route_server(port: u16, path: &str, route_file: &str, tenant: &str) -> String {
    nebula::init();
    let route = route_file.replace('\\', "/");
    let src = format!(
        "[f]main\n服:$创建服务器 127.0.0.1:{port}$\n$服.注册路由 GET {path} {route} main {tenant}$\n$服.启动$\n"
    );
    let d = NebulaDic::from_text("tenant_host.n", &src);
    let out = dic_run(&d, "main");
    assert!(
        out.trim().is_empty() || out.trim() == "true",
        "启动输出：{out}"
    );
    format!("127.0.0.1:{port}")
}

fn stop_servers() {
    for srv in httpd::all() {
        srv.close();
    }
}

fn norm(p: &str) -> String {
    p.replace('\\', "/")
}


/// 默认无令牌文件时放行；配置令牌后 Bearer/Cookie 双通道生效，跨租户 403。
#[test]
fn tenant_auth_default_off_and_enforced_when_configured() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let dir = base.join("routes");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("auth.n");
    std::fs::write(&file, "[f]main\n租户=$当前租户$\n").unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/auth", &file.to_string_lossy(), "autha");
    wait_ready(&addr);

    // 默认关闭：没有 auth.token 时行为与旧版一致。
    let (status, _, body) = request(&addr, "GET", "/auth", &[]);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("租户=autha"), "{body}");

    std::fs::write(base.join("tenants/autha/auth.token"), "tok-a\n").unwrap();
    nebula::tenant::ensure(&nebula::tenant::TenantId::parse("authb").unwrap()).unwrap();
    std::fs::write(base.join("tenants/authb/auth.token"), "tok-b\n").unwrap();

    let (status, head, body) = request(&addr, "GET", "/auth", &[]);
    assert_eq!(status, 401, "{body}");
    assert!(head.contains("www-authenticate: bearer"), "{head}");
    assert!(!body.contains("autha"), "401 泄漏租户：{body}");

    let (status, _, _) = request(
        &addr,
        "GET",
        "/auth",
        &[("Authorization", "Bearer wrong-token")],
    );
    assert_eq!(status, 401);

    let (status, _, body) = request(
        &addr,
        "GET",
        "/auth",
        &[("Authorization", "Bearer tok-a")],
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("租户=autha"), "{body}");

    let cookie = nebula::session::sign_session("tenant:autha", 60).unwrap();
    let cookie_header = format!("nebula_session={cookie}");
    let (status, _, body) = request(
        &addr,
        "GET",
        "/auth",
        &[("Cookie", cookie_header.as_str())],
    );
    assert_eq!(status, 200, "{body}");

    // 凭据有效但属于 authb：越权 403，不进入词库。
    let (status, _, body) = request(
        &addr,
        "GET",
        "/auth",
        &[("Authorization", "Bearer tok-b")],
    );
    assert_eq!(status, 403, "{body}");
    assert!(!body.contains("租户=autha"), "{body}");

    let other_cookie = nebula::session::sign_session("tenant:authb", 60).unwrap();
    let other_header = format!("nebula_session={other_cookie}");
    let (status, _, _) = request(
        &addr,
        "GET",
        "/auth",
        &[("Cookie", other_header.as_str())],
    );
    assert_eq!(status, 403);
    stop_servers();
}

/// 同一租户/IP 连续失败达到上限后锁定，锁定期正确令牌也返回 429。
#[test]
fn tenant_auth_failures_are_rate_limited() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let dir = base.join("routes");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ratelimit.n");
    std::fs::write(&file, "[f]main\nok\n").unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/rl", &file.to_string_lossy(), "ratelimit");
    wait_ready(&addr);
    std::fs::write(base.join("tenants/ratelimit/auth.token"), "right-token\n").unwrap();

    for i in 0..4 {
        let (status, _, _) = request(
            &addr,
            "GET",
            "/rl",
            &[("Authorization", "Bearer bad")],
        );
        assert_eq!(status, 401, "第 {i} 次失败不应锁定");
    }
    let (status, head, _) = request(
        &addr,
        "GET",
        "/rl",
        &[("Authorization", "Bearer bad")],
    );
    assert_eq!(status, 429);
    assert!(head.contains("retry-after:"), "{head}");

    let (status, _, _) = request(
        &addr,
        "GET",
        "/rl",
        &[("Authorization", "Bearer right-token")],
    );
    assert_eq!(status, 429, "锁定期内正确令牌也必须被拒绝");
    stop_servers();
}

/// 租户 tenant.ini 收紧输出配额，HTTP 路由命中统一的中文超限文本。
#[test]
fn tenant_quota_applies_to_http_route() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let dir = base.join("routes");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("quota_http.n");
    std::fs::write(
        &file,
        "[f]main\n循环:i=100\n  12345678901234567890\n结束\n",
    )
    .unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/quota", &file.to_string_lossy(), "quotahttp");
    wait_ready(&addr);
    std::fs::write(
        base.join("tenants/quotahttp/tenant.ini"),
        "[配额]\n输出字节 = 100\n",
    )
    .unwrap();
    let (status, _, body) = request(&addr, "GET", "/quota", &[]);
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("执行配额耗尽：输出超过上限"),
        "实际响应：{body}"
    );
    assert!(body.len() < 3000, "输出未被限制：{} 字节", body.len());
    stop_servers();
}

/// 直接验证四类租户配额只能收紧、不能放宽全局上限。
#[test]
fn tenant_quota_limits_tighten_global() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let id = nebula::tenant::TenantId::parse("qdirect").unwrap();
    nebula::tenant::ensure(&id).unwrap();
    std::fs::write(
        base.join("tenants/qdirect/tenant.ini"),
        "[配额]\n指令数 = 500\n执行毫秒 = 10\n输出字节 = 100\n内存字节 = 4096\n",
    )
    .unwrap();
    {
        let _t = nebula::tenant::enter(id.clone());
        let fuel = nebula::quota::Quota::from_settings();
        assert!(fuel.tick(500));
        assert!(!fuel.tick(1));
        assert!(matches!(
            fuel.exceeded(),
            Some(nebula::quota::QuotaKind::Fuel)
        ));

        let output = nebula::quota::Quota::from_settings();
        assert!(output.add_output(100));
        assert!(!output.add_output(1));

        let memory = nebula::quota::Quota::from_settings();
        assert_eq!(memory.max_memory(), 4096);

        let wall = nebula::quota::Quota::from_settings();
        assert!(wall.remaining_wall().is_some());
        std::thread::sleep(Duration::from_millis(30));
        assert!(wall.wall_exceeded());
    }

    // 租户写一个远大于全局的值也不能放宽。
    std::fs::write(
        base.join("tenants/qdirect/tenant.ini"),
        "[配额]\n指令数 = 999999999\n",
    )
    .unwrap();
    {
        let _t = nebula::tenant::enter(id.clone());
        let wide = nebula::quota::Quota::from_settings();
        assert_eq!(wide.fuel_left(), nebula::settings::MAX_FUEL);
        assert!(!wide.tick(nebula::settings::MAX_FUEL + 1));
    }
}

/// 租户密钥只解析到自己的根：拒绝 ../、绝对路径与符号链接。
#[test]
fn tenant_keys_stay_inside_tenant_root() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    for (name, text) in [("keya", "alpha-key"), ("keyb", "beta-key")] {
        let id = nebula::tenant::TenantId::parse(name).unwrap();
        nebula::tenant::ensure(&id).unwrap();
        std::fs::write(base.join("tenants").join(name).join("private/secret.txt"), text).unwrap();
    }

    let d = NebulaDic::from_text(
        "tenant_key.n",
        concat!(
            "[f]main\n",
            "$设置租户 keya$\n",
            "a=$租户密钥 private/secret.txt$\n",
            "$设置租户 keyb$\n",
            "b=$租户密钥 private/secret.txt$\n",
        ),
    );
    let out = dic_run(&d, "main");
    assert!(out.contains("a=alpha-key"), "{out}");
    assert!(out.contains("b=beta-key"), "{out}");

    let d = NebulaDic::from_text(
        "tenant_key_escape.n",
        "[f]main\n$设置租户 keya$\n$租户密钥 ../keyb/private/secret.txt$\n",
    );
    let out = dic_run(&d, "main");
    assert!(out.contains("不能包含 .."), "{out}");

    let d = NebulaDic::from_text(
        "tenant_key_abs.n",
        "[f]main\n$设置租户 keya$\n$租户密钥 /etc/passwd$\n",
    );
    let out = dic_run(&d, "main");
    assert!(out.contains("必须是租户目录下的相对路径"), "{out}");

    let link = base.join("tenants/keya/private/leak.txt");
    let target = base.join("tenants/keyb/private/secret.txt");
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&target, &link).is_ok();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
    if linked {
        let d = NebulaDic::from_text(
            "tenant_key_link.n",
            "[f]main\n$设置租户 keya$\n$租户密钥 private/leak.txt$\n",
        );
        let out = dic_run(&d, "main");
        assert!(out.contains("符号链接"), "{out}");
    }

    // secret://file 在租户作用域内同样只能落在租户根下。
    {
        let id = nebula::tenant::TenantId::parse("keya").unwrap();
        let _t = nebula::tenant::enter(id);
        let config_path = base.join("tenants/keya/app.n");
        let text = nebula::config::resolve_secret("secret://file/private/secret.txt", &config_path)
            .unwrap();
        assert_eq!(text, "alpha-key");
        let err = nebula::config::resolve_secret(
            "secret://file/../keyb/private/secret.txt",
            &config_path,
        )
        .unwrap_err();
        assert!(err.contains("不能包含 ..") || err.contains("越界"), "{err}");
    }
}

/// 系统变量按租户分区：租户内写读互不可见，全局值仍可回退。
#[test]
fn tenant_system_variables_are_partitioned() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let src = concat!(
        "[f]main\n",
        "$系统变量 共享 全局值$\n",
        "$设置租户 vara$\n",
        "$系统变量 局部 甲值$\n",
        "a局部=%局部%\n",
        "a共享=%共享%\n",
        "$清除租户$\n",
        "无租户局部=%局部%\n",
        "$设置租户 varb$\n",
        "b初=%局部%\n",
        "b共享=%共享%\n",
        "$系统变量 局部 乙值$\n",
        "$设置租户 vara$\n",
        "a仍=%局部%\n",
    );
    let d = NebulaDic::from_text("tenant_vars.n", src);
    let out = dic_run(&d, "main");
    assert!(out.contains("a局部=甲值"), "{out}");
    assert!(out.contains("a共享=全局值"), "{out}");
    assert!(out.contains("b共享=全局值"), "{out}");
    assert!(out.contains("a仍=甲值"), "{out}");
    assert!(!out.contains("b初=甲值"), "租户变量泄漏：{out}");
    assert!(!out.contains("无租户局部=甲值"), "租户变量泄漏：{out}");
}

/// 审计记录自动带 tenant 字段，日志文本也带 tenant=前缀。
#[test]
fn tenant_audit_and_logs_are_tagged() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let audit_file = base.join("audit-tenant.log");
    nebula::audit::set_file(&audit_file, 1 << 20, 2).unwrap();
    let log_file = base.join("log-tenant.log");
    let _ = nebula::logger::set_file(&log_file, 1 << 20, 2);
    {
        let id = nebula::tenant::TenantId::parse("audita").unwrap();
        nebula::tenant::ensure(&id).unwrap();
        let _t = nebula::tenant::enter(id);
        nebula::audit::record("tenant.test", "ok", "tester", &[]).unwrap();
        nebula::logger::log(
            nebula::logger::Level::Info,
            "tenant-test",
            "hello",
            &[],
        );
    }
    nebula::audit::close_file();
    nebula::logger::close_file();
    let text = std::fs::read_to_string(&audit_file).unwrap();
    assert!(text.contains("\"tenant\":\"audita\""), "{text}");
    let log = std::fs::read_to_string(&log_file).unwrap();
    assert!(
        log.contains("tenant=audita") || log.contains("\"tenant\":\"audita\""),
        "{log}"
    );
}

/// 租户根切换文件、临时目录与 `%工作目录%`；异步任务继承创建时的租户。
#[test]
fn tenant_scopes_isolate_files_and_tasks() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let src = concat!(
        "[f]main\n",
        "$设置租户 alpha$\n",
        "alpha目录=$租户目录$\n",
        "$写文件 private/a.txt alpha数据$\n",
        "alpha有=$存在文件 private/a.txt$\n",
        "$设置租户 beta$\n",
        "beta目录=$租户目录$\n",
        "beta有=$存在文件 private/a.txt$\n",
        "$设置租户 alpha$\n",
        "异步=t:$写文件 private/t.txt 任务数据$\n",
        "_:$t.执行$\n",
        "_:$t.等待$\n",
        "任务后有=$存在文件 private/t.txt$\n",
        "$清除租户$\n",
        "根目录=$租户目录$\n",
    );
    let d = NebulaDic::from_text("tenant_files.n", src);
    let out = dic_run(&d, "main");
    let text = norm(&out);
    assert!(
        text.contains(&format!(
            "alpha目录={}/tenants/alpha",
            norm(&base.to_string_lossy())
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "beta目录={}/tenants/beta",
            norm(&base.to_string_lossy())
        )),
        "{text}"
    );
    assert!(text.contains("alpha有=true"), "{text}");
    assert!(text.contains("beta有=false"), "{text}");
    assert!(text.contains("任务后有=true"), "{text}");
    assert!(
        text.contains(&format!("根目录={}", norm(&base.to_string_lossy()))),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(base.join("tenants/alpha/private/a.txt")).unwrap(),
        "alpha数据"
    );
    assert_eq!(
        std::fs::read_to_string(base.join("tenants/alpha/private/t.txt")).unwrap(),
        "任务数据"
    );
}

/// 路由在注册时绑定租户，请求头不能改；同一进程不同路由可指向不同租户。
#[test]
fn route_binds_tenant_at_registration() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = test_base();
    let dir = base.join("routes");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("who.n");
    std::fs::write(
        &file,
        "[f]main\n租户=$当前租户$\n目录=$租户目录$\n请求租户=%请求租户%\n",
    )
    .unwrap();
    let port = free_port();
    let addr = start_route_server(port, "/who", &file.to_string_lossy(), "alpha");
    wait_ready(&addr);
    let body = send(&addr, "/who");
    assert!(body.contains("租户=alpha"), "{body}");
    assert!(body.contains("请求租户=alpha"), "{body}");
    assert!(
        norm(&body).contains(&format!("{}/tenants/alpha", norm(&base.to_string_lossy()))),
        "{body}"
    );
    stop_servers();
}

/// 非法租户名在进入前被拒绝，不会产生目录逃逸。
#[test]
fn invalid_tenant_names_are_rejected() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let d = NebulaDic::from_text("tenant_bad.n", "[f]main\n$设置租户 ../逃逸$\n");
    let out = dic_run(&d, "main");
    assert!(
        out.contains("租户名只能包含") || out.contains("报错"),
        "{out}"
    );
}
