//! 工具链与调试：预编译检查、格式化、LSP、覆盖率、调试与 DAP。

pub mod coverage;
#[cfg(not(target_arch = "wasm32"))]
pub mod dap;
pub mod debug;
pub mod format;
#[cfg(not(target_arch = "wasm32"))]
pub mod lsp;
pub mod monitor;
pub mod precompile;

// 兼容旧分类入口 `nebula::toolkit::<模块>`。
pub use crate::{data::jsonschema, host::settings};
