use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::value::Value;

pub mod array;
pub mod auth;
#[cfg(not(target_arch = "wasm32"))]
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
pub mod debug_session;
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
#[cfg(not(target_arch = "wasm32"))]
pub mod socket;
pub mod string;
pub mod sync;
#[cfg(not(target_arch = "wasm32"))]
pub mod sys;
pub mod table;
pub mod testing;
pub mod time;
pub mod toml_doc;
pub mod type_methods;
pub mod types;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ui;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ui_native;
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
    #[cfg(not(target_arch = "wasm32"))]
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
        db::register();
        debugrun::register();
        debug_session::register();
        dns::register();
        ext::register();
        http::register();
        session::register();
        socket::register();
    }
}

/// 便捷：构造错误。
pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

/// 当前执行词库的资源根：属于某个库（`pkg/<库名>/...`，含子包与子文件）时取库根，
/// 其余（启动词库、`private/`、`lib/` 等）取当前 .n 所在目录。
/// 优先按当前执行词条的来源文件判断，库函数被主词库调用时仍指向该库自己的 .n；
/// 取不到时回退到 `_词库路径_`。
pub(crate) fn current_dic_dir(d: &DicInputs) -> Option<std::path::PathBuf> {
    let raw = match crate::runner::current_source_path() {
        Some(p) if !p.trim().is_empty() => p.to_string(),
        _ => match d.v.root().get_raw("_词库路径_") {
            Some(Value::Str(s)) if !s.trim().is_empty() => s,
            _ => return None,
        },
    };
    if let Some(lib) = crate::imports::lib_owner_from_path(&raw) {
        return Some(crate::layout::lib_dir(&lib));
    }
    crate::imports::abs_path_of(&raw)
        .parent()
        .map(|p| p.to_path_buf())
}

/// 解析 `@/` 前缀：相对当前词库的资源根（库根 / 词库文件目录），返回绝对路径文本。
/// 没有 `@/` 前缀时返回 None，由调用方按原有规则解析；取不到当前词库
/// （如宿主直接调用内置函数）时退化为数据目录。
pub(crate) fn at_path(d: &DicInputs, raw: &str) -> Option<String> {
    let rest = raw.trim_start().strip_prefix("@/")?;
    let dir = current_dic_dir(d).unwrap_or_else(crate::layout::app_dir_path);
    let rest = rest.trim_start_matches(['/', '\\']);
    let p = if rest.is_empty() { dir } else { dir.join(rest) };
    Some(p.to_string_lossy().into_owned())
}
