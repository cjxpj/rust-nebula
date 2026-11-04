use std::path::PathBuf;

/// 默认模板必须齐全：启动器首次初始化数据目录时一次性生成这些文件。
#[test]
fn default_template_is_complete() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tpl = repo.join("pkg/初始化/资源/默认");

    for rel in [
        "private/system/config.yaml",
        "private/system/router.n",
        "private/system/terminal.n",
        "private/websocket/app.n",
        "private/websocket/server.n",
        "public/404.wn",
        "public/api.n",
        "public/favicon.ico",
        "public/index.n",
    ] {
        assert!(tpl.join(rel).is_file(), "默认模板缺少：{rel}");
    }
    assert!(
        std::fs::read_to_string(tpl.join("private/system/router.n"))
            .unwrap()
            .contains("404.wn"),
        "router.n 内容与默认模板不一致"
    );

    // 启动词库只由启动器按运行时目录加载，模板里不应再有 start.n。
    assert!(
        !tpl.join("start.n").exists(),
        "默认模板不应包含 start.n：启动词库由启动器加载"
    );
}
