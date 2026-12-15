//! 面板菜单与库配置入口回归。
//!
//! 扩展库不再在启动时往左侧菜单注入条目：菜单里只有面板自己的内置页面，
//! 各库配置页由库管理卡片的「打开配置」按需执行 `入口/配置.n` 后打开。
//! 这里钉住「菜单只有内置项」「库列表能识别配置入口」「打开配置能执行配置入口」三件事。

use std::path::PathBuf;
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
    // 分组按编号唯一：重新初始化 / 重复登记不应在左侧多出第二个同名分组。
    let groups = v["groups"].as_array().cloned().unwrap_or_default();
    let mut ids = std::collections::HashSet::new();
    for group in &groups {
        let id = group["id"].as_str().unwrap_or("");
        assert!(ids.insert(id.to_string()), "菜单分组 {id} 重复：{v}");
    }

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
    let out = nebula::runner::call_func(&d, "导航菜单", &[]);
    let v: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("导航菜单 返回的不是合法 JSON（{e}）：{out}"));
    let count = v["groups"]
        .as_array()
        .map(|a| a.iter().filter(|g| g["id"].as_str() == Some("设置")).count())
        .unwrap_or(0);
    assert_eq!(count, 1, "同名菜单分组应只有一份：{v}");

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
    // 失败响应本身必须是 JSON：执行完配置入口后调用方的 `@错误{…}` 模板要还在，
    // 否则前端拿到的是一段 `_结构N.error::…@错误` 文本，只会提示「执行失败」。
    let bv: serde_json::Value = serde_json::from_str(&bad)
        .unwrap_or_else(|e| panic!("失败响应不是合法 JSON（{e}）：{bad}"));
    assert_eq!(bv["status"].as_str(), Some("error"), "失败响应缺 status：{bv}");

    let _ = std::fs::remove_dir_all(&app);
}

/// 递归复制目录：为旧式配置入口造一个独立的 pkg。
fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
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

/// 造一个只带 `入口/配置.n` 的库；`body` 是 打开配置 的函数体。
fn write_config_lib(pkg: &std::path::Path, name: &str, body: &str) {
    let lib = pkg.join(name);
    std::fs::create_dir_all(lib.join("入口")).unwrap();
    std::fs::write(
        lib.join("main.n"),
        format!("\n[JSON]配置页\npage=?\ntitle=?\nicon=?\n\n[公开函数]初始化\n返回 true\n"),
    )
    .unwrap();
    std::fs::write(
        lib.join("入口/配置.n"),
        format!("\n$引入 {name}\n\n[公开函数]打开配置\n{body}"),
    )
    .unwrap();
}

/// 旧式配置入口：`返回 @配置页{…}` 与裸 `@配置页响应{…}` 结构块都要能打开。
///
/// 配置入口是按需执行的（`$执行词库函数` 不跑目标文件头部），库头部里的
/// `[JSON]` 模板因此不在作用域。结构块必须按空对象起步，否则整块退化成
/// `_结构N.键::值@类型` 文本，面板只会报「配置入口没有返回页面 JSON」。
#[test]
fn open_legacy_config_entry_returns_page() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("legacy-config");
    let pkg = app.join("pkg");
    copy_dir(&assets.join("pkg"), &pkg);
    write_config_lib(
        &pkg,
        "旧库甲",
        "返回 @配置页{\n    page::legacy-a\n    title::旧库甲\n    icon::Box\n}\n",
    );
    write_config_lib(
        &pkg,
        "旧库乙",
        "@配置页响应{\n    page::legacy-b\n    title::旧库乙\n}\n",
    );
    // 返回不是 JSON 时的失败响应：执行完配置入口后调用方的 `@错误{…}` 模板必须还在。
    write_config_lib(&pkg, "坏库", "这里只有一段文本\n");

    nebula::layout::set_program_dir(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();
    let d = dic_of(&pkg.join("管理面板").join("WS").join("main.n"));
    nebula::runner::dic_run(&d, "main");

    for (name, page) in [("旧库甲", "legacy-a"), ("旧库乙", "legacy-b")] {
        let out = nebula::runner::call_func(
            &d,
            "打开库配置",
            &[format!("{{\"name\":\"{name}\"}}")],
        );
        let v: serde_json::Value = serde_json::from_str(&out)
            .unwrap_or_else(|e| panic!("{name} 打开配置返回的不是合法 JSON（{e}）：{out}"));
        assert_eq!(v["page"].as_str(), Some(page), "{name} 配置页 id 不对：{v}");
    }

    // 入口返回文本而不是 JSON：失败响应本身也得是 JSON，前端才能拿到 error。
    let bad = nebula::runner::call_func(&d, "打开库配置", &[r#"{"name":"坏库"}"#.to_string()]);
    let bv: serde_json::Value = serde_json::from_str(&bad)
        .unwrap_or_else(|e| panic!("失败响应不是合法 JSON（{e}）：{bad}"));
    assert_eq!(bv["status"].as_str(), Some("error"), "失败响应缺 status：{bv}");
    assert!(
        bv["error"].as_str().unwrap_or("").contains("没有返回页面 JSON"),
        "失败原因不对：{bv}"
    );

    let _ = std::fs::remove_dir_all(&app);
}
