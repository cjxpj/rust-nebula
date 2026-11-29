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
pub mod mongo;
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
        mongo::register();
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

/// 当前插件的目录（`_词库路径_` 原文）。宿主没有预置时返回空串。
pub(crate) fn dic_path(d: &DicInputs) -> String {
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    }
}

/// 插件自己的数据目录：`<词库根>/_data/<插件名>`。
///
/// 词库根取 `_词库路径_` 的父目录、插件名取其最后一段，所以 `nebula/登录` 的数据落在
/// `nebula/_data/登录`。`nebula/` 根下因此只剩插件目录与 `_data`，
/// 备份/迁移时不用在一堆源码里挑出哪些是运行期数据。
///
/// **库（`pkg/<库名>/…`）不参与**：库是随启动器分发的整包资源，升级时整库覆盖
/// （`bundle::prune_subset` 会删掉内嵌清单外的文件），数据写进 `_data` 会被一起清掉；
/// 而且同一库的多个文件（`协议/main.n`、`长连接.n`、`面板.n`）会各看各的
/// `_data/<文件名>`，互相读不到对方存的账号数据。库内相对路径按开发规范落数据目录。
pub(crate) fn dic_data_dir(d: &DicInputs) -> Option<std::path::PathBuf> {
    let raw = dic_path(d);
    let path = std::path::Path::new(raw.trim());
    if path.as_os_str().is_empty() {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    let root = path.parent()?;
    // 只有裸文件名（`t.n`）或纯文本词库没有插件目录，不能凭空造出 `_data/<名>`：
    // 这种词库的相对路径仍按运行目录（数据目录）解析。
    if root.as_os_str().is_empty() {
        return None;
    }
    if crate::imports::lib_owner_from_path(&raw).is_some() {
        return None;
    }
    Some(root.join("_data").join(name))
}

/// 把相对路径落到插件数据目录；绝对路径返回 `None`，交回原有解析规则。
///
/// 这样 `$写文件 账号.json %文本%$` 直接写进自己的数据目录，插件既不用拼
/// `_词库路径_`，也不会把运行期数据混进源码目录。`@/` 前缀仍先由 [`at_path`]
/// 按资源根解析，语义不变。
pub(crate) fn data_path(d: &DicInputs, raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    // 绝对路径：`/x`、`\x`、UNC、`C:\x` / `C:/x`，以及 Windows 的盘符相对 `C:foo`。
    if text.starts_with('/') || text.starts_with('\\') {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let path = std::path::Path::new(text);
    if path.is_absolute() {
        return None;
    }
    let dir = dic_data_dir(d)?;
    adopt_legacy_plugin_dir(&dic_path(d), &dir);
    Some(dir.join(path).to_string_lossy().into_owned())
}

/// 11-22 迁移：老插件把运行数据写在 `<插件>/data/`，第一次访问数据目录时整目录搬进
/// `_data/<插件名>`。两边同在 `nebula/` 下，rename 是原子操作，不会出现搬一半。
///
/// 只搬一次：目标目录已存在就直接返回，后续读写都在新位置。
fn adopt_legacy_plugin_dir(plugin: &str, target: &std::path::Path) {
    let plugin = plugin.trim();
    if plugin.is_empty() || target.exists() {
        return;
    }
    let legacy = std::path::Path::new(plugin).join("data");
    if !legacy.is_dir() {
        return;
    }
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::rename(&legacy, target);
}

/// 11-22 之前插件把数据写在自己目录里（如 `登录/data/账号.json`）。
///
/// 读相对路径时，新位置还没有而老位置有，就继续读老的那份——这样升级不用手工搬，
/// 下一次写入自然落到 `_data`，老目录不会再被碰。
pub(crate) fn legacy_data_path(d: &DicInputs, raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.starts_with('/') || text.starts_with('\\') {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let plugin = dic_path(d);
    let plugin = plugin.trim();
    if plugin.is_empty() {
        return None;
    }
    Some(std::path::Path::new(plugin).join(text).to_string_lossy().into_owned())
}
