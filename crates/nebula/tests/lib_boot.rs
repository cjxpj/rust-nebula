use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nebula::runtime::dict::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_lib_boot_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_lib(base: &Path, name: &str, ini: &str, main: &str) -> PathBuf {
    let dir = base.join("pkg").join(name);
    fs::create_dir_all(&dir).unwrap();
    if !ini.is_empty() {
        fs::write(dir.join("nebula.ini"), ini).unwrap();
    }
    fs::write(dir.join("main.n"), main).unwrap();
    dir
}

fn wait_file(path: &Path, timeout: Duration) {
    let start = Instant::now();
    while !path.is_file() {
        assert!(start.elapsed() < timeout, "等待文件超时：{}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 引擎统一加载 pkg 库：管理面板优先完成初始化与启动广播注册，其余自启库各自独立异步启动，未勾选的不启动。
#[test]
fn engine_boots_panel_first_then_other_libs_async_each() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("boot");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    let panel = write_lib(
        &base,
        "管理面板",
        "名称 = 管理面板\n版本 = 1.0.0\n",
        "\n[f]初始化\n$写文件 %库目录%/panel_init 1$\n\n[广播函数]服务器启动 服务器\n$延迟 300$\n$写文件 %库目录%/panel_ready 1$\n",
    );
    let other_body = "\n[f]初始化\n$写文件 %库目录%/started 1$\n如果:$存在文件 %库目录%/../管理面板/panel_ready$\n    $写文件 %库目录%/saw_panel 1$\n如果尾\n$延迟 500$\n$写文件 %库目录%/done 1$\n";
    let other_b = write_lib(
        &base,
        "OtherB",
        "名称 = OtherB\n版本 = 1.0.0\n自启动 = true\n",
        other_body,
    );
    let other_c = write_lib(
        &base,
        "OtherC",
        "名称 = OtherC\n版本 = 1.0.0\n",
        other_body,
    );
    let disabled = write_lib(
        &base,
        "DisabledD",
        "名称 = DisabledD\n版本 = 1.0.0\n自启动 = false\n",
        "\n[f]初始化\n$写文件 %库目录%/started 1$\n",
    );
    let unsupported = write_lib(
        &base,
        "UnsupportedU",
        "名称 = UnsupportedU\n版本 = 1.0.0\n自启动 = null\n",
        "\n[f]初始化\n$写文件 %库目录%/started 1$\n",
    );
    fs::write(
        app.join("private/system/config/库管理.json"),
        r#"{"OtherC":true,"UnsupportedU":true}"#,
    )
    .unwrap();

    let start = app.join("start.n");
    fs::write(
        &start,
        "$引入 管理面板$\n\n[f]初始化\n服务器:$创建服务器 127.0.0.1:0$\n$服务器.启动$\n\n[f]main\n广播 $服务器启动 %服务器%$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();

    let t0 = Instant::now();
    startup::run_start(&start).expect("启动词库执行失败");
    let boot_elapsed = t0.elapsed();
    assert!(panel.join("panel_init").is_file(), "管理面板应先完成初始化");
    assert!(
        panel.join("panel_ready").is_file(),
        "管理面板的启动广播注册应先完成后再启动其他库"
    );
    assert!(
        boot_elapsed >= Duration::from_millis(250),
        "启动阶段应等待管理面板启动处理器结束，实际 {:?}",
        boot_elapsed
    );

    wait_file(&other_b.join("started"), Duration::from_secs(3));
    wait_file(&other_c.join("started"), Duration::from_secs(3));
    wait_file(&other_b.join("saw_panel"), Duration::from_secs(3));
    wait_file(&other_c.join("saw_panel"), Duration::from_secs(3));
    let t_other = Instant::now();
    wait_file(&other_b.join("done"), Duration::from_secs(3));
    wait_file(&other_c.join("done"), Duration::from_secs(3));
    assert!(
        t_other.elapsed() < Duration::from_millis(900),
        "其余库应各自并发启动（各自 500ms 延迟，串行会超过 1000ms），实际 {:?}",
        t_other.elapsed()
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !disabled.join("started").is_file(),
        "关闭自启动的库不应被引擎加载"
    );
    assert!(
        !unsupported.join("started").is_file(),
        "自启动 = null 的库不应被引擎加载（即使配置表里写着 true）"
    );
    let table = fs::read_to_string(app.join("private/system/config/库管理.json")).unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&table).unwrap_or_else(|e| panic!("配置无效：{e}：{table}"));
    assert_eq!(v["OtherC"], serde_json::json!(true), "{table}");
    assert_eq!(v["OtherB"], serde_json::json!(true), "缺失项应按 nebula.ini 补默认值：{table}");
    assert_eq!(v["DisabledD"], serde_json::json!(false), "{table}");

    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

/// 运行期加载 / 回收：运行期 `$引入`（`import_library_runtime`）立即初始化并登记广播，
/// `回收库`（`unload_library`）清理初始化状态与广播处理器，之后可再次加载。用于面板自启动开关即时生效。
#[test]
fn runtime_load_and_unload_lib_is_effective_and_idempotent() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    let lib = write_lib(
        &base,
        "HotPlug",
        "名称 = HotPlug\n版本 = 1.0.0\n自启动 = false\n",
        concat!(
            "\n[f]初始化\n",
            "$写文件 %库目录%/init 1$\n",
            "\n[广播函数]服务器启动 服务器\n",
            "$写文件 %库目录%/broadcast 1$\n",
        ),
    );

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    assert!(!nebula::runtime::dict::runner::lib_entry_initialized("HotPlug"));

    // 首次运行期加载：初始化体同步执行（写 init 标记），并登记启动广播处理器。
    nebula::runtime::dict::startup::import_library_runtime("HotPlug").expect("运行期加载应成功");
    assert!(nebula::runtime::dict::runner::lib_entry_initialized("HotPlug"), "加载后库应处于已初始化");
    assert!(lib.join("init").is_file(), "加载应同步执行库 [f]初始化");
    let handlers_loaded = nebula::runtime::state::broadcast::count();
    assert!(handlers_loaded >= 1, "加载应登记广播处理器");

    // 幂等：重复加载不报错、不新增广播处理器。
    nebula::runtime::dict::startup::import_library_runtime("HotPlug").expect("重复加载应幂等成功");
    assert_eq!(
        nebula::runtime::state::broadcast::count(),
        handlers_loaded,
        "重复加载不应重复登记广播处理器"
    );

    // 卸载：初始化状态与广播处理器都被清理。
    nebula::runtime::dict::lib_boot::unload_library("HotPlug").expect("运行期卸载应成功");
    assert!(!nebula::runtime::dict::runner::lib_entry_initialized("HotPlug"), "卸载后不应处于已初始化");
    assert!(nebula::runtime::state::broadcast::count() < handlers_loaded, "卸载应移除广播处理器");

    // 卸载后可再次加载并重新初始化（init_cache 已清，初始化体会重跑并写回标记）。
    fs::remove_file(lib.join("init")).unwrap();
    nebula::runtime::dict::startup::import_library_runtime("HotPlug").expect("卸载后应可再次加载");
    assert!(nebula::runtime::dict::runner::lib_entry_initialized("HotPlug"));
    assert!(lib.join("init").is_file(), "重新加载应再次执行库 [f]初始化");

    // 清理，避免影响其它串行测试。
    nebula::runtime::dict::lib_boot::unload_library("HotPlug").ok();
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

/// 运行期卸载库：按 owner 清理该库注册的 HTTP / WS 路由，不影响其它库与无归属路由；
/// 重新加载后路由应重新登记。
#[test]
fn runtime_unload_removes_owned_routes() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug-routes");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    let _lib = write_lib(
        &base,
        "RoutePlug",
        "名称 = RoutePlug\n版本 = 1.0.0\n自启动 = false\n",
        concat!(
            "\n[f]初始化\n",
            "$注册路由 GET /hotplug-route %函数@处理%$\n",
            "$创建WS /hotplug-ws %函数@会话%$\n",
            "\n[函数]处理\n",
            "route-ok\n",
            "\n[函数]会话\n",
            "ws-ok\n",
        ),
    );

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();

    let routes = nebula::net::http::routes();
    let engine_handler: nebula::HttpHandler =
        std::sync::Arc::new(|_req: &nebula::HttpRequest| nebula::HttpResponse::text("engine"));
    routes.register("GET", "/engine-route", engine_handler);

    nebula::runtime::dict::startup::import_library_runtime("RoutePlug").expect("运行期加载应成功");
    assert!(
        routes
            .list()
            .iter()
            .any(|(m, p)| m == "GET" && p == "/hotplug-route"),
        "加载后应登记 HTTP 路由，实际 {:?}",
        routes.list()
    );
    assert!(routes.find_ws("/hotplug-ws").is_some(), "加载后应登记 WS 路由");

    nebula::runtime::dict::lib_boot::unload_library("RoutePlug").expect("运行期卸载应成功");
    assert!(
        !routes
            .list()
            .iter()
            .any(|(m, p)| m == "GET" && p == "/hotplug-route"),
        "卸载后库的 HTTP 路由应被清理，实际 {:?}",
        routes.list()
    );
    assert!(routes.find_ws("/hotplug-ws").is_none(), "卸载后库的 WS 路由应被清理");
    assert!(
        routes.find("GET", "/engine-route").is_some(),
        "无归属路由不应被误清"
    );

    nebula::runtime::dict::startup::import_library_runtime("RoutePlug").expect("卸载后应可再次加载");
    assert!(
        routes
            .list()
            .iter()
            .any(|(m, p)| m == "GET" && p == "/hotplug-route"),
        "重新加载应重新登记 HTTP 路由"
    );

    nebula::runtime::dict::lib_boot::unload_library("RoutePlug").ok();
    routes.unregister("GET", "/engine-route");
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

/// 回收库时引擎自动回收事件监听与定时任务，避免闭包持有已卸载词库造成内存泄漏。
#[test]
fn runtime_unload_reclaims_event_listeners_and_tasks() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug-events");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    let lib = write_lib(
        &base,
        "EventPlug",
        "名称 = EventPlug\n版本 = 1.0.0\n自启动 = false\n",
        concat!(
            "\n[f]初始化\n",
            "事:new $事件$\n",
            "$事.监听 hotplug_event %函数@处理%$\n",
            "\n[函数]处理\n",
            "{\"ok\":true}\n",
        ),
    );

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();

    nebula::runtime::dict::startup::import_library_runtime("EventPlug").expect("运行期加载应成功");
    assert!(
        !nebula::runtime::state::runtime_bus::emit("hotplug_event", &serde_json::json!({})).is_empty(),
        "加载后应登记事件监听"
    );
    let dic_path = lib.join("main.n").to_string_lossy().replace('\\', "/");
    let task_id =
        nebula::runtime::state::runtime_bus::add_task_scheduled(&dic_path, "main", "h", false, false, true)
            .expect("应能登记定时任务");
    assert!(
        nebula::runtime::state::runtime_bus::list_tasks().iter().any(|t| t.id == task_id),
        "定时任务应已登记"
    );

    nebula::runtime::dict::lib_boot::unload_library("EventPlug").expect("运行期卸载应成功");
    assert!(
        nebula::runtime::state::runtime_bus::emit("hotplug_event", &serde_json::json!({})).is_empty(),
        "卸载后应回收该库的事件监听（闭包持有词库会泄漏内存）"
    );
    assert!(
        !nebula::runtime::state::runtime_bus::list_tasks().iter().any(|t| t.id == task_id),
        "卸载后应移除该库的定时任务"
    );

    nebula::runtime::dict::lib_boot::unload_library("EventPlug").ok();
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

/// 异步任务里登记的路由 / 事件监听同样归属到库：异步任务帧挂在库模块上（没有 `_词库路径_`），
/// 回收库时仍要按 owner 清理，否则关闭插件后窗口 / 事件 / 路由残留。
#[test]
fn runtime_unload_reclaims_async_owned_registrations() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug-async-owner");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    write_lib(
        &base,
        "AsyncOwnerPlug",
        "名称 = AsyncOwnerPlug\n版本 = 1.0.0\n自启动 = false\n",
        concat!(
            "\n[f]初始化\n",
            "$跑登记$\n",
            "\n[函数]跑登记\n",
            "异步=任:$登记任务$\n",
            "_:$任.执行$\n",
            "_:$任.等待 5000$\n",
            "\n[函数]登记任务\n",
            "事:new $事件$\n",
            "$事.监听 async_owner_event %函数@处理%$\n",
            "$注册路由 GET /async-owner-route %函数@处理%$\n",
            "\n[函数]处理\n",
            "{\"ok\":true}\n",
        ),
    );

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();

    nebula::runtime::dict::startup::import_library_runtime("AsyncOwnerPlug").expect("运行期加载应成功");
    let routes = nebula::net::http::routes();
    assert!(
        routes
            .list()
            .iter()
            .any(|(m, p)| m == "GET" && p == "/async-owner-route"),
        "异步任务里登记的路由应存在，实际 {:?}",
        routes.list()
    );
    assert!(
        !nebula::runtime::state::runtime_bus::emit("async_owner_event", &serde_json::json!({})).is_empty(),
        "异步任务里登记的事件监听应存在"
    );

    nebula::runtime::dict::lib_boot::unload_library("AsyncOwnerPlug").expect("运行期卸载应成功");
    assert!(
        !routes
            .list()
            .iter()
            .any(|(m, p)| m == "GET" && p == "/async-owner-route"),
        "卸载后异步任务登记的路由应被清理，实际 {:?}",
        routes.list()
    );
    assert!(
        nebula::runtime::state::runtime_bus::emit("async_owner_event", &serde_json::json!({})).is_empty(),
        "卸载后异步任务登记的事件监听应被回收"
    );

    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

