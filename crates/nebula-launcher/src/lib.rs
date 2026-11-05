//! `nebula-launcher` 应用库：便携启动器、运行时包解析、默认文件加载与面板自动化宿主。

// 宿主生命周期：create → run → run_start_dir → stop；启动库由 <启动器目录>/启动/ 显式编排。
pub mod host;
// 启动默认文件。
pub mod defaults;
// 运行时打包与自解压。
pub mod bundle;
// 面板运行时变量（口令 / 快捷登录码 → 系统变量）。
pub mod panel_env;
// 启动器设置。
pub mod settings;

// 公开入口：宿主生命周期。
pub use host::{create, run, run_start, serving, stop};

// 公开入口：启动默认文件。
pub use defaults::{load_defaults, load_defaults_from};
