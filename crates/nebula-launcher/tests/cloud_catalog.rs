//! 云端库清单：从 GitHub 现拉云端库（无网络时空清单），以及内置库精确判定。
//!
//! 覆盖两件事：
//!   1. `pkg_catalog` 能读出 cloud-pkg 下的库并给出正确安装地址；
//!   2. `pkg_list` 的 builtin 判定是精确匹配，cloud-pkg 前缀的库不会被误标成内置。

use std::path::PathBuf;

use serde_json::Value as Json;

/// 程序目录是进程级全局量，两个用例必须串行，否则互相改 layout 会导致读目录读到别的路径。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn call(ws: &nebula::NebulaDic, func: &str) -> Json {
    let raw = nebula::runner::call_func(ws, func, &[]);
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{func} 不是合法 JSON（{e}）：{raw}"))
}

fn call_with(ws: &nebula::NebulaDic, func: &str, arg: &str) -> Json {
    let raw = nebula::runner::call_func(ws, func, &[arg.to_string()]);
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{func} 不是合法 JSON（{e}）：{raw}"))
}

#[test]
fn cloud_catalog_lists_repo_libs_and_builtin_is_exact() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    // 预热库头（[JSON] 常量在库入口里注册，call_func 自己不跑库头）。
    let panel = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");

    let ws_path = assets
        .join("pkg")
        .join("管理面板")
        .join("WS")
        .join("main.n");
    let ws = nebula::NebulaDic::from_file(&ws_path.to_string_lossy()).expect("加载 WS 词库失败");

    let catalog = call(&ws, "网络库列表");
    let libs = catalog["libs"]
        .as_array()
        .unwrap_or_else(|| panic!("清单缺 libs：{catalog}"));
    // 云端库从 GitHub 现拉：无网络时为空数组，有网络时每项地址 / docs 字段必须正确。
    for item in libs {
        let name = item["name"].as_str().unwrap_or("");
        assert_eq!(
            item["source"],
            Json::String(format!("github.com/cjxpj/rust-nebula/cloud-pkg/{name}")),
            "{name} 的安装地址不对：{item}"
        );
        assert!(
            item["docs"].is_boolean(),
            "{name} 的 docs 应是布尔：{item}"
        );
    }

    let listed = call(&ws, "库列表");
    let installed = listed["libs"]
        .as_array()
        .unwrap_or_else(|| panic!("库列表缺 libs：{listed}"));
    // ffmpeg / 海龟绘图 已从内置 assets/pkg 移走，不该出现在本地库列表里。
    for item in installed {
        let name = item["name"].as_str().unwrap_or("");
        assert!(
            name != "ffmpeg" && name != "海龟绘图",
            "{name} 不应还在内置库列表：{listed}"
        );
    }
    // 仍在内置库的必须是 builtin=true（精确匹配没把内置库误伤）。
    assert!(
        installed.iter().all(|x| x["builtin"] == true),
        "内置库应全部标记 builtin：{listed}"
    );
}

/// 单库文档：库管理「查看文档」按 pkg/<库>/文档库/ 现读，不再依赖 面板文档库 登记。
#[test]
fn library_docs_read_from_pkg_dir() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    let panel = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");

    let ws_path = assets
        .join("pkg")
        .join("管理面板")
        .join("WS")
        .join("main.n");
    let ws = nebula::NebulaDic::from_file(&ws_path.to_string_lossy()).expect("加载 WS 词库失败");

    // 库列表带文档标记：管理面板 有 文档库/，初始化 库没有。
    let listed = call(&ws, "库列表");
    let libs = listed["libs"].as_array().expect("库列表缺 libs");
    let panel_item = libs
        .iter()
        .find(|x| x["name"] == "管理面板")
        .unwrap_or_else(|| panic!("库列表缺 管理面板：{listed}"));
    assert_eq!(panel_item["docs"], Json::Bool(true), "管理面板 应标记有文档");
    let init_item = libs.iter().find(|x| x["name"] == "初始化");
    if let Some(item) = init_item {
        assert_eq!(item["docs"], Json::Bool(false), "初始化 没有文档：{listed}");
    }

    // 单库文档列表：总览.md 固定第一，路径统一成 扩展库/<库>/<文件>.md。
    let docs = call_with(&ws, "文档列表", r#"{"lib":"管理面板"}"#);
    let list = docs["list"].as_array().expect("文档列表缺 list");
    assert!(!list.is_empty(), "管理面板 应列出文档：{docs}");
    assert_eq!(
        list[0]["path"],
        Json::String("扩展库/管理面板/总览.md".into()),
        "总览.md 应排第一：{docs}"
    );

    // 正文读取仍走 文档定位：按路径解析到 pkg/管理面板/文档库/。
    let one = call_with(&ws, "文档获取", r#"{"doc":"扩展库/管理面板/总览.md"}"#);
    let html = one["content"].as_str().unwrap_or("");
    assert!(!html.is_empty(), "应能读到库文档正文：{one}");

    // 没装到 pkg 的云端库也能列文档、读正文（统一从 GitHub 现拉，无网络时跳过）。
    let catalog = call(&ws, "网络库列表");
    let has_cloud = catalog["libs"]
        .as_array()
        .map(|a| a.iter().any(|x| x["name"] == "海龟绘图"))
        .unwrap_or(false);
    if has_cloud {
        let cloud_docs = call_with(&ws, "文档列表", r#"{"lib":"海龟绘图"}"#);
        let cloud_list = cloud_docs["list"].as_array().expect("云端文档列表缺 list");
        assert_eq!(
            cloud_list.first().map(|x| x["path"].clone()),
            Some(Json::String("扩展库/海龟绘图/总览.md".into())),
            "云端库总览.md 应排第一：{cloud_docs}"
        );
        let cloud_one = call_with(
            &ws,
            "文档获取",
            r#"{"doc":"扩展库/海龟绘图/总览.md"}"#,
        );
        assert!(
            !cloud_one["content"].as_str().unwrap_or("").is_empty(),
            "应能读到未下载云端库的文档正文：{cloud_one}"
        );
    }

    // 非法库名不返回任何文档，不能靠 ../ 越过 pkg 目录。
    let bad = call_with(&ws, "文档列表", r#"{"lib":"../管理面板"}"#);
    assert_eq!(bad["list"].as_array().map(|a| a.len()), Some(0), "应拒绝路径穿越：{bad}");

    // 网络库没装到 pkg/ 时 installed=false（ffmpeg 在云端仓库）。
    if let Some(item) = catalog["libs"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"] == "ffmpeg"))
    {
        assert_eq!(item["installed"], Json::Bool(false), "ffmpeg 未下载：{catalog}");
    }
}
