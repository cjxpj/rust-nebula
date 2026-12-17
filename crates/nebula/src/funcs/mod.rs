//! 内置函数：注册表（全局 / 库私有）与全部内置函数的按功能模块实现。

mod query;
mod registry;

pub mod archive;
pub mod array;
pub mod auth;
#[cfg(not(target_arch = "wasm32"))]
pub mod bot;
#[cfg(not(target_arch = "wasm32"))]
pub mod channel;
#[cfg(not(target_arch = "wasm32"))]
pub mod classes;
pub mod cmd;
pub mod collections;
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
pub mod file;
pub mod flow;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
/// 图片 / 画布字体：依赖 `image` / `ab_glyph`，占 wasm 产物体积的大头，
/// 只在非 wasm 目标编译与注册。
#[cfg(not(target_arch = "wasm32"))]
pub mod image;
pub mod info;
pub mod json;
pub mod log;
#[cfg(not(target_arch = "wasm32"))]
pub mod mail;
pub mod math;
pub mod memory;
pub mod misc;
#[cfg(not(target_arch = "wasm32"))]
pub mod mongo;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
pub mod path;
/// 二维码：只依赖 `qrcode`，wasm 下也注册（返回模块矩阵，不依赖图片编解码）。
pub mod qr;
pub mod rand;
#[cfg(not(target_arch = "wasm32"))]
pub mod redis;
pub mod regexp;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
pub mod socket;
pub mod stream;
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
pub mod tztext;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ui;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ui_native;
pub mod var;
#[cfg(not(target_arch = "wasm32"))]
pub mod watch;
pub mod xml;
pub mod zip;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::model::NasFunc;
use crate::value::Value;

pub use query::{
    call_func, entries, get_func, get_func_owned, has_func, has_func_owned, is_void, list_funcs,
    list_funcs_owned, FuncInfo,
};
pub use registry::{
    generation, register, register_owned, register_void, unregister, unregister_owner,
};

/// 一个已注册函数的定义。
#[derive(Clone)]
pub struct FuncDef {
    pub l: u32,
    pub unlimited: bool,
    /// 成功时只产生副作用、没有返回值（如 `写文件`）；供 lint 提示多余的 `_:`。
    pub void: bool,
    pub func: NasFunc,
    pub owner: Option<Arc<str>>,
}

/// 全局函数表 + 按 owner 隔离的库私有函数表。
#[derive(Default)]
struct Registry {
    global: HashMap<String, FuncDef>,
    owned: HashMap<String, HashMap<String, FuncDef>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

/// 注册一个内置函数（薄封装）。l 为最多参数个数，unlimited 为无上限开关。
pub(crate) fn reg(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    crate::funcs::register(name, l, unlimited, f);
}

/// 注册「成功时没有返回值」的内置函数；lint 会提示调用处多余的 `_:`。
pub(crate) fn reg_void(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    crate::funcs::register_void(name, l, unlimited, f);
}

/// 注册全部内置函数。引擎启动时调用一次。
pub fn register_all() {
    #[cfg(not(target_arch = "wasm32"))]
    archive::register();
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
    stream::register();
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
    image::register();
    qr::register();
    extra::register();
    #[cfg(not(target_arch = "wasm32"))]
    {
        enums::register();
        channel::register();
        net::register();
        server::register();
        db::register();
        mongo::register();
        redis::register();
        debugrun::register();
        debug_session::register();
        dns::register();
        ext::register();
        mail::register();
        http::register();
        session::register();
        socket::register();
        watch::register();
    }
}

/// 便捷：构造错误。
pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

/// 回调真值：布尔 / 数值按值判断，文本按 `false` / `0` / `null` / 空串为假。
///
/// 注意这与表达式 `[...]` 的真值（`count.rs::truthy`，PHP 风格、文本不 trim）不同：
/// 这里服务的是「回调返回值当条件」的数组 / 流式高阶函数，两套语义各有历史约定，勿合并。
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Null => false,
        other => {
            let t = crate::util::any_to_string(other);
            !matches!(
                t.trim(),
                "" | "false" | "False" | "FALSE" | "0" | "null" | "NULL" | "Null"
            )
        }
    }
}

