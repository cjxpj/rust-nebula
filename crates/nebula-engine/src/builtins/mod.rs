//! 内置字典函数。
//!
//! 每个子模块实现一组函数并在 `register()` 中注册；`register_all` 汇总调用。

use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::value::Value;

pub mod array;
pub mod auth;
pub mod bot;
pub mod cmd;
pub mod config;
pub mod crypto;
pub mod encode;
pub mod extra;
pub mod figlet;
pub mod file;
pub mod flow;
pub mod image;
pub mod info;
pub mod json;
pub mod log;
pub mod math;
pub mod misc;
pub mod rand;
pub mod regexp;
pub mod string;
pub mod table;
pub mod time;
pub mod var;
pub mod zip;
// 依赖系统能力（SQLite/MySQL、TCP 服务端、HTTP 客户端、动态库、SMTP/TLS）的模块，
// 仅在非 wasm 目标编译；wasm 下这些函数不注册。
#[cfg(not(target_arch = "wasm32"))]
pub mod db;
#[cfg(not(target_arch = "wasm32"))]
pub mod dns;
#[cfg(not(target_arch = "wasm32"))]
pub mod ext;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;

/// 注册一个内置函数（薄封装）。`l` 为最多参数个数，`unlimited` 为无上限开关。
pub(crate) fn reg(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    crate::funcs::register(name, l, unlimited, f);
}

/// 注册全部内置函数。引擎启动时调用一次。
pub fn register_all() {
    log::register();
    var::register();
    flow::register();
    auth::register();
    math::register();
    array::register();
    string::register();
    table::register();
    regexp::register();
    // `排序` 已迁移为词库库实现（引擎自带库 `assets/lib/字符串工具.n`），由
    // `imports::add_auto_import_resource_dir("lib")` 自动引入，不再注册原生实现。
    json::register();
    encode::register();
    file::register();
    config::register();
    info::register();
    cmd::register();
    time::register();
    rand::register();
    zip::register();
    crypto::register();
    bot::register();
    misc::register();
    image::register();
    extra::register();
    // 需要系统能力的模块（非 wasm 目标）。
    #[cfg(not(target_arch = "wasm32"))]
    {
        net::register();
        server::register();
        db::register();
        dns::register();
        ext::register();
        http::register();
    }
}

/// 便捷：构造错误。
pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}
