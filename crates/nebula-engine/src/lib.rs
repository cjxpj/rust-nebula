//! # nebula-engine
//!
//! Nebula 词库引擎库。负责三件事：
//!   1. **语言运行时**：解析 `.n` 词库、编译为字节码、由 VM 执行（`parser` / `ast` / `compile` / `vm` / `interp`）。
//!   2. **内置能力**：字典函数注册表（`funcs`）与内置函数实现（`builtins`）。
//!   3. **插件宿主**：`Plugin` trait、插件上下文与注册表、按插件列表遍历启动的 `Engine`（`plugin` / `engine`）。
//!
//! 宿主程序（如 `nebula-host`）只依赖本库，构造插件列表后交给 `Engine::run` 遍历启动。

pub mod ast;
pub mod builtins;
pub mod compile;
pub mod cond;
pub mod count;
pub mod diagnostic;
pub mod error;
pub mod expr;
pub mod format;
pub mod funcs;
pub mod grammar;
pub mod imports;
pub mod inputs;
pub mod interp;
pub mod ir;
pub mod ir_blocks;
pub mod layout;
pub mod lower;
pub mod model;
pub mod output_segments;
pub mod parser;
pub mod runner;
pub mod sandbox;
pub mod syntax;
pub mod template;
pub mod util;
pub mod value;
pub mod vm;
pub mod web_debug_panel;

// ===================== 非 wasm 目标专有模块 =====================
//
// 以下模块依赖原生 C 库 / 系统能力（SQLite、MySQL、动态库加载、TCP 服务端、
// SMTP/TLS、HTTP 客户端、HTML/Markdown 解析等），无法编译到 `wasm32-unknown-unknown`。
// wasm 目标只保留「解析 → 编译 → VM 执行」这条执行词库链路（`parser`/`compile`/`vm`/
// `interp`/`runner` 及不依赖系统能力的内置函数）。
pub mod archive;
#[cfg(not(target_arch = "wasm32"))]
pub mod dic_debug;
#[cfg(not(target_arch = "wasm32"))]
pub mod engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod extloader;
#[cfg(not(target_arch = "wasm32"))]
pub mod globaldb;
#[cfg(not(target_arch = "wasm32"))]
pub mod httpd;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub mod jit;
#[cfg(not(target_arch = "wasm32"))]
pub mod plugin;
#[cfg(not(target_arch = "wasm32"))]
pub mod runtime_bus;
#[cfg(not(target_arch = "wasm32"))]
pub mod webdic;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;

/// 引擎版本。
pub const VERSION: &str = "0.1.0";

use std::sync::Once;
static INIT: Once = Once::new();

/// 引擎自带的「词库实现的库」资源目录：`assets/lib/**`（内嵌）。
#[cfg(not(target_arch = "wasm32"))]
static LIB_ASSETS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets/lib");

/// 注册内置字典函数（幂等）。宿主在直接使用词库执行 API（如 CLI）前应先调用；
/// `Engine::new` 会自动调用。
pub fn init() {
    INIT.call_once(|| {
        builtins::register_all();
        #[cfg(not(target_arch = "wasm32"))]
        {
            // 引擎自带的库（部分内置函数已改用词库实现）：注册为 `lib/xxx.n` 资源词库并自动引入，
            // 这样任何词库都能直接调用，写法与原生内置函数一致。
            // 内置库**不释放到磁盘**：运行时（`Engine::run`）先按 `<数据目录>/lib/**` 的本地库覆盖登记，
            // 本地没有的再用这里的内嵌内容兜底。
            for f in LIB_ASSETS.files() {
                let name = f.path().to_string_lossy().replace('\\', "/");
                if name.ends_with(".n") {
                    if let Some(s) = f.contents_utf8() {
                        imports::register_resource_dic(&format!("lib/{}", name), s);
                    }
                }
            }
            let _ = imports::add_auto_import_resource_dir("lib");
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub use builtins::db::{sqlite_query, sqlite_tables, sqlite_update_cell, SqliteQuery, SqliteTable};
#[cfg(not(target_arch = "wasm32"))]
pub use builtins::server::register_object_method;
#[cfg(not(target_arch = "wasm32"))]
pub use engine::{log_plugin, log_plugin_err, Engine, EngineConfig, PluginEnv};
pub use error::{EngineError, Result};
#[cfg(not(target_arch = "wasm32"))]
pub use plugin::{
    ApiHandler, ApiRequest, ApiResponse, HttpHandler, HttpRequest, HttpResponse, MenuGroup,
    MenuItem, OpuiRegistry, Plugin, PluginContext, PluginInfo, PluginMeta, PluginRegistry,
    RouteRegistry, WsHandler,
};
pub use runner::{dic_run, dic_run_script, dic_run_timeout, NebulaDic, RunOutcome};
pub use value::Value;
