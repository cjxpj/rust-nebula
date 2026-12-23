//! 内置函数实现：按领域分组，注册表位于 runtime::registry。

#[path = "codec/mod.rs"]
mod g_codec;
#[path = "core/mod.rs"]
mod g_core;
#[path = "data/mod.rs"]
mod g_data;
#[path = "io/mod.rs"]
mod g_io;
#[path = "math/mod.rs"]
mod g_math;
#[path = "media/mod.rs"]
mod g_media;
#[path = "net/mod.rs"]
mod g_net;
#[path = "system/mod.rs"]
mod g_system;
#[path = "text/mod.rs"]
mod g_text;

#[cfg(not(target_arch = "wasm32"))]
pub use g_core::classes;
#[cfg(not(target_arch = "wasm32"))]
pub use g_core::enums;
pub use g_core::types;
pub use g_core::type_methods;
pub use g_core::collections;
pub use g_core::flow;
pub use g_core::var;
pub use g_core::stream;
pub use g_core::sync;
pub use g_core::testing;
pub use g_core::misc;
pub use g_core::extra;
pub use g_text::string;
pub use g_text::regexp;
pub use g_text::tztext;
pub use g_codec::encode;
pub use g_codec::crypto;
pub use g_codec::auth;
pub use g_math::math;
pub use g_math::rand;
pub use g_math::array;
pub use g_io::file;
pub use g_io::path;
pub use g_io::zip;
pub use g_io::archive;
#[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
pub use g_io::watch;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::http;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::socket;
#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
pub use g_net::net;
#[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
pub use g_net::dns;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::mail;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::server;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::session;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::channel;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::bot;
#[cfg(not(target_arch = "wasm32"))]
pub use g_data::db;
#[cfg(all(feature = "mongodb", not(target_arch = "wasm32")))]
pub use g_data::mongo;
#[cfg(all(feature = "redis", not(target_arch = "wasm32")))]
pub use g_data::redis;
pub use g_data::config;
pub use g_data::json;
pub use g_data::xml;
pub use g_data::toml_doc;
#[cfg(not(target_arch = "wasm32"))]
pub use g_media::audio;
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
pub use g_media::image;
pub use g_media::qr;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) use g_media::ui;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) use g_media::ui_native;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::sys;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::autostart;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::background;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::program_info;
pub use g_system::cmd;
pub use g_system::info;
pub use g_system::memory;
pub use g_system::log;
pub use g_system::monitor;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::ext;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::debugrun;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::debug_session;
pub use g_system::time;

pub use crate::runtime::registry::{
    call_func, entries, generation, get_func, get_func_owned, has_func, has_func_owned, is_void,
    list_funcs, list_funcs_owned, register, register_owned, register_void, unregister,
    unregister_owner, FuncDef, FuncInfo,
};

/// 原生窗口主线程泵：macOS 需要宿主主线程周期性调用（启动器主循环已自动接入）；
/// 其他平台无需调用，为空操作。
pub fn ui_pump() {
    #[cfg(all(target_os = "macos", feature = "ui"))]
    {
        crate::builtins::ui_native::pump_main_thread();
    }
}

use crate::base::error::{EngineError, Result};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

/// 注册一个内置函数（薄封装）。l 为最多参数个数，unlimited 为无上限开关。
pub(crate) fn reg(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    register(name, l, unlimited, f);
}

/// 注册「成功时没有返回值」的内置函数；lint 会提示调用处多余的 `_:`。
pub(crate) fn reg_void(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    register_void(name, l, unlimited, f);
}

/// 注册全部内置函数。引擎启动时调用一次。
pub fn register_all() {
    type_methods::install();
    #[cfg(not(target_arch = "wasm32"))]
    archive::register();
    log::register();
    memory::register();
    monitor::register();
    var::register();
    crate::security::tenant::register();
    flow::register();
    types::register();
    auth::register();
    math::register();
    array::register();
    string::register();
    stream::register();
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
    collections::register();
    time::register();
    tztext::register();
    rand::register();
    path::register();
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
    #[cfg(not(target_arch = "wasm32"))]
    autostart::register();
    #[cfg(not(target_arch = "wasm32"))]
    background::register();
    #[cfg(not(target_arch = "wasm32"))]
    program_info::register();
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    image::register();
    #[cfg(not(target_arch = "wasm32"))]
    audio::register();
    qr::register();
    extra::register();
    #[cfg(not(target_arch = "wasm32"))]
    {
        enums::register();
        channel::register();
        #[cfg(feature = "http-client")]
        net::register();
        server::register();
        db::register();
        #[cfg(feature = "mongodb")]
        mongo::register();
        #[cfg(feature = "redis")]
        redis::register();
        debugrun::register();
        debug_session::register();
        #[cfg(feature = "dns")]
        dns::register();
        ext::register();
        #[cfg(feature = "ui")]
        ui::register();
        mail::register();
        http::register();
        session::register();
        socket::register();
        #[cfg(feature = "notify")]
        watch::register();
    }
}


/// 便捷：构造错误。
pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

/// 当前执行上下文所属的库名：按根帧 `_词库路径_` 的归属推断，非库词条（启动词库 / 测试）为 None。
/// 异步任务帧直接挂在库模块上，模块根帧没有 `_词库路径_`，再按模块登记的 `库目录` 兜底归属。
/// 路由、事件监听、窗口、机器人等注册处记下归属，运行期 `$回收库$` 时按 owner 自动回收。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn current_lib_owner(d: &crate::runtime::core::inputs::DicInputs) -> Option<String> {
    let root = d.v.root();
    if let Some(Value::Str(p)) = root.get_raw("_词库路径_") {
        if let Some(lib) = crate::runtime::dict::runner::lib_name_of_path(&p) {
            return Some(lib);
        }
    }
    match root.get_raw("库目录") {
        Some(Value::Str(dir)) => crate::runtime::dict::runner::lib_name_of_path(&dir),
        _ => None,
    }
}

/// 回调真值：布尔 / 数值按值判断，文本按 `false` / `0` / `null` / 空串为假。
///
/// 注意这与表达式 `[...]` 的真值（`count.rs::truthy`，PHP 风格、文本不 trim）不同：
/// 这里服务的是「回调返回值当条件」的数组 / 流式高阶函数，两套语义各有历史约定，勿合并。
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => !crate::runtime::core::value::number::is_zero(n),
        Value::Null => false,
        other => {
            let t = crate::runtime::core::value::convert::any_to_string(other);
            !matches!(
                t.trim(),
                "" | "false" | "False" | "FALSE" | "0" | "null" | "NULL" | "Null"
            )
        }
    }
}









pub(crate) use crate::runtime::dict::dic_paths::{at_path, expand_at_path};
