//! 宿主装配与进程设施：引擎生命周期、进程级配置、日志、控制台、外部进程与停机。

pub mod console;
#[cfg(not(target_arch = "wasm32"))]
pub mod engine;
pub mod logger;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;
pub mod settings;
pub mod settings_effects;
#[cfg(not(target_arch = "wasm32"))]
pub mod shutdown;
