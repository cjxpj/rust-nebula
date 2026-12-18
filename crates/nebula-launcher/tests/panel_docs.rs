//! `/docs` 公开文档页回归：默认返回 404，开启「公开文档」后直出面板前端产物，关闭或面板关闭时返回 404。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// 全局布局（程序目录 / 数据目录）是进程级的，两个用例必须串行。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// 发一个最简 GET，返回（状态码，响应体）。
fn http_get(port: u16, path: &str) -> (u16, String) {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        path, port
    );
    sock.write_all(req.as_bytes()).unwrap();
    sock.flush().unwrap();
    let mut raw = Vec::new();
    sock.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

/// 与其它面板测试一致：程序目录指回仓库资源，数据目录落到临时目录。
fn prepare(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("nebula-panel-docs-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("private")).unwrap();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&root.to_string_lossy());
    root
}

/// 面板初始化会调用 `db_*`；先按启动词库的方式打开全局数据库并放进全局变量。
fn connect_db(root: &std::path::Path) {
    let db = root
        .join("database")
        .join("data.db")
        .to_string_lossy()
        .replace('\\', "/");
    let src = format!(
        "\n[f]main\n连接:$打开sqlite {db}$\n$全局变量 全局数据库 %连接%$\n建:CREATE TABLE IF NOT EXISTS fs_files (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)\n吞:$连接.执行 %建%$\n"
    );
    let d = nebula::NebulaDic::from_text("connect.n", &src);
    nebula::dic_run(&d, "main");
}

fn call_method(
    cls: &nebula::model::ClassInstance,
    name: &str,
    list: Vec<nebula::Value>,
) -> nebula::Value {
    let f = cls
        .fn_map
        .get(name)
        .unwrap_or_else(|| panic!("缺少 {name} 方法"))
        .clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args { list },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (f)(&mut inputs).unwrap_or_else(|e| panic!("{name} 失败：{e}"))
}

#[test]
fn docs_page_follows_public_document_switch() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let root = prepare("switch");
    connect_db(&root);
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");

    // 跑一遍面板入口初始化（写面板开关、配置模块变量）。
    let panel = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");

    let port = free_port();
    let create = nebula::funcs::get_func("创建服务器").unwrap();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("创建服务器".into()),
                nebula::Value::Str(format!("127.0.0.1:{port}")),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    let srv = (create.func)(&mut inputs).expect("创建服务器失败");
    let nebula::Value::Class(cls) = &srv else {
        panic!("服务器应是对象");
    };
    // 路由直接传 `文档页` 函数值（主词库已导入 WS/静态.n），注册点保存主词库的 dic / scope。
    let entry = d
        .data
        .dic_funcs
        .get("函数")
        .and_then(|list| list.iter().find(|e| e.trigger == "文档页"))
        .expect("主词库应包含 文档页");
    let func = nebula::Value::Func(nebula::model::FuncBox::from_entry(entry));
    let method = cls
        .fn_map
        .get("注册路由")
        .expect("缺少 注册路由 方法")
        .clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        d.data.clone(),
        d.val.clone(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("注册路由".into()),
                nebula::Value::Str("GET".into()),
                nebula::Value::Str("/docs".into()),
                func,
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (method)(&mut inputs).expect("注册路由失败");
    call_method(cls, "启动", vec![nebula::Value::Str("启动".into())]);
    std::thread::sleep(Duration::from_millis(200));

    // 默认关闭：/docs 返回 404。
    let (status, _) = http_get(port, "/docs");
    assert_eq!(status, 404, "默认应关闭公开文档页");

    // 开启公开文档：/docs 直出面板前端产物，并注入文档模式标记。
    // 这里直接调函数（不建 WS 会话），末尾的审计写入会因为没有 ws 连接对象而报错，
    // 但配置在审计之前已经完成；返回值因此不解析，只验证 HTTP 行为。
    let ws_dic = assets.join("pkg").join("管理面板").join("WS").join("main.n");
    let d2 = nebula::NebulaDic::from_file(&ws_dic.to_string_lossy()).expect("加载 WS 词库失败");
    let _ = nebula::runner::call_func(
        &d2,
        "存面板配置",
        &[r#"{"open":true,"path":"/nebula","cors":false,"doc_public":true,"doc_path":"/docs"}"#
            .to_string()],
    );
    let (status, body) = http_get(port, "/docs");
    assert_eq!(status, 200, "开启后应公开文档页：{body}");
    assert!(body.contains("<div id=\"app\">"), "返回的不是面板页面：{body}");
    assert!(
        body.contains("window.__NEBULA_DOCS__=1"),
        "公开文档页缺少前端模式标记：{body}"
    );

    // 面板配置里改路径：立即注册新路由，旧路径 404。
    let _ = nebula::runner::call_func(
        &d2,
        "存面板配置",
        &[r#"{"open":true,"path":"/nebula","cors":false,"doc_public":true,"doc_path":"/manual/"}"#
            .to_string()],
    );
    assert_eq!(http_get(port, "/manual").0, 200, "自定义路径应立即可访问");
    assert_eq!(http_get(port, "/docs").0, 404, "旧文档路径应返回 404");

    // 非法路径：拒绝保存，原路径继续可用。
    let bad = nebula::runner::call_func(
        &d2,
        "存面板配置",
        &[r#"{"open":true,"path":"/nebula","cors":false,"doc_public":true,"doc_path":"../bad"}"#
            .to_string()],
    );
    let bad: serde_json::Value =
        serde_json::from_str(&bad).unwrap_or_else(|e| panic!("非法路径返回异常（{e}）：{bad}"));
    assert_eq!(bad["status"], serde_json::json!("error"), "非法路径应被拒绝：{bad}");
    assert_eq!(http_get(port, "/manual").0, 200, "非法路径不应影响现有路径");

    // 面板配置关闭公开文档：404（同样忽略审计报错）。
    let _ = nebula::runner::call_func(
        &d2,
        "存面板配置",
        &[r#"{"open":true,"path":"/nebula","cors":false,"doc_public":false,"doc_path":"/manual"}"#
            .to_string()],
    );
    assert_eq!(http_get(port, "/manual").0, 404, "关闭公开文档后应返回 404");

    // 重新开启但面板关闭：仍然 404。
    nebula::runner::call_func(
        &d2,
        "db_写",
        &[
            "panel".to_string(),
            "opui".to_string(),
            r#"{"doc_public":true,"doc_path":"/manual"}"#.to_string(),
        ],
    );
    nebula::value::global_var().set_raw("面板关闭", nebula::Value::Str("1".into()));
    assert_eq!(http_get(port, "/manual").0, 404, "面板关闭后公开文档页应返回 404");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn docs_registry_injects_library_docs_and_watches_updates() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let root = prepare("inject");
    connect_db(&root);
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");

    // 清空注入表与库初始化标记，保证本次会重新执行各库 [f]初始化。
    nebula::value::global_var().set_raw("面板文档库", nebula::Value::Str(String::new()));
    nebula::value::global_var().set_raw("面板文档额外", nebula::Value::Str(String::new()));
    nebula::value::global_var().set_raw("面板文档内容", nebula::Value::Str(String::new()));
    nebula::runner::clear_lib_init_done();

    let panel = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");

    let ws_path = assets
        .join("pkg")
        .join("管理面板")
        .join("WS")
        .join("main.n");
    let ws = nebula::NebulaDic::from_file(&ws_path.to_string_lossy()).expect("加载 WS 词库失败");

    let list = nebula::runner::call_func(&ws, "文档列表", &[]);
    let list: serde_json::Value =
        serde_json::from_str(&list).unwrap_or_else(|e| panic!("文档列表不是合法 JSON（{e}）：{list}"));
    let paths: Vec<&str> = list["list"]
        .as_array()
        .unwrap_or_else(|| panic!("文档列表缺少 list：{list}"))
        .iter()
        .filter_map(|x| x["path"].as_str())
        .collect();
    // 库文档不再并进公共文档树（库管理给每个库开自己的文档标签页）。
    assert!(
        !paths.iter().any(|p| p.starts_with("扩展库/")),
        "库文档不应出现在公共文档列表：{list}"
    );
    // 库文档不再随管理面板分发，公共文档树里不应出现插件文档分组。
    assert!(
        !paths.iter().any(|p| p.starts_with("插件/")),
        "云端插件库文档不应出现在公共文档列表：{list}"
    );
    assert!(
        !paths.iter().any(|p| p.starts_with("skills/")),
        "AI 技能不应出现在面板文档列表：{list}"
    );

    // 单库列表：按库现读 pkg/<库>/管理面板/文档/（含方法分类子目录），不需要任何登记。
    let lib_raw = nebula::runner::call_func(
        &ws,
        "文档列表",
        &[r#"{"lib":"BeerFrp"}"#.to_string()],
    );
    let lib_list: serde_json::Value = serde_json::from_str(&lib_raw)
        .unwrap_or_else(|e| panic!("单库文档列表不是合法 JSON（{e}）：{lib_raw}"));
    let lib_paths: Vec<&str> = lib_list["list"]
        .as_array()
        .unwrap_or_else(|| panic!("单库文档列表缺少 list：{lib_list}"))
        .iter()
        .filter_map(|x| x["path"].as_str())
        .collect();
    assert!(
        lib_paths.contains(&"扩展库/BeerFrp/面板事件/frp_status.md"),
        "单库文档应列出子目录里的方法文档：{lib_list}"
    );
    assert!(
        !lib_paths.iter().any(|p| p.ends_with("/总览.md")),
        "库文档不再有总览.md：{lib_list}"
    );
    // 单库文档按子目录折叠：子目录文档分组为目录名，根目录文档归根组「文档」。
    let sub_group = lib_list["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["path"] == serde_json::json!("扩展库/BeerFrp/面板事件/frp_status.md"))
        .map(|x| x["group"].clone())
        .unwrap_or_default();
    assert_eq!(sub_group, serde_json::json!("面板事件"), "子目录文档分组不对：{lib_list}");
    let root_group = lib_list["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["path"] == serde_json::json!("扩展库/BeerFrp/配置.md"))
        .map(|x| x["group"].clone())
        .unwrap_or_default();
    assert_eq!(root_group, serde_json::json!("文档"), "根目录文档应归根组：{lib_list}");

    // 注入项读取的是各自库目录里的文件，内容应可正常返回。
    let got = nebula::runner::call_func(
        &ws,
        "文档获取",
        &[r#"{"doc":"扩展库/BeerFrp/面板事件/frp_status.md"}"#.to_string()],
    );
    let got: serde_json::Value =
        serde_json::from_str(&got).unwrap_or_else(|e| panic!("文档获取不是合法 JSON（{e}）"));
    assert_eq!(got["path"], serde_json::json!("扩展库/BeerFrp/面板事件/frp_status.md"));
    assert!(
        !got["content"].as_str().unwrap_or("").is_empty(),
        "注入文档内容为空：{got}"
    );

    // 实时更新：临时文档通过公开函数注入后，改写文件应立即反映到 doc_get / doc_watch。
    let doc = root.join("注入测试.md");
    std::fs::write(&doc, "# 注入标题\n第一版\n").unwrap();
    let cfg_path = assets
        .join("pkg")
        .join("管理面板")
        .join("配置")
        .join("main.n");
    let cfg = nebula::NebulaDic::from_file(&cfg_path.to_string_lossy()).expect("加载 配置 失败");
    nebula::runner::call_func(
        &cfg,
        "加文档",
        &[
            "测试/注入.md".to_string(),
            doc.to_string_lossy().to_string(),
        ],
    );

    let first = nebula::runner::call_func(
        &ws,
        "文档获取",
        &[r#"{"doc":"测试/注入.md"}"#.to_string()],
    );
    let first: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert!(
        first["content"].as_str().unwrap_or("").contains("第一版"),
        "注入文档内容不对：{first}"
    );

    let watch = nebula::runner::call_func(&ws, "文档监视", &[r#"{"rev":""}"#.to_string()]);
    let watch: serde_json::Value = serde_json::from_str(&watch)
        .unwrap_or_else(|e| panic!("文档监视不是合法 JSON（{e}）：{watch}"));
    let rev = watch["rev"]
        .as_str()
        .unwrap_or_else(|| panic!("文档监视缺少 rev：{watch}"))
        .to_string();

    // 未改动时 changed 为 false。
    let same = nebula::runner::call_func(
        &ws,
        "文档监视",
        &[format!(r#"{{"rev":"{}"}}"#, rev)],
    );
    let same: serde_json::Value = serde_json::from_str(&same).unwrap();
    assert_eq!(same["changed"], serde_json::json!(false), "未改动却报告变化：{same}");

    // 只盯当前篇（前端每 5 秒一次）：建立基线后同一篇连续查询应保持稳定。
    let one = nebula::runner::call_func(
        &ws,
        "文档监视",
        &[r#"{"rev":"","doc":"测试/注入.md"}"#.to_string()],
    );
    let one: serde_json::Value = serde_json::from_str(&one).unwrap();
    let one_rev = one["rev"].as_str().unwrap_or_default().to_string();
    assert!(!one_rev.is_empty(), "单篇文档监视缺少 rev：{one}");
    let one_same = nebula::runner::call_func(
        &ws,
        "文档监视",
        &[format!(r#"{{"rev":"{}","doc":"测试/注入.md"}}"#, one_rev)],
    );
    let one_same: serde_json::Value = serde_json::from_str(&one_same).unwrap();
    assert_eq!(
        one_same["changed"],
        serde_json::json!(false),
        "单篇未改动却报告变化：{one_same}"
    );

    // 改写文件后，rev 变化且 doc_get 返回新内容（前端据此清缓存并原地刷新）。
    // 文件文档的指纹是 mtime+size，等一秒让 mtime 跳动，避免同一秒内等长改写检测不到。
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(&doc, "# 注入标题\n第二版\n").unwrap();
    let changed = nebula::runner::call_func(
        &ws,
        "文档监视",
        &[format!(r#"{{"rev":"{}"}}"#, rev)],
    );
    let changed: serde_json::Value = serde_json::from_str(&changed).unwrap();
    assert_eq!(
        changed["changed"],
        serde_json::json!(true),
        "文件改动后应报告变化：{changed}"
    );
    let one_changed = nebula::runner::call_func(
        &ws,
        "文档监视",
        &[format!(r#"{{"rev":"{}","doc":"测试/注入.md"}}"#, one_rev)],
    );
    let one_changed: serde_json::Value = serde_json::from_str(&one_changed).unwrap();
    assert_eq!(
        one_changed["changed"],
        serde_json::json!(true),
        "单篇改动后应报告变化：{one_changed}"
    );

    let second = nebula::runner::call_func(
        &ws,
        "文档获取",
        &[r#"{"doc":"测试/注入.md"}"#.to_string()],
    );
    let second: serde_json::Value = serde_json::from_str(&second).unwrap();
    assert!(
        second["content"].as_str().unwrap_or("").contains("第二版"),
        "改写后文档仍是旧内容：{second}"
    );

    // 内存注入：公开函数直接收正文（多行），不落盘；同路径再次注入即覆盖。
    nebula::runner::call_func(
        &cfg,
        "加文档内容",
        &[
            "测试/内存.md".to_string(),
            "# 内存标题\n第一版内存\n".to_string(),
        ],
    );
    let mem = nebula::runner::call_func(
        &ws,
        "文档获取",
        &[r#"{"doc":"测试/内存.md"}"#.to_string()],
    );
    let mem: serde_json::Value =
        serde_json::from_str(&mem).unwrap_or_else(|e| panic!("内存文档不是合法 JSON（{e}）：{mem}"));
    assert_eq!(mem["path"], serde_json::json!("测试/内存.md"));
    assert!(
        mem["content"].as_str().unwrap_or("").contains("第一版内存"),
        "内存正文没有返回：{mem}"
    );

    let lst = nebula::runner::call_func(&ws, "文档列表", &[]);
    let lst: serde_json::Value = serde_json::from_str(&lst).unwrap();
    let item = lst["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["path"] == serde_json::json!("测试/内存.md"))
        .cloned()
        .unwrap_or_else(|| panic!("内存文档不在列表：{lst}"));
    assert!(
        item["title"].as_str().unwrap_or("").contains("内存标题"),
        "内存文档标题不对：{item}"
    );

    let w1 = nebula::runner::call_func(&ws, "文档监视", &[r#"{"rev":""}"#.to_string()]);
    let w1: serde_json::Value = serde_json::from_str(&w1).unwrap();
    let rev1 = w1["rev"].as_str().unwrap().to_string();
    nebula::runner::call_func(
        &cfg,
        "加文档内容",
        &["测试/内存.md".to_string(), "# 内存标题\n第二版内存\n".to_string()],
    );
    let w2 = nebula::runner::call_func(
        &ws,
        "文档监视",
        &[format!(r#"{{"rev":"{}"}}"#, rev1)],
    );
    let w2: serde_json::Value = serde_json::from_str(&w2).unwrap();
    assert_eq!(
        w2["changed"],
        serde_json::json!(true),
        "内存注入覆盖后应报告变化：{w2}"
    );
    let mem2 = nebula::runner::call_func(
        &ws,
        "文档获取",
        &[r#"{"doc":"测试/内存.md"}"#.to_string()],
    );
    let mem2: serde_json::Value = serde_json::from_str(&mem2).unwrap();
    assert!(
        mem2["content"].as_str().unwrap_or("").contains("第二版内存"),
        "覆盖后仍是旧正文：{mem2}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
