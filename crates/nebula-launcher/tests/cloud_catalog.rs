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
    // 写一份刚更新的空缓存，避免用例触发后台云端刷新（不依赖外网）。
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    std::fs::write(
        dir.join("private").join("库索引.json"),
        format!(r#"{{"version":1,"updated":{now},"packages":{{}}}}"#),
    )
    .unwrap();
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
    // 云库清单来自主仓总目录：packages 是仓库地址数组，条目的 source 必须是数组里的地址。
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let catalog_text = std::fs::read_to_string(repo.join("pkg-list.json")).expect("读取 pkg-list.json");
    let catalog: Json = serde_json::from_str(&catalog_text).expect("pkg-list.json 不是合法 JSON");
    let addresses: Vec<&str> = catalog["packages"]
        .as_array()
        .unwrap_or_else(|| panic!("pkg-list.json 的 packages 应是仓库地址数组：{catalog}"))
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(addresses.len(), 12, "总目录应列出 12 个云库仓库：{catalog}");
    for item in libs {
        let name = item["name"].as_str().unwrap_or("");
        let source = item["source"].as_str().unwrap_or("");
        assert!(
            addresses.iter().any(|a| a.trim_end_matches('/') == source.trim_end_matches('/')),
            "{name} 的安装地址不在总目录里：{item}"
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

    // 没装到 pkg 的云端库也能列文档、读正文：直接从库内 文档/插件/<库名>/ 读取，不联网。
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

    let catalog = call(&ws, "网络库列表");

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

/// 读取 nebula.ini 的单个字段（缩进行并入上一字段）。
fn ini_value(text: &str, key: &str) -> String {
    let mut out = String::new();
    let mut collecting = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if raw.starts_with([' ', '\t']) {
            if collecting {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(line);
            }
            continue;
        }
        collecting = false;
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                out = v.trim().to_string();
                collecting = true;
            }
        }
    }
    out
}

/// 按 cloud-pkg 各库的 nebula.ini 生成本机索引缓存里的 packages 对象。
fn cloud_packages_map(repo: &std::path::Path) -> Json {
    let mut map = serde_json::Map::new();
    let root = repo.join("cloud-pkg");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("读取 cloud-pkg")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let ini = std::fs::read_to_string(dir.join("nebula.ini")).expect("读取云库 nebula.ini");
        let title = ini_value(&ini, "名称");
        let name: String = title.chars().filter(|c| !c.is_whitespace()).collect();
        let docs = dir.join("文档库").is_dir() || dir.join("文档.md").is_file();
        map.insert(
            name,
            serde_json::json!({
                "address": ini_value(&ini, "地址").trim_end_matches('/'),
                "title": title,
                "author": ini_value(&ini, "作者"),
                "version": ini_value(&ini, "版本"),
                "desc": ini_value(&ini, "描述"),
                "icon": ini_value(&ini, "图标"),
                "adapt": ini_value(&ini, "适配版本"),
                "docs": docs,
            }),
        );
    }
    Json::Object(map)
}

