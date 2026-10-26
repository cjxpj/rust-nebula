use nebula_engine::Plugin;

/// 返回全部候选插件（顺序仅作拓扑排序的稳定 tie-breaker，不表示最终启动顺序）。
pub fn plugin_list() -> Vec<Box<dyn Plugin>> {
    let all: Vec<Box<dyn Plugin>> = vec![
        Box::new(nebula_plugin_opui::OpuiPlugin::new()),
        Box::new(nebula_plugin_dic_build::DicBuildPlugin::new()),
        Box::new(nebula_plugin_cloudtool::CloudToolPlugin::new()),
        Box::new(nebula_plugin_dic_loader::DicLoaderPlugin::new()),
    ];
    filter_plugins(all)
}

/// 按 NEBULA_PLUGINS（白名单）/ NEBULA_DISABLE_PLUGINS（黑名单）过滤插件。
fn filter_plugins(all: Vec<Box<dyn Plugin>>) -> Vec<Box<dyn Plugin>> {
    let allow = parse_list(std::env::var("NEBULA_PLUGINS").ok());
    let deny = parse_list(std::env::var("NEBULA_DISABLE_PLUGINS").ok());
    if allow.is_empty() && deny.is_empty() {
        return all;
    }
    all.into_iter()
        .filter(|p| {
            let name = p.meta().name;
            (allow.is_empty() || allow.iter().any(|n| n == name)) && !deny.iter().any(|n| n == name)
        })
        .collect()
}

/// 解析逗号分隔的插件名列表（去空白、丢弃空项）。
fn parse_list(v: Option<String>) -> Vec<String> {
    v.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}
