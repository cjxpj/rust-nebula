use std::ffi::{c_char, c_int};

use nebula_plugin_abi as abi;

mod cache_admin;
mod config;
mod debug_admin;
mod net_admin;
mod task_admin;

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