/// 库返回的指针不能阻止回收库；自有指针目标存活，指向库模块槽位的指针安全失效。
#[test]
fn runtime_unload_lib_with_escaped_pointers() {
    use nebula::Value;
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug-pointer");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    write_lib(
        &base,
        "PtrPlug",
        "名称 = PtrPlug\n版本 = 1.0.0\n自启动 = false\n",
        concat!(
            "\n[f]初始化\n",
            "*内部:初值\n",
            "普通:原值\n",
            "引用:%&普通%\n",
        ),
    );

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();

    nebula::runtime::dict::startup::import_library_runtime("PtrPlug").expect("运行期加载应成功");
    let module = nebula::runtime::dict::runner::lib_module_get("PtrPlug").expect("库模块应存在");
    let weak = Arc::downgrade(&module);
    let cell_ptr = module.get_raw("内部").expect("内部指针应存在");
    let var_ptr = module.get_raw("引用").expect("引用指针应存在");
    drop(module);
    assert!(matches!(cell_ptr, Value::Ptr(_)), "内部应是 Cell 指针");
    assert!(matches!(var_ptr, Value::Ptr(_)), "引用应是变量指针");

    nebula::runtime::dict::lib_boot::unload_library("PtrPlug").expect("运行期卸载应成功");
    assert!(
        weak.upgrade().is_none(),
        "返回的指针不应持有库模块强引用，否则回收库会泄漏模块"
    );
    if let Value::Ptr(p) = &cell_ptr {
        assert_eq!(
            p.read_target().map(|v| any_string(&v)),
            Some("初值".to_string()),
            "库模块回收后，自有目标槽位仍应由指针自身持有"
        );
        assert!(p.write_target(Value::Str("更新".to_string())));
        assert_eq!(
            p.read_target().map(|v| any_string(&v)),
            Some("更新".to_string())
        );
    }
    if let Value::Ptr(p) = &var_ptr {
        assert!(p.read_target().is_none(), "指向已回收库模块槽位的指针不应指向残留帧");
        assert!(!p.write_target(Value::Str("写入".to_string())));
    }

    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

