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

// 兼容旧分类入口 `nebula::host::<模块>`。
pub use crate::base::config;
#[cfg(not(target_arch = "wasm32"))]
pub use crate::base::fs::tempdir;
#[cfg(not(target_arch = "wasm32"))]
pub use crate::{
    net::{
        http as httpd,
        http::{http_types, multipart, session, tls},
        webdic, ws,
    },
    runtime::dict::startup,
};
#[cfg(all(feature = "mysql", not(target_arch = "wasm32")))]
pub use crate::data::mysql_pool;
