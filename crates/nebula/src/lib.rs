//! Nebula 语言引擎与 C ABI SDK：词法 → AST → 字节码 → VM，内置函数、HTTP/WS、
//! 词库库运行环境，以及 [`sdk`] / [`ffi`] 暴露的公开语言 API。
//!
//! 本 crate 只做语言库（rlib + cdylib）；宿主 CLI、面板自动化、单文件运行器与
//! 打包器都在 `nebula-launcher`。

pub mod ast;
pub mod atomic_fs;
pub mod audit;
#[cfg(not(target_arch = "wasm32"))]
pub mod broadcast;
pub mod builtins;
pub mod cancel;
pub mod capability;
pub mod channel;
mod chunked;
pub mod compile;
pub mod compile_cache;
pub mod cond;
pub mod config;
pub mod coverage;
pub mod count;
#[cfg(not(target_arch = "wasm32"))]
pub mod dap;
/// SQLite 连接池（内部实现，随 数据库 内置函数一起使用）。
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub mod db_pool;
pub mod debug;
pub mod debug_vars;
pub mod decimal;
pub mod diagnostic;
#[cfg(not(target_arch = "wasm32"))]
pub mod doccheck;
pub mod error;
pub mod expr;
#[cfg(not(target_arch = "wasm32"))]
pub mod extsign;
pub mod format;
pub mod funcs;
pub mod grammar;
#[cfg(not(target_arch = "wasm32"))]
pub mod http_types;
pub mod imports;
pub mod inputs;
pub mod interp;
pub mod ir;
pub mod ir_blocks;
pub mod jsonschema;
pub mod layout;
pub mod limits;
pub mod lint;
pub mod logger;
#[cfg(not(target_arch = "wasm32"))]
pub mod lsp;
pub mod lower;
pub mod memtrack;
pub mod model;
#[cfg(not(target_arch = "wasm32"))]
pub mod multipart;
pub mod mysql_pool;
pub mod nursery;
pub mod output_segments;
pub mod parser;
pub mod pattern;
pub mod pool;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;
pub mod quota;
pub mod regex_util;
pub mod runner;
pub mod sandbox;
pub mod settings;
pub mod shared_state;
#[cfg(not(target_arch = "wasm32"))]
pub mod startup;
pub mod strict;
pub mod syntax;
pub mod task;
pub mod tenant;
#[cfg(not(target_arch = "wasm32"))]
pub mod tempdir;
pub mod template;
pub(crate) mod typecheck;
#[cfg(not(target_arch = "wasm32"))]
pub mod tls;
pub mod types;
pub mod util;
pub mod value;
pub mod vm;
/// 执行器子进程隔离 worker：独立进程加载并执行子词库（由父进程以隐藏参数启动）。
#[cfg(not(target_arch = "wasm32"))]
pub mod worker;
/// 执行器隔离的父进程侧：启动 worker、收发 JSON、超时回收。
#[cfg(not(target_arch = "wasm32"))]
pub mod worker_client;
#[cfg(not(target_arch = "wasm32"))]
pub mod web_debug_panel;

pub mod archive;
#[cfg(not(target_arch = "wasm32"))]
pub mod dic_debug;
#[cfg(not(target_arch = "wasm32"))]
pub mod engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod ext_host;
#[cfg(not(target_arch = "wasm32"))]
pub mod extloader;
#[cfg(not(target_arch = "wasm32"))]
pub mod filelock;
#[cfg(not(target_arch = "wasm32"))]
pub mod globaldb;
#[cfg(not(target_arch = "wasm32"))]
pub mod httpd;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub mod jit;
#[cfg(not(target_arch = "wasm32"))]
pub mod runtime_bus;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
pub mod shutdown;
#[cfg(not(target_arch = "wasm32"))]
pub mod webdic;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;

/// 单元测试共享辅助（仅测试构建）。
#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_support;

// 统一运行时外壳：C ABI 与引擎 SDK。
#[cfg(not(target_arch = "wasm32"))]
pub mod ffi;
#[cfg(not(target_arch = "wasm32"))]
pub mod sdk;

// Fuzz 目标专用薄包装：只在 `fuzz-support` 特性下编译，不进入正常构建。
#[cfg(feature = "fuzz-support")]
#[doc(hidden)]
pub mod fuzz_support;

pub const VERSION: &str = "0.1.0";

use std::sync::Once;
static INIT: Once = Once::new();

#[cfg(not(target_arch = "wasm32"))]
static LIB_ASSETS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets/lib");

/// 注册内置字典函数（幂等）。宿主在直接使用词库执行 API（如 CLI）前应先调用； Engine::new 会自动调用。
pub fn init() {
    INIT.call_once(|| {
        builtins::register_all();
        #[cfg(not(target_arch = "wasm32"))]
        {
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
pub use engine::{log_tag, log_tag_err, Engine, EngineConfig};
pub use error::{EngineError, Result};
#[cfg(not(target_arch = "wasm32"))]
pub use http_types::{HttpHandler, HttpRequest, HttpResponse, RouteRegistry, WsHandler};
pub use runner::{
    dic_list_tests, dic_run, dic_run_script, dic_run_test, dic_run_timeout, NebulaDic, RunOutcome,
    TestOutcome,
};
pub use value::Value;
