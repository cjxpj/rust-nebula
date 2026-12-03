use std::path::PathBuf;

/// 默认模板必须齐全：启动器首次初始化数据目录时一次性生成这些文件。
#[test]
fn default_template_is_complete() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../nebula-launcher/assets");
    let tpl = repo.join("pkg/初始化/资源/默认");

    for rel in [
        "private/system/config/system.yaml",
        "private/system/config/管理面板.yaml",
        "private/system/config/飞书.yaml",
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
        !tpl.join("private/system/config.yaml").exists(),
        "系统配置已拆到 private/system/config/ 文件夹"
    );

    // 网站路由已内置到 start/main.n 的 [函数]路由处理，模板不再包含 router.n。

    // 启动词库只由启动器按运行时目录加载，模板里不应再有 start.n。
    assert!(
        !tpl.join("start.n").exists(),
        "默认模板不应包含 start.n：启动词库由启动器加载"
    );
}
