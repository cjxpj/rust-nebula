//! 内置函数模块组：system。

#[allow(unused_imports)]
pub(crate) use super::{err, reg, reg_void, truthy};

#[cfg(not(target_arch = "wasm32"))]
pub mod sys;
#[cfg(not(target_arch = "wasm32"))]
pub mod disk_io;
#[cfg(not(target_arch = "wasm32"))]
pub mod autostart;
#[cfg(not(target_arch = "wasm32"))]
pub mod background;
#[cfg(not(target_arch = "wasm32"))]
pub mod program_info;
pub mod cmd;
pub mod info;
pub mod memory;
pub mod monitor;
pub mod log;
#[cfg(not(target_arch = "wasm32"))]
pub mod ext;
#[cfg(not(target_arch = "wasm32"))]
pub mod debugrun;
#[cfg(not(target_arch = "wasm32"))]
pub mod debug_session;
pub mod time;
