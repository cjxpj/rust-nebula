//! 原生扩展与执行器隔离：扩展宿主/加载器与 worker 子进程。

#[cfg(not(target_arch = "wasm32"))]
pub mod ext_host;
#[cfg(not(target_arch = "wasm32"))]
pub mod extloader;
#[cfg(not(target_arch = "wasm32"))]
pub mod worker;
#[cfg(not(target_arch = "wasm32"))]
pub mod worker_client;