/// 运行期加载的库在事件回调里仍需读到本库模块变量（`[f]初始化` 里声明的 `.变量`）。
#[test]
fn runtime_loaded_lib_event_reads_module_vars() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug-module-state");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    let lib = write_lib(
        &base,
        "ModStatePlug",
        "名称 = ModStatePlug\n版本 = 1.0.0\n自启动 = false\n",
        concat!(
            "\n[f]初始化\n",
            ".配置值:就绪\n",
            "事:new $事件$\n",
            "$事.监听 modstate_probe %函数@读值%$\n",
            "\n[函数]读值\n",
            "$写文件 %库目录%/seen %配置值%$\n",
        ),
    );

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();

    nebula::runtime::dict::startup::import_library_runtime("ModStatePlug").expect("运行期加载应成功");
    // 由另一个词库触发事件，模拟面板等宿主调用方持有自己的词库根帧。
    let caller = nebula::NebulaDic::from_text(
        "caller.n",
        "\n[f]main\n事:new $事件$\n$事.发送 modstate_probe 甲$\n",
    );
    nebula::dic_run(&caller, "main");
    let seen = fs::read_to_string(lib.join("seen")).unwrap_or_default();
    assert_eq!(seen.trim(), "就绪", "回调应能读到库模块变量，实际：{seen:?}");

    nebula::runtime::dict::lib_boot::unload_library("ModStatePlug").ok();
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
    for s in nebula::net::http::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}

fn any_string(v: &nebula::Value) -> String {
    match v {
        nebula::Value::Str(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

/// 非法库名不能被运行期加载 / 回收；管理面板不能被 `$回收库$` 回收。
#[test]
fn runtime_lib_ops_reject_illegal_names_and_panel() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("hotplug-guard");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    assert!(nebula::runtime::dict::startup::import_library_runtime("../evil").is_err(), "路径穿越应被拒绝");
    assert!(nebula::runtime::dict::lib_boot::unload_library("a/b").is_err(), "路径分隔符应被拒绝");
    assert!(nebula::runtime::dict::lib_boot::unload_library("管理面板").is_err(), "不得回收管理面板");

    let _ = fs::remove_dir_all(&base);
}
