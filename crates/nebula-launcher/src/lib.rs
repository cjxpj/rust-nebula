//! `nebula-launcher` 应用库：便携启动器、运行时包解析、默认文件加载与面板自动化宿主。

// 宿主生命周期：create → run → run_start → boot_libraries → stop。
pub mod host;
// 启动默认文件与 `启动 = true` 库。
pub mod defaults;
pub mod libraries;
// 运行时打包与自解压。
pub mod bundle;
// 面板接口。
pub mod panel_api;
// 启动器设置。
pub mod settings;

// 公开入口：宿主生命周期。
pub use host::{boot_libraries, create, run, run_start, serving, stop};

// 公开入口：启动默认文件与启动库。
pub use defaults::{load_defaults, load_defaults_from};
pub use libraries::boot_auto_libraries;

// 公开入口：面板接口。
pub use panel_api::{install, install_at};
