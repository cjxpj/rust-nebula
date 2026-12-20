//! 内置函数模块组：media。

#[allow(unused_imports)]
pub(crate) use super::{err, reg, reg_void, truthy};

#[cfg(not(target_arch = "wasm32"))]
pub mod audio;
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
pub mod image;
pub mod qr;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) mod ui;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) mod ui_native;
