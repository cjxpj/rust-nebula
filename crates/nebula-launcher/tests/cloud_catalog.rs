//! 云端库清单：从主仓总目录拉取并缓存到 private/库索引.json（无网络时空清单），以及内置库精确判定。
//!
//! 覆盖两件事：
//!   1. `pkg_catalog` 能读出索引里的云库并给出独立仓库的安装地址；
//!   2. `pkg_list` 的 builtin 判定是精确匹配，云库独立仓库地址不会被误标成内置。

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

/// 临时数据目录：库列表 / 云库索引会往 app_dir 写 private/，避免落到仓库目录。
fn temp_app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula-cloud-catalog-{}-{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("private")).unwrap();
    dir
}

#[test]
fn cloud_catalog_lists_repo_libs_and_builtin_is_exact() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = temp_app("repo");
    let old_app = nebula::layout::app_dir();
    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());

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
    // 云库清单来自主仓总目录：地址必须与主仓 pkg-index.json 的条目一致（中文库用 ASCII 短名）。
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let catalog_text = std::fs::read_to_string(repo.join("pkg-index.json")).expect("读取 pkg-index.json");
    let catalog: Json = serde_json::from_str(&catalog_text).expect("pkg-index.json 不是合法 JSON");
    for item in libs {
        let name = item["name"].as_str().unwrap_or("");
        let expected = catalog["packages"][name]["address"]
            .as_str()
            .unwrap_or_else(|| panic!("pkg-index.json 缺少库 {name}"));
        assert_eq!(
            item["source"],
            Json::String(expected.to_string()),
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
    nebula::layout::set_app_dir_force(&old_app);
    let _ = std::fs::remove_dir_all(&app);
}

/// 单库文档：库管理「查看文档」按 pkg/<库>/文档库/ 现读，不再依赖 面板文档库 登记。
#[test]
fn library_docs_read_from_pkg_dir() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = temp_app("docs");
    let old_app = nebula::layout::app_dir();
    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());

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
        // 独立仓库尚未创建 / 无网络时文档列表为空，此时跳过正文断言。
        if !cloud_list.is_empty() {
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
    nebula::layout::set_app_dir_force(&old_app);
    let _ = std::fs::remove_dir_all(&app);
}

/// private/库索引.json 驱动云库列表：条目字段、图标 raw 地址、docs 布尔与损坏缓存兜底。
#[test]
fn cloud_index_cache_drives_panel_catalog() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let catalog: Json = serde_json::from_str(
        &std::fs::read_to_string(repo.join("pkg-index.json")).expect("读取 pkg-index.json"),
    )
    .expect("pkg-index.json 不是合法 JSON");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let index = serde_json::json!({
        "version": 1,
        "updated": now,
        "packages": catalog["packages"],
    });
    let base = std::env::temp_dir().join(format!(
        "nebula_cloud_index_{}_{}",
        std::process::id(),
        now
    ));
    let _ = std::fs::create_dir_all(base.join("private"));
    std::fs::write(
        base.join("private").join("库索引.json"),
        serde_json::to_vec(&index).unwrap(),
    )
    .unwrap();
    // 损坏缓存兜底用例不依赖外网：把同步刷新地址指到不可达的本机端口。
    std::env::set_var("NEBULA_PKG_INDEX_URL", "http://127.0.0.1:1/pkg-index.json");
    let old_app = nebula::layout::app_dir();
    nebula::layout::set_app_dir_force(&base.to_string_lossy());

    let panel = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");
    let ws_path = assets
        .join("pkg")
        .join("管理面板")
        .join("WS")
        .join("main.n");
    let ws = nebula::NebulaDic::from_file(&ws_path.to_string_lossy()).expect("加载 WS 词库失败");

    let list = call(&ws, "网络库列表");
    let libs = list["libs"].as_array().expect("清单缺 libs");
    assert_eq!(libs.len(), 12, "应列出 pkg-index.json 的 12 个库：{list}");
    let ai = libs
        .iter()
        .find(|x| x["name"] == "AI协作")
        .unwrap_or_else(|| panic!("缺 AI协作：{list}"));
    assert_eq!(ai["source"], Json::String("github.com/cjxpj/nebula-ai".into()));
    assert_eq!(
        ai["icon"],
        Json::String(
            "https://ghproxy.net/https://raw.githubusercontent.com/cjxpj/nebula-ai/main/资源/图标.svg"
                .into()
        ),
        "图标地址应走 ghproxy 镜像按独立仓库地址生成：{ai}"
    );
    assert_eq!(ai["docs"], Json::Bool(true), "AI协作 应有文档：{ai}");
    assert_eq!(ai["installed"], Json::Bool(false), "云库未装到 pkg：{ai}");

    // 损坏缓存不应让云库列表抛错：解析失败按空清单兜底。
    std::fs::write(base.join("private").join("库索引.json"), "{坏缓存").unwrap();
    let broken = call(&ws, "网络库列表");
    assert_eq!(broken["libs"].as_array().map(|a| a.len()), Some(0), "{broken}");

    std::env::remove_var("NEBULA_PKG_INDEX_URL");
    nebula::layout::set_app_dir_force(&old_app);
    let _ = std::fs::remove_dir_all(&base);
}