/// private/库索引.json 驱动云库列表：条目字段、图标 raw 地址、docs 布尔与损坏缓存兜底。
#[test]
fn cloud_index_cache_drives_panel_catalog() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packages = cloud_packages_map(&repo);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let index = serde_json::json!({
        "version": 1,
        "updated": now,
        "packages": packages,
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
    std::env::set_var("NEBULA_PKG_LIST_URL", "http://127.0.0.1:1/pkg-list.json");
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
    assert_eq!(libs.len(), 12, "应列出 pkg-list.json 的 12 个库：{list}");
    let ai = libs
        .iter()
        .find(|x| x["name"] == "AI协作")
        .unwrap_or_else(|| panic!("缺 AI协作：{list}"));
    assert_eq!(ai["source"], Json::String("github.com/cjxpj/nebula-ai".into()));
    assert_eq!(
        ai["icon"],
        Json::String(
            "https://gh-proxy.com/https://raw.githubusercontent.com/cjxpj/nebula-ai/main/资源/图标.svg"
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

    std::env::remove_var("NEBULA_PKG_LIST_URL");
    nebula::layout::set_app_dir_force(&old_app);
    let _ = std::fs::remove_dir_all(&base);
}

/// 本机 HTTP 服务：同时提供总目录（地址数组）与仓库根 nebula.ini，{PORT} 会替换成本机端口。
fn serve_index_with_manifest(
    catalog_template: String,
    manifest_template: String,
) -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定本地测试端口失败");
    let addr = listener.local_addr().unwrap();
    let port = addr.port().to_string();
    let catalog_body = catalog_template.replace("{PORT}", &port);
    let manifest_body = manifest_template.replace("{PORT}", &port);
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let handle = std::thread::spawn(move || {
        while !stop2.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("");
                    let body = if path.contains("pkg-list.json") {
                        &catalog_body
                    } else {
                        &manifest_body
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (
        format!("http://127.0.0.1:{}/pkg-list.json", addr.port()),
        stop,
        handle,
    )
}

/// 启动预下载只补录了本地库（updated=0）时，面板先返回现有缓存并后台逐个仓库刷新，完成后缓存合并完整列表。
#[test]
fn partial_preflight_index_syncs_full_catalog() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    let catalog_tpl =
        r#"{"version":1,"packages":["127.0.0.1:{PORT}/nebula-demo"]}"#.to_string();
    let manifest_tpl = "名称 = 云端演示\n作者 = test\n地址 = 127.0.0.1:{PORT}/nebula-demo\n版本 = 1.0.0\n适配版本 = 6\n".to_string();
    let (url, stop, handle) = serve_index_with_manifest(catalog_tpl, manifest_tpl);
    std::env::set_var("NEBULA_PKG_LIST_URL", &url);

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

    // 手动刷新时立即返回现有缓存并启动后台刷新，不阻塞等待全部仓库。
    let first = call_with(&ws, "网络库列表", r#"{"refresh":true}"#);
    assert_eq!(first["refreshing"], Json::Bool(true), "应标记后台刷新中：{first}");
    let first_libs = first["libs"].as_array().expect("清单缺 libs");
    let first_names: Vec<&str> = first_libs.iter().filter_map(|x| x["name"].as_str()).collect();
    assert_eq!(first_libs.len(), 1, "应先返回已有本地补录：{first}");
    assert!(first_names.contains(&"管理面板"), "应含本地补录：{first_names:?}");

    // 后台逐个读取仓库 nebula.ini 并写回缓存，完成后 updated 时间戳与全部条目齐全。
    let index_path = base.join("private").join("库索引.json");
    let mut saved = Json::Null;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&index_path) {
            if let Ok(v) = serde_json::from_str::<Json>(&text) {
                if v["updated"].as_u64().unwrap_or(0) > 0
                    && v["packages"]["云端演示"].is_object()
                {
                    saved = v;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        saved["updated"].as_u64().unwrap_or(0) > 0,
        "后台刷新完成后 updated 应写入时间戳：{saved}"
    );
    assert!(saved["packages"]["云端演示"].is_object(), "{saved}");
    assert!(saved["packages"]["管理面板"].is_object(), "{saved}");

    let list = call(&ws, "网络库列表");
    assert_eq!(list["refreshing"], Json::Bool(false), "刷新结束后应清掉标记：{list}");
    let libs = list["libs"].as_array().expect("清单缺 libs");
    let names: Vec<&str> = libs.iter().filter_map(|x| x["name"].as_str()).collect();
    assert_eq!(libs.len(), 2, "应合并 1 个云库与本地补录条目：{list}");
    assert!(names.contains(&"云端演示"), "应包含云库 云端演示：{names:?}");
    assert!(names.contains(&"管理面板"), "应保留本地补录：{names:?}");
    let cloud = libs
        .iter()
        .find(|x| x["name"] == "云端演示")
        .unwrap_or_else(|| panic!("缺云端演示：{list}"));
    assert_eq!(cloud["version"], Json::String("1.0.0".into()), "{cloud}");
    assert_eq!(
        cloud["source"],
        Json::String(
            url.replace("/pkg-list.json", "/nebula-demo")
                .replace("http://", "")
        ),
        "{cloud}"
    );

    std::env::remove_var("NEBULA_PKG_LIST_URL");
    nebula::layout::set_app_dir_force(&old_app);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&base);
}

/// 缓存只有本地补录（updated=0）时，普通打开（未传 refresh）也自动后台刷新，可下载列表恢复完整。
#[test]
fn stale_cache_auto_refreshes_catalog() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());

    let catalog_tpl =
        r#"{"version":1,"packages":["127.0.0.1:{PORT}/nebula-demo"]}"#.to_string();
    let manifest_tpl = "名称 = 云端演示\n作者 = test\n地址 = 127.0.0.1:{PORT}/nebula-demo\n版本 = 1.0.0\n适配版本 = 6\n".to_string();
    let (url, stop, handle) = serve_index_with_manifest(catalog_tpl, manifest_tpl);
    std::env::set_var("NEBULA_PKG_LIST_URL", &url);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!(
        "nebula_cloud_auto_{}_{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(base.join("private")).unwrap();
    let partial = serde_json::json!({
        "version": 1,
        "updated": 0,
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

    // 不传 refresh 也要识别到缓存过期并启动后台刷新。
    let first = call(&ws, "网络库列表");
    assert_eq!(first["refreshing"], Json::Bool(true), "普通打开应自动后台刷新：{first}");

    let index_path = base.join("private").join("库索引.json");
    let mut saved = Json::Null;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&index_path) {
            if let Ok(v) = serde_json::from_str::<Json>(&text) {
                if v["updated"].as_u64().unwrap_or(0) > 0
                    && v["packages"]["云端演示"].is_object()
                {
                    saved = v;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        saved["packages"]["云端演示"].is_object(),
        "后台刷新应补齐云端库：{saved}"
    );

    std::env::remove_var("NEBULA_PKG_LIST_URL");
    nebula::layout::set_app_dir_force(&old_app);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&base);
}
