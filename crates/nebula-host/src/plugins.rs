//! 宿主插件清单。
//!
//! 这里是「启动时候引入引擎库后遍历插件列表」的落点：新增功能只需在此追加一个插件，
//! 引擎会在启动时按**依赖拓扑序**依次 `init` / `start`（插件通过 `Plugin::dependencies`
//! 声明依赖，无需关心本列表顺序）。
//!
//! 支持运行时热插拔（免重编译增删插件）：
//!   - `NEBULA_PLUGINS`：逗号分隔白名单，仅启用列出的插件；
//!   - `NEBULA_DISABLE_PLUGINS`：逗号分隔黑名单，禁用列出的插件（在白名单之后生效）。

use nebula_engine::Plugin;

/// 返回全部候选插件（顺序仅作拓扑排序的稳定 tie-breaker，不表示最终启动顺序）。
pub fn plugin_list() -> Vec<Box<dyn Plugin>> {
    let all: Vec<Box<dyn Plugin>> = vec![
        // 控制面板（OPUI）：注册控制面板 API、托管前端、提供 WS 通道。
        Box::new(nebula_plugin_opui::OpuiPlugin::new()),
        // 控制面板业务 API：词库/文件/系统/网络/AI 等（依赖 opui 的 WS/前端基座）。
        Box::new(nebula_plugin_opui_server::OpuiServerPlugin::new()),
        // 词库编译器：把词库打包为静态链接引擎的单文件运行器（依赖 opui 的 API 基座）。
        Box::new(nebula_plugin_dic_build::DicBuildPlugin::new()),
        // 云工具：客户端代理 + 云工具服务端（依赖 opui 的前端基座）。
        Box::new(nebula_plugin_cloudtool::CloudToolPlugin::new()),
        // HTTP 服务：注册对外路由。
        Box::new(nebula_plugin_http::HttpPlugin::new()),
        // 系统管理：自启/卸载/更新/健康检查。
        Box::new(nebula_plugin_system::SystemPlugin::new()),
        // 库加载器：释放各插件库种子到 `package/`，按启动词库 `$引入` 的库登记菜单/路由/接口。
        Box::new(nebula_plugin_dic_loader::DicLoaderPlugin::new()),
        // 机器人（QQ 官方 / NapCat / 飞书 / Secluded / 云湖）已全部改为**纯词库实现**：
        // 其库资产（`bot-qq` / `bot-napcat` / `bot-feishu` / `bot-secluded` / `bot-yunhu`）
        // 内嵌在库加载器 `assets/package/<库名>/`，由 _loader_ 统一登记并由启动词库 `$引入` 启用，
        // 不再有独立的机器人插件 crate。QQ 原生客户端保留在非插件库 `nebula-bot-common`（供 `nebula-bot-dll`）。
    ];
    filter_plugins(all)
}

/// 按 `NEBULA_PLUGINS`（白名单）/ `NEBULA_DISABLE_PLUGINS`（黑名单）过滤插件。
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
