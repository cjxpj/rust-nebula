//! 控制面板业务 API 插件，注册到 `OpuiRegistry`。
//!
//! 分域组织：
//!   - `dic`  词库管理/调试/文档/积木（编译打包见插件 `nebula-plugin-dic-build`）
//!   - `file` 文件管理/FTP/SFTP
//!   - `sys`  系统状态/配置/日志/终端
//!   - `net`  网络/Ngrok/HTTPS/FRP/WebSocket/函数服务；云工具已拆为独立插件 `nebula-plugin-cloudtool`
//!   - `ai`   AI 会话/技能/工具
//!   - `misc` 鉴权/通知/数据库浏览/机器人面板/安装更新

use nebula_engine::{MenuGroup, MenuItem, Plugin, PluginContext, PluginMeta, Result};

pub mod common;

mod ai;
mod assets;
mod dic;
mod file;
mod ftp;
mod misc;
mod net;
mod sftp;
mod sys;

/// 控制面板左侧导航的分组（由本插件声明，机器人等插件向 `adapter`/`test` 分组追加菜单项）。
const MENU_GROUPS: &[MenuGroup] = &[
    MenuGroup::new("realtime-data", "实时数据", "Monitor", 20),
    MenuGroup::new("basic", "基础配置", "Setting", 30),
    MenuGroup::new("adapter", "对接配置", "Connection", 40),
    MenuGroup::new("test", "开发工具", "ChatDotRound", 50),
];

/// 控制面板左侧导航的菜单项（`group` 为空表示顶级菜单项）。
const MENU_ITEMS: &[MenuItem] = &[
    MenuItem::new("sys-status", "系统状态", "Odometer", "", 10, ""),
    MenuItem::new("rt-terminal", "实时终端", "", "realtime-data", 1, ""),
    MenuItem::new("rt-ws", "WebSocket", "", "realtime-data", 2, ""),
    MenuItem::new("rt-tasks", "定时任务", "", "realtime-data", 3, ""),
    MenuItem::new("rt-vars", "线程变量", "", "realtime-data", 4, ""),
    MenuItem::new("rt-security", "安全中心", "", "realtime-data", 5, ""),
    MenuItem::new("basic-server", "服务器", "", "basic", 1, ""),
    MenuItem::new("basic-server-list", "服务器列表", "", "basic", 2, ""),
    MenuItem::new("basic-ngrok", "Ngrok", "", "basic", 3, ""),
    MenuItem::new("basic-ftp", "FTP", "", "basic", 4, ""),
    MenuItem::new("basic-sftp", "SFTP", "", "basic", 5, ""),
    MenuItem::new("basic-ai", "AI", "", "basic", 7, ""),
    MenuItem::new("opui-panel", "面板配置", "", "basic", 8, ""),
    MenuItem::new("dic-debug", "词库调试", "", "test", 2, ""),
    MenuItem::new("block-coding", "积木编程", "", "test", 3, ""),
    MenuItem::new("ai-chat", "AI 协作", "", "test", 4, ""),
    MenuItem::new("file-manager", "文件管理", "FolderOpened", "", 60, ""),
    MenuItem::new("extension-deploy", "扩展部署", "Setting", "", 70, ""),
    MenuItem::new("plugin-manager", "插件管理", "Grid", "", 75, ""),
    MenuItem::new("doc-view", "查看文档", "Document", "", 80, ""),
    MenuItem::new("settings", "设置", "Setting", "", 100, ""),
];

/// 控制面板业务 API 插件。
pub struct OpuiServerPlugin;

impl OpuiServerPlugin {
    pub fn new() -> Self {
        OpuiServerPlugin
    }
}

impl Default for OpuiServerPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for OpuiServerPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new(
            "opui-server",
            "0.1.0",
            "控制面板业务 API（词库/文件/系统/网络/AI 等）",
        )
    }

    fn dependencies(&self) -> &[&'static str] {
        &["opui"]
    }

    fn menu_groups(&self) -> &[MenuGroup] {
        MENU_GROUPS
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        // 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_plugin_lib(self.meta().name, &crate::assets::ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &crate::assets::ASSETS);
        dic::register(ctx);
        file::register(ctx);
        ftp::register(ctx);
        sftp::register(ctx);
        sys::register(ctx);
        net::register(ctx);
        ai::register(ctx);
        misc::register(ctx);
        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        // 释放内嵌字体到运行时数据目录（`docs`/`skills`/示例词库均为只读内嵌，不落盘）。
        // 必须在 `opui` 插件的启动完成（启动词库 `$设置工作目录$` 已切换数据目录）之后执行。
        let root = common::app_dir();
        assets::ensure_font(&root);
        ctx.log(
            "opui-server",
            &format!("已释放内嵌字体到 {}", root.display()),
        );
        ctx.log("opui-server", "控制面板业务 API 已注册");
        Ok(())
    }
}
