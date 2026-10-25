//! # nebula-plugin-opui-dll
//!
//! 控制面板的 **cdylib 外壳**：不链接 `nebula-engine`，只依赖稳定的 `nebula-plugin-abi`。
//!
//! opui 的业务代码（约 2 万行，深度依赖引擎内部类型）仍作为「内置插件服务」随引擎 DLL 分发，
//! 本外壳在 `init` 中调用 `install_builtin("opui")` 把它安装进宿主引擎：
//!   - 从核心插件列表移除 → 由 `plugins/opui/` 目录按需启用/停用；
//!   - 仍与引擎共享**唯一一份**全局状态（路由 / 面板 API / runtime_bus），不会出现多份注册表。
//!
//! 后续可按模块把 opui 业务逐步迁到 ABI（v2–v5 已覆盖 WS / HTTP / runtime_bus）。

use std::ffi::{c_char, c_int};

use nebula_plugin_abi as abi;

mod cache_admin;
mod config;
mod debug_admin;
mod net_admin;
mod task_admin;

/// 插件元信息：用于引擎依赖解析（`cloudtool` / `dic-loader` 依赖 `opui`）。
/// 真实菜单与描述由安装后的插件在 `Engine::run` 中覆盖。
const INFO_JSON: &str =
    r#"{"name":"opui","version":"0.1.0","abi":9,"deps":[],"menus":{"groups":[],"items":[]}}"#;
static INFO_C: &[u8] =
    b"{\"name\":\"opui\",\"version\":\"0.1.0\",\"abi\":9,\"deps\":[],\"menus\":{\"groups\":[],\"items\":[]}}\0";

#[no_mangle]
pub extern "C" fn nebula_plugin_info() -> *const c_char {
    INFO_C.as_ptr() as *const c_char
}

#[no_mangle]
pub extern "C" fn nebula_plugin_init(host: *const abi::NebulaHostApi) -> c_int {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| init_inner(host))).unwrap_or(9)
}

fn init_inner(host: *const abi::NebulaHostApi) -> c_int {
    if host.is_null() || unsafe { (*host).abi_version } != abi::HOST_ABI_VERSION {
        return 1;
    }
    abi::set_host(host);
    // 先登记 opui 名字：静态插件（cloudtool / dic-loader）在 Engine::run 中解析依赖时可见。
    if !abi::register_plugin(INFO_JSON) {
        return 2;
    }
    if !abi::install_builtin("opui") {
        return 3;
    }
    0
}

#[no_mangle]
pub extern "C" fn nebula_plugin_start() -> c_int {
    // 引擎 `run` 之后接管由外置实现负责的面板 API。
    let net = net_admin::register();
    let task = task_admin::register();
    let cache = cache_admin::register();
    let debug = debug_admin::register();
    if net && task && cache && debug {
        0
    } else {
        1
    }
}

#[no_mangle]
pub extern "C" fn nebula_plugin_stop() -> c_int {
    0
}
