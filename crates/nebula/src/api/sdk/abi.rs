//! C ABI 版本握手与能力查询：ABI 常量、`NebulaAbiInfo` 与编解码特性清单。

use super::*;

/// 整体 C ABI 版本：新增导出符号 / 语义扩展时递增；只增不改，旧符号保留至少一个次版本。
pub const NEBULA_ABI_VERSION: u32 = 11;

/// 宿主会话（`NebulaHost*`）符号代次：v11 只做加法，会话符号仍为 v10。
pub const NEBULA_HOST_ABI_VERSION: u32 = 10;

/// 已支持的符号代次；宿主据此判断某个年代的符号是否可用。
pub const SYMBOL_GENERATIONS: &[&str] = &["v9", "v10", "v11"];

/// 当前构建启用的 Cargo 特性（按固定顺序输出）。
fn build_features() -> Vec<&'static str> {
    const FEATURES: &[(&str, bool)] = &[
        ("jit", cfg!(feature = "jit")),
        ("full", cfg!(feature = "full")),
        ("standard", cfg!(feature = "standard")),
        ("fuzz-support", cfg!(feature = "fuzz-support")),
        ("pinyin", cfg!(feature = "pinyin")),
        ("dns", cfg!(feature = "dns")),
        ("mongodb", cfg!(feature = "mongodb")),
        ("redis", cfg!(feature = "redis")),
        ("markdown", cfg!(feature = "markdown")),
        ("notify", cfg!(feature = "notify")),
        ("mysql", cfg!(feature = "mysql")),
        ("sqlite", cfg!(feature = "sqlite")),
        ("image", cfg!(feature = "image")),
        ("html", cfg!(feature = "html")),
        ("ui", cfg!(feature = "ui")),
        ("http-client", cfg!(feature = "http-client")),
    ];
    FEATURES
        .iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect()
}

/// 宿主回调结果缓冲的上下限与缺省值（与 `NebulaHostCreate` 的 `outCap` 一致）。
fn buffer_limits_json() -> serde_json::Value {
    serde_json::json!({
        "callbackOutCapDefault": HOST_OUT_CAP,
        "callbackOutCapMin": HOST_OUT_CAP_MIN,
        "callbackOutCapMax": HOST_OUT_CAP_MAX,
    })
}

/// 平台信息（OS / CPU / 指针宽度 / 字节序）。
fn platform_json() -> serde_json::Value {
    serde_json::json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "family": std::env::consts::FAMILY,
        "pointerBytes": std::mem::size_of::<usize>(),
        "endian": if cfg!(target_endian = "little") { "little" } else { "big" },
    })
}

/// 版本与能力握手数据：宿主在加载本库后应读取并校验 `abiVersion` / `hostAbiVersion`。
pub(super) fn abi_info() -> serde_json::Value {
    serde_json::json!({
        "engineVersion": VERSION,
        "adapterVersion": crate::LIB_ADAPTER_VERSION,
        "abiVersion": NEBULA_ABI_VERSION,
        "hostAbiVersion": NEBULA_HOST_ABI_VERSION,
        "symbolGenerations": SYMBOL_GENERATIONS,
        "features": build_features(),
        "platform": platform_json(),
        "bufferLimits": buffer_limits_json(),
    })
}

/// 返回版本与能力握手信息（JSON 信封，`data` 为对象；用 `NebulaFreeString` 释放）。
///
/// 字段：`engineVersion`（引擎产物版本）、`adapterVersion`（词库适配号）、`abiVersion`（整体 ABI）、
/// `hostAbiVersion`（宿主会话符号代次）、`symbolGenerations`、`features`、`platform`、`bufferLimits`。
#[no_mangle]
pub extern "C" fn NebulaAbiInfo() -> *mut c_char {
    guard(|| ok_env(abi_info()))
}
