//! 面板菜单与库管理面板扫描回归。
//!
//! 菜单由两部分组成：面板内置项（source:panel）与库管理遍历 `pkg/<库名>/管理面板/页面/`
//! 生成的库菜单项（source:library，htmlFile 指向库内页面）。库不再需要 `入口/配置.n`，
//! 库管理卡片也不再提供「打开配置」；面板事件处理函数统一放在库根 `注册管理面板.n`。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 用例会改写进程级布局与菜单全局变量，串行执行避免互相覆盖。
static SERIAL: Mutex<()> = Mutex::new(());

/// 准备临时数据目录与仓库资源目录，并清空进程级的菜单 / 初始化状态。
fn prepare(tag: &str) -> (PathBuf, PathBuf) {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = std::env::temp_dir().join(format!("nebula-panel-menu-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private")).unwrap();

    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::value::global_var().set_raw("面板菜单项", nebula::Value::Str("[]".into()));
    nebula::value::global_var().set_raw("面板菜单组", nebula::Value::Str("[]".into()));
    nebula::runner::clear_lib_init_done();
    (assets, app)
}

fn dic_of(path: &Path) -> nebula::runner::NebulaDic {
    nebula::NebulaDic::from_file(&path.to_string_lossy())
        .unwrap_or_else(|e| panic!("加载 {} 失败：{e}", path.display()))
}

fn panel_dic(assets: &Path) -> nebula::runner::NebulaDic {
    dic_of(&assets.join("pkg").join("管理面板").join("main.n"))
}

/// 面板初始化会调用 `db_*`；先按启动词库的方式打开全局数据库并放进全局变量。
fn connect_db(root: &Path) {
    let db = root
        .join("database")
        .join("data.db")
        .to_string_lossy()
        .replace('\\', "/");
    let src = format!(
        "\n[f]main\n连接:$打开sqlite {db}$\n$全局变量 全局数据库 %连接%$\n建:CREATE TABLE IF NOT EXISTS fs_files (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)\n吞:$连接.执行 %建%$\n"
    );
    let d = nebula::NebulaDic::from_text("connect.n", &src);
    nebula::runner::dic_run(&d, "main");
}

fn panel_ws_dic(base: &Path) -> nebula::runner::NebulaDic {
    dic_of(&base.join("pkg").join("管理面板").join("WS").join("main.n"))
}

fn parse_menu(d: &nebula::runner::NebulaDic) -> serde_json::Value {
    let out = nebula::runner::call_func(d, "导航菜单", &[]);
    serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("导航菜单 返回的不是合法 JSON（{e}）：{out}"))
}

/// 导航菜单：面板内置项带 source:panel；库自带的管理面板页由扫描生成，带 source:library。
/// BeerFrp 内置库自带 `管理面板/`，因此必须出现在「设置」分组里并指向库内 HTML。
#[test]
fn panel_menu_includes_builtin_and_library_items() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("menu");

    // 左侧菜单只收录运行期已加载的库：按引擎启动流程先引入 BeerFrp。
    nebula::startup::import_library_runtime("BeerFrp").expect("引入 BeerFrp 失败");

    let d = panel_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    let v = parse_menu(&d);
    let items = v["items"].as_array().cloned().unwrap_or_default();
    assert!(!items.is_empty(), "面板菜单不应为空：{v}");

    let mut lib_item = None;
    for item in &items {
        let id = item["id"].as_str().unwrap_or("");
        let source = item["source"].as_str().unwrap_or("");
        assert!(
            source == "panel" || source == "library",
            "菜单项 {id} 来源非法（{source}）：{v}"
        );
        if id == "lib-BeerFrp" {
            lib_item = Some(item);
        }
    }
    let lib_item = lib_item.unwrap_or_else(|| panic!("缺少 BeerFrp 管理面板菜单项：{v}"));
    assert_eq!(lib_item["title"].as_str(), Some("BeerFrp"), "{v}");
    assert_eq!(lib_item["group"].as_str(), Some("设置"), "{v}");
    assert_eq!(lib_item["icon"].as_str(), Some("Connection"), "{v}");
    assert_eq!(
        lib_item["htmlFile"].as_str(),
        Some("pkg/BeerFrp/管理面板/页面/index.html"),
        "{v}"
    );
    // 库内带 管理面板/文档/ 时菜单项带 docLib，供右键「查看文档」定位库文档。
    assert_eq!(lib_item["docLib"].as_str(), Some("BeerFrp"), "{v}");

    // 分组按编号唯一：重新初始化 / 重复登记不应在左侧多出第二个同名分组。
    let groups = v["groups"].as_array().cloned().unwrap_or_default();
    let mut ids = std::collections::HashSet::new();
    for group in &groups {
        let id = group["id"].as_str().unwrap_or("");
        assert!(ids.insert(id.to_string()), "菜单分组 {id} 重复：{v}");
    }

    let _ = std::fs::remove_dir_all(&app);
}

