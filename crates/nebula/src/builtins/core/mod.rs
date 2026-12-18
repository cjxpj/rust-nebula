//! 内置函数模块组：core。

#[allow(unused_imports)]
pub(crate) use super::{err, reg, reg_void, truthy};

#[cfg(not(target_arch = "wasm32"))]
pub mod classes;
#[cfg(not(target_arch = "wasm32"))]
pub mod enums;
pub mod types;
pub mod type_methods;
pub mod collections;
pub mod flow;
pub mod var;
pub mod stream;
pub mod sync;
pub mod testing;
pub mod misc;
pub mod extra;