/// 本机只响应一次的 HTTP 服务：用于为面板总目录拉取提供离线可复现的远端响应。
fn serve_once(body: String) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定本地测试端口失败");
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (
        format!("http://127.0.0.1:{}/pkg-index.json", addr.port()),
        handle,
    )
}

/// 启动预下载只补录了本地库（updated=0）时，面板首次列表必须同步拉取完整云库总目录。
#[test]
fn partial_preflight_index_syncs_full_catalog() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let catalog: Json = serde_json::from_str(
        &std::fs::read_to_string(repo.join("pkg-index.json")).expect("读取 pkg-index.json"),
    )
    .expect("pkg-index.json 不是合法 JSON");
    let full = serde_json::json!({
        "version": 1,
        "packages": catalog["packages"],
    });
    let (url, handle) = serve_once(full.to_string());
    std::env::set_var("NEBULA_PKG_INDEX_URL", &url);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!(
        "nebula_cloud_partial_{}_{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(base.join("private")).unwrap();
    let partial = serde_json::json!({
        "version": 1,
        "packages": {
            "管理面板": {
                "address": "github.com/cjxpj/rust-nebula/管理面板",
                "title": "管理面板",
                "version": "4.0.1"
            }
        }
    });
    std::fs::write(
        base.join("private").join("库索引.json"),
        serde_json::to_vec(&partial).unwrap(),
    )
    .unwrap();

    let old_app = nebula::layout::app_dir();
    nebula::layout::set_app_dir_force(&base.to_string_lossy());
    let panel = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");
    let ws_path = assets
        .join("pkg")
        .join("管理面板")
        .join("WS")
        .join("main.n");
    let ws = nebula::NebulaDic::from_file(&ws_path.to_string_lossy()).expect("加载 WS 词库失败");

    // 只调用一次列表：必须由这一次调用完成「同步拉取 → 合并本地补录 → 返回完整列表」。
    let list = call(&ws, "网络库列表");
    let libs = list["libs"].as_array().expect("清单缺 libs");
    let names: Vec<&str> = libs.iter().filter_map(|x| x["name"].as_str()).collect();
    assert_eq!(libs.len(), 13, "应合并 12 个云库与本地补录条目：{list}");
    assert!(names.contains(&"AI协作"), "应包含云库 AI协作：{names:?}");
    assert!(names.contains(&"管理面板"), "应保留本地补录：{names:?}");

    let saved: Json = serde_json::from_str(
        &std::fs::read_to_string(base.join("private").join("库索引.json")).unwrap(),
    )
    .unwrap();
    assert!(
        saved["updated"].as_u64().unwrap_or(0) > 0,
        "同步拉取后 updated 应写入时间戳：{saved}"
    );
    assert!(saved["packages"]["AI协作"].is_object(), "{saved}");
    assert!(saved["packages"]["管理面板"].is_object(), "{saved}");

    std::env::remove_var("NEBULA_PKG_INDEX_URL");
    nebula::layout::set_app_dir_force(&old_app);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&base);
}
