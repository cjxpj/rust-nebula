use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::net::http::http_types::HttpRequest;
use nebula::runtime::dict::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_startup_{}_{}_{}",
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

/// 启动词库先建好服务器并存入全局变量，库广播函数读取服务器对象后注入路由。
#[test]
fn start_dic_exposes_server_object_to_library_broadcast() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("inject");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("测试库");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(
        lib.join("nebula.ini"),
        "名称 = 测试库\n版本 = 1.0.0\n描述 = 启动注入测试\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[广播函数]服务器启动 服务器\n$服务器.注册路由 GET /probe %库目录%/探针.n 探针$\n",
    )
    .unwrap();
    std::fs::write(lib.join("探针.n"), "\n[函数]探针\nprobe-ok\n").unwrap();

    let start = app.join("start.n");
    std::fs::write(
        &start,
        "*:$引入 测试库$\n\n[f]初始化\n服务器:$创建服务器 127.0.0.1:0$\n$服务器.启动$\n\n[f]main\n广播 $服务器启动 %服务器%$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let out = startup::run_start(&start).expect("启动词库执行失败");
    // 广播函数在独立线程执行，等路由登记完成。
    let mut tries = 0;
    while nebula::net::http::routes().find("GET", "/probe").is_none() {
        assert!(tries < 200, "库广播函数未把路由注入服务器；输出：{out}");
        std::thread::sleep(std::time::Duration::from_millis(10));
        tries += 1;
    }

    let req = HttpRequest {
        method: "GET".to_string(),
        path: "/probe".to_string(),
        params: Default::default(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
        remote_addr: "127.0.0.1".to_string(),
    };
    let resp = nebula::net::http::routes()
        .find("GET", "/probe")
        .expect("路由未注册")(&req);
    assert_eq!(String::from_utf8_lossy(&resp.body), "probe-ok");

    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// 启动文件夹里的 `%函数@名%` 可跨文件取同词库函数，不需要同名库文件夹。
#[test]
fn start_dir_function_can_be_referenced() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("func_ref");
    let app = base.join("data");
    let start_dir = base.join("start");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&start_dir).unwrap();
    std::fs::write(
        start_dir.join("main.n"),
        "\n[f]main\n路由函数:%函数@路由处理%\n结果:$路由函数 你好$\n%结果%\n",
    )
    .unwrap();
    std::fs::write(
        start_dir.join("路由.n"),
        "\n[函数]路由处理 路径\n命中 %参数1%\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    let out = startup::run_start_dir(&start_dir).expect("启动文件夹执行失败");
    assert!(out.contains("命中 你好"), "跨文件函数引用失败：{out}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 动态启动库：执行库初始化并登记广播函数，后续 `广播 $服务器启动` 会分发到它。
#[test]
fn start_library_runs_init_and_registers_broadcast() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("start_lib");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let on = pkg.join("自启库");
    let off = pkg.join("关闭库");
    for d in [&app, &on, &off] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(
        on.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/init.txt 1$\n\n[广播函数]服务器启动 服务器\n$写文件 %库目录%/started.txt 1$\n",
    )
    .unwrap();
    std::fs::write(
        off.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/init.txt 1$\n",
    )
    .unwrap();

    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::dict::startup::import_library_runtime("自启库").expect("引入库失败");
    assert!(on.join("init.txt").is_file(), "引入库未执行 [f]初始化");
    nebula::runtime::dict::startup::import_library_runtime("自启库").expect("重复引入失败");
    let n = nebula::runtime::state::broadcast::emit("服务器启动", &nebula::Value::Str("测试".into()));
    assert!(n >= 1, "启动库未登记服务器启动广播");
    let mut tries = 0;
    while !on.join("started.txt").is_file() {
        assert!(tries < 200, "启动库未收到服务器启动广播");
        std::thread::sleep(std::time::Duration::from_millis(10));
        tries += 1;
    }
    assert!(!off.join("init.txt").exists(), "未启动的库不应被加载");

    let _ = std::fs::remove_dir_all(&base);
}

/// 库已加载 / 库已启用：前者看运行期初始化，后者看自启动配置，两者互不替代。
#[test]
fn lib_loaded_builtin_reflects_init_state() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("lib_loaded");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("已加载库");
    let enabled = pkg.join("已启用库");
    for d in [&app, &lib, &enabled] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(lib.join("main.n"), "\n[f]初始化\n.就绪:true\n").unwrap();
    std::fs::write(enabled.join("main.n"), "\n[f]初始化\n.就绪:true\n").unwrap();
    std::fs::write(enabled.join("nebula.ini"), "名称 = 已启用库\n自启动 = true\n").unwrap();
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::base::paths::set_app_dir_force(&app.to_string_lossy());
    nebula::runtime::dict::runner::clear_lib_init_done();
    let d = nebula::NebulaDic::from_text(
        "probe.n",
        "\n[函数]检查 名\n果:$库已加载 \"%名%\"$\n%果%\n\n[函数]启用 名\n果:$库已启用 \"%名%\"$\n%果%\n",
    );
    let before = nebula::runtime::dict::runner::call_func(&d, "检查", &["已加载库".to_string()]);
    assert_eq!(before.trim(), "false", "未加载时应为 false：{before}");
    let missing = nebula::runtime::dict::runner::call_func(&d, "检查", &["不存在库".to_string()]);
    assert_eq!(missing.trim(), "false", "不存在的库应为 false：{missing}");
    let enabled_loaded = nebula::runtime::dict::runner::call_func(&d, "检查", &["已启用库".to_string()]);
    assert_eq!(
        enabled_loaded.trim(),
        "false",
        "已启用但未加载应为 false：{enabled_loaded}"
    );
    let on = nebula::runtime::dict::runner::call_func(&d, "启用", &["已启用库".to_string()]);
    assert_eq!(on.trim(), "true", "自启动为 true 的库应视为已启用：{on}");
    let off = nebula::runtime::dict::runner::call_func(&d, "启用", &["已加载库".to_string()]);
    assert_eq!(off.trim(), "false", "没写自启动的库不应视为已启用：{off}");
    nebula::runtime::dict::startup::import_library_runtime("已加载库").expect("引入库失败");
    let after = nebula::runtime::dict::runner::call_func(&d, "检查", &["已加载库".to_string()]);
    assert_eq!(after.trim(), "true", "加载后应为 true：{after}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 函数正文里的运行期 `$引入 <库名>$` 应执行目标库的 `[f]初始化`（安装后热载靠它即时生效）。
#[test]
fn runtime_import_in_body_runs_library_init() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("runtime_import_body");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("热载 库");
    for d in [&app, &lib] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(
        lib.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/init.txt 1$\n",
    )
    .unwrap();
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::base::paths::set_app_dir_force(&app.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    let d = nebula::NebulaDic::from_text(
        "probe.n",
        "\n[f]main\n异步=t:$引入 热载 库$\n_:$t.执行$\n_:$!t.等待 5000$\nok\n",
    );
    let out = nebula::runtime::dict::runner::dic_run(&d, "main");
    assert!(
        lib.join("init.txt").is_file(),
        "运行期 $引入 未执行库初始化：{out}"
    );
    let _ = std::fs::remove_dir_all(&base);
}
