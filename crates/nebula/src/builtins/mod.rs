use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::value::Value;

pub mod array;
pub mod auth;
#[cfg(not(target_arch = "wasm32"))]
pub mod blocks;
pub mod bot;
#[cfg(not(target_arch = "wasm32"))]
pub mod channel;
#[cfg(not(target_arch = "wasm32"))]
pub mod classes;
pub mod cmd;
pub mod config;
pub mod crypto;
#[cfg(not(target_arch = "wasm32"))]
pub mod db;
#[cfg(not(target_arch = "wasm32"))]
pub mod debugrun;
#[cfg(not(target_arch = "wasm32"))]
pub mod dns;
pub mod encode;
#[cfg(not(target_arch = "wasm32"))]
pub mod enums;
#[cfg(not(target_arch = "wasm32"))]
pub mod ext;
pub mod extra;
pub mod figlet;
pub mod file;
pub mod flow;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
pub mod image;
pub mod info;
pub mod json;
pub mod log;
pub mod math;
pub mod memory;
pub mod misc;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
pub mod rand;
pub mod regexp;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
pub mod string;
pub mod sync;
#[cfg(not(target_arch = "wasm32"))]
pub mod sys;
pub mod table;
pub mod testing;
pub mod time;
pub mod toml_doc;
pub mod types;
pub mod var;
pub mod xml;
pub mod zip;

/// 注册一个内置函数（薄封装）。l 为最多参数个数，unlimited 为无上限开关。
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
    memory::register();
    var::register();
    crate::tenant::register();
    flow::register();
    types::register();
    auth::register();
    math::register();
    array::register();
    string::register();
    table::register();
    testing::register();
    regexp::register();
    json::register();
    encode::register();
    xml::register();
    toml_doc::register();
    file::register();
    config::register();
    info::register();
    cmd::register();
    time::register();
    rand::register();
    zip::register();
    crypto::register();
    bot::register();
    #[cfg(not(target_arch = "wasm32"))]
    classes::register();
    misc::register();
    sync::register();
    #[cfg(not(target_arch = "wasm32"))]
    sys::register();
    image::register();
    extra::register();
    #[cfg(not(target_arch = "wasm32"))]
    {
        enums::register();
        channel::register();
        net::register();
        server::register();
        blocks::register();
        db::register();
        debugrun::register();
        dns::register();
        ext::register();
        http::register();
        session::register();
    }
}

/// 便捷：构造错误。
pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}