/// 库管理扫描：带 `管理面板/页面/menu.json` + 页面的库自动生成菜单项，
/// 没写 menu.json 时默认 `index.html`、设置分组、Box 图标；没有页面目录的忽略。
#[test]
fn pkg_panel_menu_scans_library_folders() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("scan");
    let pkg = app.join("pkg");
    copy_dir(&assets.join("pkg"), &pkg);

    let custom = pkg.join("自定义库");
    std::fs::create_dir_all(custom.join("管理面板").join("页面")).unwrap();
    std::fs::write(
        custom.join("main.n"),
        "\n[f]初始化\n就绪:true\n",
    )
    .unwrap();
    std::fs::write(custom.join("管理面板").join("页面").join("menu.json"), r#"{"title":"自定义","icon":"Cpu","group":"设置","parent":"工具","order":33}"#).unwrap();
    std::fs::write(custom.join("管理面板").join("页面").join("index.html"), "<div>自定义配置</div>").unwrap();
    std::fs::create_dir_all(custom.join("管理面板").join("文档")).unwrap();

    let bare = pkg.join("无菜单库");
    std::fs::create_dir_all(bare.join("管理面板").join("页面")).unwrap();
    std::fs::write(bare.join("main.n"), "\n[f]初始化\n就绪:true\n").unwrap();
    std::fs::write(bare.join("管理面板").join("页面").join("index.html"), "<div>默认</div>").unwrap();

    let no_page = pkg.join("无页面库");
    std::fs::create_dir_all(&no_page).unwrap();
    std::fs::write(no_page.join("main.n"), "\n[f]初始化\n返回 true\n").unwrap();
    std::fs::write(no_page.join("注册管理面板.n"), "[函数]状态\n{}\n").unwrap();

    // 有页面但未加载的库：事件没登记，不应出现在左侧菜单。
    let unloaded = pkg.join("未加载库");
    std::fs::create_dir_all(unloaded.join("管理面板").join("页面")).unwrap();
    std::fs::write(unloaded.join("main.n"), "\n[f]初始化\n返回 true\n").unwrap();
    std::fs::write(
        unloaded.join("管理面板").join("页面").join("index.html"),
        "<div>未加载</div>",
    )
    .unwrap();

    // 勾选了自启动的库：初始化线程还没跑完也要显示菜单（启动瞬间不能缺项）。
    let enabled = pkg.join("已启用库");
    std::fs::create_dir_all(enabled.join("管理面板").join("页面")).unwrap();
    std::fs::write(enabled.join("main.n"), "\n[f]初始化\n就绪:true\n").unwrap();
    std::fs::write(enabled.join("nebula.ini"), "名称 = 已启用库\n自启动 = true\n").unwrap();
    std::fs::write(
        enabled.join("管理面板").join("页面").join("index.html"),
        "<div>已启用</div>",
    )
    .unwrap();

    nebula::layout::set_program_dir(&app.to_string_lossy());
    // 自定义库 / 无菜单库按引擎启动流程引入后才登记菜单；未加载库保持未引入。
    nebula::startup::import_library_runtime("自定义库").expect("引入 自定义库 失败");
    nebula::startup::import_library_runtime("无菜单库").expect("引入 无菜单库 失败");
    let d = panel_dic(&app);
    nebula::runner::dic_run(&d, "main");
    let v = parse_menu(&d);
    let items = v["items"].as_array().cloned().unwrap_or_default();

    let find = |id: &str| {
        items
            .iter()
            .find(|it| it["id"].as_str() == Some(id))
            .cloned()
            .unwrap_or_else(|| panic!("菜单缺少 {id}：{v}"))
    };
    let c = find("lib-自定义库");
    assert_eq!(c["title"].as_str(), Some("自定义"), "{v}");
    assert_eq!(c["icon"].as_str(), Some("Cpu"), "{v}");
    assert_eq!(c["parent"].as_str(), Some("工具"), "{v}");
    assert_eq!(c["order"].as_i64(), Some(33), "{v}");
    assert_eq!(c["htmlFile"].as_str(), Some("pkg/自定义库/管理面板/页面/index.html"), "{v}");
    assert_eq!(c["source"].as_str(), Some("library"), "{v}");
    assert_eq!(c["docLib"].as_str(), Some("自定义库"), "{v}");

    let b = find("lib-无菜单库");
    assert_eq!(b["title"].as_str(), Some("无菜单库"), "{v}");
    assert_eq!(b["icon"].as_str(), Some("Box"), "{v}");
    assert_eq!(b["group"].as_str(), Some("设置"), "{v}");
    assert_eq!(b["htmlFile"].as_str(), Some("pkg/无菜单库/管理面板/页面/index.html"), "{v}");
    assert!(b.get("docLib").is_none(), "没有 管理面板/文档/ 的库不应带 docLib：{v}");
    assert!(items.iter().all(|it| it["id"].as_str() != Some("lib-无页面库")), "没有页面不应生成菜单：{v}");
    assert!(
        items.iter().all(|it| it["id"].as_str() != Some("lib-未加载库")),
        "未加载的库不应生成菜单：{v}"
    );
    let e = find("lib-已启用库");
    assert_eq!(e["title"].as_str(), Some("已启用库"), "{v}");
    assert_eq!(e["source"].as_str(), Some("library"), "{v}");

    let _ = std::fs::remove_dir_all(&app);
}