/// 词库路径（虚拟路径 / 绝对路径）→ 资源根目录：属于某个库（`pkg/<库名>/...`，
/// 含子包与子文件）时取库根，其余取该 .n 所在目录。
fn dic_dir_of_raw(raw: &str) -> Option<std::path::PathBuf> {
    if raw.trim().is_empty() {
        return None;
    }
    if let Some(lib) = crate::imports::lib_owner_from_path(raw) {
        return Some(crate::layout::lib_dir(&lib));
    }
    crate::imports::abs_path_of(raw)
        .parent()
        .map(|p| p.to_path_buf())
}

/// 引擎自动并入的 `lib/*.n` 函数没有自己的资源根：它们被调用时 `@/`
/// 应穿透到调用方词库，而不是落到 `<数据目录>/<私有目录>/lib`。
fn is_auto_lib_source(raw: &str) -> bool {
    let lib_root = crate::layout::app_dir_path()
        .join(crate::layout::private_dir_name())
        .join(crate::layout::LIB_DIR_NAME);
    crate::imports::abs_path_of(raw).starts_with(lib_root)
}

/// 按当前执行词条的来源文件取资源根；宿主直接调用（无执行上下文）时返回 None。
fn source_dic_dir() -> Option<std::path::PathBuf> {
    for raw in crate::runner::source_paths().into_iter().rev() {
        if raw.trim().is_empty() || is_auto_lib_source(&raw) {
            continue;
        }
        if let Some(dir) = dic_dir_of_raw(&raw) {
            return Some(dir);
        }
    }
    None
}

/// 当前执行词库的资源根：属于某个库（`pkg/<库名>/...`，含子包与子文件）时取库根，
/// 其余（启动词库、`private/`、`lib/` 等）取当前 .n 所在目录。
/// 优先按当前执行词条的来源文件判断，库函数被主词库调用时仍指向该库自己的 .n；
/// 取不到时回退到 `_词库路径_`。
pub(crate) fn current_dic_dir(d: &DicInputs) -> Option<std::path::PathBuf> {
    if let Some(dir) = source_dic_dir() {
        return Some(dir);
    }
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => dic_dir_of_raw(&s),
        _ => None,
    }
}

/// 把 `@/` 后的相对路径拼到资源根上，返回绝对路径文本。
fn at_join(dir: std::path::PathBuf, rest: &str) -> String {
    let rest = rest.trim_start_matches(['/', '\\']);
    let p = if rest.is_empty() { dir } else { dir.join(rest) };
    p.to_string_lossy().into_owned()
}

/// 解析 `@/` 前缀：相对当前词库的资源根（库根 / 词库文件目录），返回绝对路径文本。
/// 没有 `@/` 前缀时返回 None，由调用方按原有规则解析；取不到当前词库
/// （如宿主直接调用内置函数）时退化为数据目录。
pub(crate) fn at_path(d: &DicInputs, raw: &str) -> Option<String> {
    let rest = raw.trim_start().strip_prefix("@/")?;
    Some(at_join(
        current_dic_dir(d).unwrap_or_else(crate::layout::app_dir_path),
        rest,
    ))
}

/// 把 `@/` 前缀展开成绝对路径文本；非 `@/` 路径原样返回。
///
/// 给「加载词库 / 证书 / 静态目录」等不是文件读写函数、但同样吃路径的参数用：
/// 这些地方在注册时就要拿到真实路径（可能跨线程、跨进程加载），不能等到执行期再解析。
pub(crate) fn expand_at_path(raw: &str) -> String {
    let Some(rest) = raw.trim_start().strip_prefix("@/") else {
        return raw.to_string();
    };
    let dir = source_dic_dir().unwrap_or_else(crate::layout::app_dir_path);
    at_join(dir, rest)
}
