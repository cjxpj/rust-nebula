//! 插件框架端到端测试：构造插件列表 → 遍历启动 → 分派控制面板 / HTTP 请求。

use nebula_engine::{ApiRequest, Engine, EngineConfig, HttpRequest};

#[test]
fn engine_iterates_plugin_list() {
    let mut engine = Engine::new(EngineConfig::default());
    for p in nebula_host_plugins() {
        engine.add_plugin(p);
    }
    assert_eq!(engine.plugin_count(), 7);

    engine.run().expect("插件启动失败");

    // 控制面板插件注册的 API 可被分派。
    let resp = engine.dispatch_opui(&ApiRequest {
        type_name: "ping".to_string(),
        data: serde_json::Value::Null,
        remote_addr: String::new(),
        headers: Default::default(),
    });
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body["pong"], serde_json::json!(true));

    // HTTP 插件注册的路由可被分派。
    let http = engine.dispatch_http(&HttpRequest {
        method: "GET".to_string(),
        path: "/api/ping".to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
        remote_addr: String::new(),
    });
    assert_eq!(http.status, 200);

    // 未注册的 API 返回错误。
    let bad = engine.dispatch_opui(&ApiRequest {
        type_name: "not_exists".to_string(),
        data: serde_json::Value::Null,
        remote_addr: String::new(),
        headers: Default::default(),
    });
    assert_eq!(bad.status, 400);

    engine.stop().expect("插件停止失败");
}

/// 与宿主 `plugins::plugin_list` 相同的插件列表（测试内联以复用同一套插件 crate）。
fn nebula_host_plugins() -> Vec<Box<dyn nebula_engine::Plugin>> {
    vec![
        Box::new(nebula_plugin_opui::OpuiPlugin::new()),
        Box::new(nebula_plugin_http::HttpPlugin::new()),
        Box::new(nebula_plugin_system::SystemPlugin::new()),
        Box::new(nebula_plugin_bot_qq::QqBotPlugin::new()),
        Box::new(nebula_plugin_bot_feishu::FeiShuBotPlugin::new()),
        Box::new(nebula_plugin_bot_yunhu::YunHuBotPlugin::new()),
        Box::new(nebula_plugin_bot_secluded::SecludedBotPlugin::new()),
    ]
}
