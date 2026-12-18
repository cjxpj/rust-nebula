//! 网络与 Web：HTTP/1.1、HTTP/2、WebSocket、TLS 与 Web 词库渲染。

#[cfg(not(target_arch = "wasm32"))]
pub mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod webdic;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;
