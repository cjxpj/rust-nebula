//! 内置函数模块组：io。

#[allow(unused_imports)]
pub(crate) use super::{err, reg, reg_void, truthy};

pub mod file;
pub mod path;
pub mod zip;
#[cfg(not(target_arch = "wasm32"))]
pub mod archive;
#[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
pub mod watch;
