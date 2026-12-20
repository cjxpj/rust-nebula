//! 内置函数模块组：net。

#[allow(unused_imports)]
pub(crate) use super::{err, reg, reg_void, truthy};

#[cfg(not(target_arch = "wasm32"))]
pub mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod socket;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod proxy;
#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
pub mod net;
#[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
pub mod dns;
#[cfg(not(target_arch = "wasm32"))]
pub mod mail;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
pub mod channel;
#[cfg(not(target_arch = "wasm32"))]
pub mod bot;
