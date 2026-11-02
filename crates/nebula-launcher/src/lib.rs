//! `nebula-launcher` 应用库：便携启动器、运行时包解析、默认文件加载与面板自动化宿主。

// 宿主生命周期：create → run → run_start → stop；启动库由 start.n 显式引入。
pub mod host;
// 启动默认文件。
pub mod defaults;
// 运行时打包与自解压。
pub mod bundle;
// 面板接口。
pub mod panel_api;
// 启动器设置。
pub mod settings;

// 公开入口：宿主生命周期。
pub use host::{create, run, run_start, serving, stop};

// 公开入口：启动默认文件。
pub use defaults::{load_defaults, load_defaults_from};

// 公开入口：面板接口。
pub use panel_api::{install, install_at};
