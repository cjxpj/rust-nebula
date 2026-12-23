//! 临时探针：验证管理面板 WS 的包管理函数（库列表 / 删库）。

use std::path::PathBuf;

#[test]
fn pkg_manager_functions_probe() {
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::base::paths::set_program_dir(&assets.to_string_lossy());
    let app = std::env::temp_dir().join(format!("nebula-pkg-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private")).unwrap();
    nebula::base::paths::set_app_dir_force(&app.to_string_lossy());

    let ws = assets.join("pkg").join("管理面板").join("WS").join("main.n");
    let d = nebula::NebulaDic::from_file(&ws.to_string_lossy()).unwrap();
    nebula::runtime::dict::runner::dic_run(&d, "main");
    let dir_out = nebula::runtime::dict::runner::call_func(&d, "列目录", &[r#"{"path":"."}"#.to_string()]);
    eprintln!("DIR={dir_out}");
    let out = nebula::runtime::dict::runner::call_func(&d, "库列表", &[]);
    eprintln!("LIST={out}");
    assert!(out.contains("BeerFrp"), "库列表缺少 BeerFrp：{out}");
    assert!(out.contains("管理面板"), "库列表缺少管理面板：{out}");
    assert!(!out.contains("Ngrok"), "Ngrok 已迁到云端，不应出现在内置库列表：{out}");

    let lib = assets.join("pkg").join("_pkgtest");
    let _ = std::fs::remove_dir_all(&lib);
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("main.n"), "[f]main\nok\n").unwrap();
    std::fs::write(
        lib.join("nebula.ini"),
        "名称 = _pkgtest\n版本 = 0.0.1\n自启动 = true\n",
    )
    .unwrap();
    let listed = nebula::runtime::dict::runner::call_func(&d, "库列表", &[]);
    let lv: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let item = lv["libs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"].as_str() == Some("_pkgtest"))
        .expect("库列表缺少临时库");
    assert_eq!(item["autoStart"].as_bool(), Some(true), "应读取自启动字段：{listed}");
    let set = nebula::runtime::dict::runner::call_func(
        &d,
        "设置库自启动",
        &[r#"{"name":"_pkgtest","enabled":false}"#.to_string()],
    );
    eprintln!("AUTOSTART={set}");
    assert!(set.contains("\"ok\""), "设置自启动失败：{set}");
    let set_json: serde_json::Value = serde_json::from_str(&set).expect("设置自启动应返回纯 JSON");
    assert_eq!(set_json["immediate"].as_bool(), Some(true), "应返回即时生效状态：{set}");
    // 勾选开关只写库管理自己的配置，不改库的 nebula.ini。
    let ini = std::fs::read_to_string(lib.join("nebula.ini")).unwrap();
    assert!(ini.contains("自启动 = true"), "nebula.ini 不应被改写：{ini}");
    let cfg = app.join("private/system/config/库管理.json");
    let cfg_text = std::fs::read_to_string(&cfg).expect("缺少库管理自启动配置文件");
    let cv: serde_json::Value = serde_json::from_str(&cfg_text).unwrap();
    assert_eq!(cv["_pkgtest"].as_bool(), Some(false), "配置未写入开关：{cfg_text}");
    let listed2 = nebula::runtime::dict::runner::call_func(&d, "库列表", &[]);
    let lv2: serde_json::Value = serde_json::from_str(&listed2).unwrap();
    let item2 = lv2["libs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"].as_str() == Some("_pkgtest"))
        .expect("库列表缺少临时库");
    assert_eq!(item2["autoStart"].as_bool(), Some(false), "关闭后应未勾选：{listed2}");
    let out2 = nebula::runtime::dict::runner::call_func(&d, "删库", &[r#"{"name":"_pkgtest"}"#.to_string()]);
    eprintln!("REMOVE={out2}");
    assert!(out2.contains("\"ok\""), "删库失败：{out2}");
    assert!(!lib.exists(), "临时库目录未删除");

    // 自启动 = null：面板不显示勾选（autoStartDeclared=false）、配置表即使有 true 也不启用，且拒绝开启。
    let null_lib = assets.join("pkg").join("_pkgtest_null");
    let _ = std::fs::remove_dir_all(&null_lib);
    std::fs::create_dir_all(&null_lib).unwrap();
    std::fs::write(null_lib.join("main.n"), "[f]main\nok\n").unwrap();
    std::fs::write(
        null_lib.join("nebula.ini"),
        "名称 = _pkgtest_null\n版本 = 0.0.1\n自启动 = null\n",
    )
    .unwrap();
    let null_cfg = app.join("private/system/config/库管理.json");
    std::fs::write(&null_cfg, r#"{"_pkgtest_null":true}"#).unwrap();
    let listed_null = nebula::runtime::dict::runner::call_func(&d, "库列表", &[]);
    let lnv: serde_json::Value = serde_json::from_str(&listed_null).unwrap();
    let null_item = lnv["libs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"].as_str() == Some("_pkgtest_null"))
        .expect("库列表缺少 null 声明库");
    assert_eq!(null_item["autoStartDeclared"].as_bool(), Some(false), "{listed_null}");
    assert_eq!(null_item["autoStart"].as_bool(), Some(false), "{listed_null}");
    let null_set = nebula::runtime::dict::runner::call_func(
        &d,
        "设置库自启动",
        &[r#"{"name":"_pkgtest_null","enabled":true}"#.to_string()],
    );
    assert!(null_set.contains("不支持自启动"), "应拒绝开启不支持自启动的库：{null_set}");
    let _ = std::fs::remove_dir_all(&null_lib);
    let _ = std::fs::remove_file(&null_cfg);

    // 面板开关即时生效：打开自启动后立即加载库（写初始化标记），关闭后立即卸载。
    let hp_lib = assets.join("pkg").join("_hotplug_probe");
    let _ = std::fs::remove_dir_all(&hp_lib);
    std::fs::create_dir_all(&hp_lib).unwrap();
    std::fs::write(
        hp_lib.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/hot_init 1$\n",
    )
    .unwrap();
    std::fs::write(
        hp_lib.join("nebula.ini"),
        "名称 = _hotplug_probe\n版本 = 0.0.1\n自启动 = false\n",
    )
    .unwrap();
    assert!(!nebula::runtime::dict::runner::lib_entry_initialized("_hotplug_probe"));
    let hp_on = nebula::runtime::dict::runner::call_func(
        &d,
        "设置库自启动",
        &[r#"{"name":"_hotplug_probe","enabled":true}"#.to_string()],
    );
    assert!(hp_on.contains("\"ok\""), "打开自启动失败：{hp_on}");
    assert!(nebula::runtime::dict::runner::lib_entry_initialized("_hotplug_probe"), "开关打开后库应立即加载");
    assert!(hp_lib.join("hot_init").is_file(), "立即加载应执行库 [f]初始化");
    let hp_off = nebula::runtime::dict::runner::call_func(
        &d,
        "设置库自启动",
        &[r#"{"name":"_hotplug_probe","enabled":false}"#.to_string()],
    );
    assert!(hp_off.contains("\"ok\""), "关闭自启动失败：{hp_off}");
    assert!(!nebula::runtime::dict::runner::lib_entry_initialized("_hotplug_probe"), "开关关闭后库应立即卸载");
    let _ = std::fs::remove_dir_all(&hp_lib);

    // 管理面板路由登记后按库管理勾选表加载自启动库：执行库初始化。
    let auto_lib = assets.join("pkg").join("_autostart_probe");
    let _ = std::fs::remove_dir_all(&auto_lib);
    std::fs::create_dir_all(&auto_lib).unwrap();
    std::fs::write(
        auto_lib.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/started.txt 1$\n",
    )
    .unwrap();
    let cfg_dir = app.join("private/system/config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(cfg_dir.join("库管理.json"), r#"{"_autostart_probe":true}"#).unwrap();
    nebula::runtime::dict::runner::clear_lib_init_done();
    let db = app
        .join("database")
        .join("data.db")
        .to_string_lossy()
        .replace('\\', "/");
    let src = format!(
        "\n[f]main\n连接:$打开sqlite {db}$\n$全局变量 全局数据库 %连接%$\n建:CREATE TABLE IF NOT EXISTS fs_files (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)\n吞:$连接.执行 %建%$\n"
    );
    let cd = nebula::NebulaDic::from_text("connect.n", &src);
    nebula::runtime::dict::runner::dic_run(&cd, "main");
    let panel_main = assets.join("pkg").join("管理面板").join("main.n");
    let pd = nebula::NebulaDic::from_file(&panel_main.to_string_lossy()).unwrap();
    nebula::runtime::dict::runner::dic_run(&pd, "main");
    nebula::runtime::dict::startup::boot_pkg_libraries();
    // 自启动库由引擎各自异步初始化：等初始化写出的标记文件。
    let mut tries = 0;
    while !auto_lib.join("started.txt").is_file() {
        assert!(tries < 200, "库管理未按勾选表启动自启动库");
        std::thread::sleep(std::time::Duration::from_millis(10));
        tries += 1;
    }
    let _ = std::fs::remove_dir_all(&auto_lib);

    let _ = std::fs::remove_dir_all(&app);
}