/// 带 `管理面板/` 的库不再强制自启动：只按库管理勾选表引入，且自启动开关可以取消。
#[test]
fn pkg_panel_library_autostart_follows_config() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("autoload");
    let pkg = app.join("pkg");
    copy_dir(&assets.join("pkg"), &pkg);
    let lib = pkg.join("带面板库");
    std::fs::create_dir_all(lib.join("管理面板").join("页面")).unwrap();
    std::fs::write(lib.join("管理面板").join("页面").join("index.html"), "<div>面板</div>").unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 带面板库\n自启动 = true\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[f]初始化\n忽:$写文件 %库目录%/loaded.txt 1$\n",
    )
    .unwrap();

    nebula::layout::set_program_dir(&app.to_string_lossy());
    connect_db(&app);
    let d = panel_dic(&app);
    nebula::runner::dic_run(&d, "main");
    let marker = lib.join("loaded.txt");
    // 首次启动还没有勾选记录：没写 自启动 记录时不因带 管理面板/ 而强制引入。
    assert!(!marker.is_file(), "未勾选自启动的带面板库不应自动引入");

    // 首次进入库列表按 nebula.ini 记录默认开关；此时可以取消勾选。
    let listed = nebula::runner::call_func(&d, "库列表", &[]);
    let lv: serde_json::Value =
        serde_json::from_str(&listed).unwrap_or_else(|e| panic!("库列表 返回非法 JSON（{e}）：{listed}"));
    let item = lv["libs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"].as_str() == Some("带面板库"))
        .unwrap_or_else(|| panic!("库列表缺少带面板库：{listed}"));
    assert_eq!(item["autoStart"].as_bool(), Some(true), "应读取自启动字段：{listed}");
    assert!(item.get("autoStartLocked").is_none(), "库列表不应再输出 autoStartLocked：{listed}");
    let set = nebula::runner::call_func(
        &d,
        "设置库自启动",
        &[r#"{"name":"带面板库","enabled":false}"#.to_string()],
    );
    assert!(set.contains("\"ok\""), "带面板库应允许关闭自启动：{set}");
    let set = nebula::runner::call_func(
        &d,
        "设置库自启动",
        &[r#"{"name":"带面板库","enabled":true}"#.to_string()],
    );
    assert!(set.contains("\"ok\""), "带面板库应允许开启自启动：{set}");

    nebula::startup::boot_pkg_libraries();
    for _ in 0..50 {
        if marker.is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(marker.is_file(), "勾选自启动的带面板库应被引入");

    let _ = std::fs::remove_dir_all(&app);
}

/// `加菜单组` 同编号重复调用只保留一份（库重新初始化不会多出「设置」）。
#[test]
fn add_menu_group_is_idempotent() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("group-idempotent");

    let d = panel_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    for _ in 0..2 {
        nebula::runner::call_func(
            &d,
            "加菜单组",
            &[
                "设置".to_string(),
                "设置".to_string(),
                "Setting".to_string(),
                "95".to_string(),
            ],
        );
    }
    let v = parse_menu(&d);
    let count = v["groups"]
        .as_array()
        .map(|a| a.iter().filter(|g| g["id"].as_str() == Some("设置")).count())
        .unwrap_or(0);
    assert_eq!(count, 1, "同名菜单分组应只有一份：{v}");

    let _ = std::fs::remove_dir_all(&app);
}

/// 库列表不再输出配置入口标记，库管理卡片也不再据此显示「打开配置」。
#[test]
fn pkg_list_has_no_config_entry_field() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("no-config-flag");

    let d = panel_ws_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    let out = nebula::runner::call_func(&d, "库列表", &[]);
    let v: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("库列表 返回的不是合法 JSON（{e}）：{out}"));
    let libs = v["libs"].as_array().cloned().unwrap_or_default();
    assert!(!libs.is_empty(), "库列表不应为空：{v}");
    for lib in &libs {
        assert!(lib.get("config").is_none(), "库列表不应再包含 config 字段：{lib}");
    }
    let updated = libs
        .iter()
        .find(|i| i["name"].as_str() == Some("管理面板"))
        .and_then(|i| i["updated"].as_i64())
        .unwrap_or(0);
    assert!(updated > 0, "库列表应返回 updated（库时间）：{v}");

    let _ = std::fs::remove_dir_all(&app);
}

/// 递归复制目录：为扫描用例造一个独立的 pkg。
fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}
