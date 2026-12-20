//! 内置函数模块组：data。

#[allow(unused_imports)]
pub(crate) use super::{err, reg, reg_void, truthy};

#[cfg(not(target_arch = "wasm32"))]
pub mod db;
#[cfg(all(feature = "mongodb", not(target_arch = "wasm32")))]
pub mod mongo;
#[cfg(all(feature = "redis", not(target_arch = "wasm32")))]
pub mod redis;
pub mod config;
pub mod json;
pub mod xml;
pub mod toml_doc;
