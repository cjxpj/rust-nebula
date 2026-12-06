//! 面板菜单与库配置入口回归。
//!
//! 扩展库不再在启动时往左侧菜单注入条目：菜单里只有面板自己的内置页面，
//! 各库配置页由库管理卡片的「打开配置」按需执行 `入口/配置.n` 后打开。
//! 这里钉住「菜单只有内置项」「库列表能识别配置入口」「打开配置能执行配置入口」三件事。

use std::path::PathBuf;
use std::sync::Mutex;

/// 用例会改写进程级布局与菜单系统变量，串行执行避免互相覆盖。
static SERIAL: Mutex<()> = Mutex::new(());

/// 准备临时数据目录与仓库资源目录，并清空进程级的菜单 / 初始化状态。
fn prepare(tag: &str) -> (PathBuf, PathBuf) {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = std::env::temp_dir().join(format!("nebula-panel-menu-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private")).unwrap();

    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::value::system_var().set_raw("面板菜单项", nebula::Value::Str("[]".into()));
    nebula::runner::clear_lib_init_done();
    (assets, app)
}

fn dic_of(path: &std::path::Path) -> nebula::runner::NebulaDic {
    nebula::NebulaDic::from_file(&path.to_string_lossy())
        .unwrap_or_else(|e| panic!("加载 {} 失败：{e}", path.display()))
}

fn panel_dic(assets: &std::path::Path) -> nebula::runner::NebulaDic {
    dic_of(&assets.join("pkg").join("管理面板").join("main.n"))
}

fn panel_ws_dic(assets: &std::path::Path) -> nebula::runner::NebulaDic {
    dic_of(&assets.join("pkg").join("管理面板").join("WS").join("main.n"))
}

/// 导航菜单：面板内置项带 source:panel 标记，扩展库注入的项没有。
///
/// 用数据自带的来源标记判断，不从源码反推 id 清单：面板以后加菜单项只要走 加面板分组项
/// 就自动合法，不会误报；库若用 加菜单项/加分组项/加菜单项JSON 注入，该项没有 source，
/// 这里会红。
#[test]
fn panel_menu_has_no_library_items() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("empty");

    let d = panel_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    let out = nebula::runner::call_func(&d, "导航菜单", &[]);
    let v: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("导航菜单 返回的不是合法 JSON（{e}）：{out}"));
    let items = v["items"].as_array().cloned().unwrap_or_default();
    assert!(!items.is_empty(), "面板内置菜单不应为空：{v}");
    for item in &items {
        let id = item["id"].as_str().unwrap_or("");
        assert_eq!(
            item["source"].as_str(),
            Some("panel"),
            "菜单项 {id} 缺 source:panel 标记（疑似扩展库注入）：{v}"
        );
    }

    let _ = std::fs::remove_dir_all(&app);
}

/// 库列表：识别 `入口/配置.n`，没有配置入口的库标记为 false。
#[test]
fn pkg_list_reports_config_entry() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("config-flag");

    let d = panel_ws_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    let out = nebula::runner::call_func(&d, "库列表", &[]);
    let v: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("库列表 返回的不是合法 JSON（{e}）：{out}"));
    let libs = v["libs"].as_array().cloned().unwrap_or_default();
    let find = |name: &str| {
        libs.iter()
            .find(|i| i["name"].as_str() == Some(name))
            .cloned()
            .unwrap_or_else(|| panic!("库列表缺少 {name}：{v}"))
    };
    assert_eq!(
        find("BeerFrp")["config"].as_bool(),
        Some(true),
        "BeerFrp 的入口/配置.n 未被识别"
    );
    assert_eq!(
        find("管理面板")["config"].as_bool(),
        Some(false),
        "管理面板不应标记配置入口"
    );
    // 库管理卡片显示「更新时间」：库目录 mtime（Unix 秒），应为正数。
    let updated = find("管理面板")["updated"].as_i64().unwrap_or(0);
    assert!(updated > 0, "库列表应返回 updated（库目录 mtime）：{v}");

    let _ = std::fs::remove_dir_all(&app);
}

/// 打开配置：执行库的 入口/配置.n，并原样返回 page / title。
#[test]
fn open_lib_config_runs_entry() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("open-config");

    let d = panel_ws_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    let req = r#"{"name":"BeerFrp"}"#.to_string();
    let out = nebula::runner::call_func(&d, "打开库配置", &[req]);
    let v: serde_json::Value = serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("打开配置 返回的不是合法 JSON（{e}）：{out}"));
    assert_eq!(v["status"].as_str(), Some("ok"), "配置入口执行失败：{v}");
    assert_eq!(v["page"].as_str(), Some("beerfrp-panel"), "配置页 id 不对：{v}");
    // 首次打开配置时只补本库的模板，其他库不预生成。
    let cfg = app.join("private/system/config/BeerFrp.yaml");
    assert!(cfg.is_file(), "打开配置应把库自带的配置模板补到 private/system/config");

    // 配置入口注册的面板事件必须能转发：目标路径不能依赖 %库目录%（执行配置入口时不可用）。
    let status = nebula::runner::call_func(
        &d,
        "转发事件",
        &["frp_status".to_string(), "{}".to_string()],
    );
    assert!(
        status.contains("\"status\":\"ok\""),
        "frp_status 没有转发到 BeerFrp 面板：{status}"
    );

    // 没有配置入口的库应返回可读错误，而不是 panic。
    let bad = nebula::runner::call_func(
        &d,
        "打开库配置",
        &[r#"{"name":"管理面板"}"#.to_string()],
    );
    assert!(
        bad.contains("没有配置入口"),
        "没有配置入口的库应返回可读错误：{bad}"
    );

    let _ = std::fs::remove_dir_all(&app);
}
