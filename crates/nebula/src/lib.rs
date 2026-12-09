// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under the MIT License: use, modify and distribute freely,
// provided that the copyright and permission notice are retained.
// Full text: the LICENSE file at the repository root.
// SPDX-License-Identifier: MIT
//! Nebula 语言引擎与 C ABI SDK：词法 → AST → 字节码 → VM，内置函数、HTTP/WS、
//! 词库库运行环境，以及 [`sdk`] / [`ffi`] 暴露的公开语言 API。

// ============================================================================
// 语言前端：词法、语法、AST、编译、类型
// ============================================================================

pub mod ast;
pub mod compile;
pub mod compile_cache;
pub(crate) mod decorator;
pub mod decimal;
pub mod diagnostic;
pub mod error;
pub mod expr;
pub mod grammar;
pub mod ir;
pub mod layout;
pub mod lower;
pub mod model;
pub mod parser;
pub mod pattern;
pub mod strict;
pub mod syntax;
pub mod types;

// ============================================================================
// 预编译检测：NEB 静态检查、lint 规则、类型检查、文本修正与文档检查
// ============================================================================

pub mod precompile;
pub use precompile::{fix, lint};
#[cfg(not(target_arch = "wasm32"))]
pub use precompile::doccheck;
pub(crate) use precompile::typecheck;

// ============================================================================
// 运行时：值、解释器、VM、内置函数、引入与执行
// ============================================================================

pub mod atomic_fs;
#[cfg(not(target_arch = "wasm32"))]
pub mod broadcast;
pub mod cancel;
pub mod channel;
mod chunked;
pub mod cond;
pub mod console;
pub mod count;
pub mod defer;
#[cfg(not(target_arch = "wasm32"))]
pub mod filelock;
pub mod funcs;
#[cfg(not(target_arch = "wasm32"))]
pub mod globaldb;
pub mod imports;
pub mod inputs;
pub mod interp;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub mod jit;
pub mod memtrack;
pub mod output_segments;
pub mod pool;
pub mod regex_util;
pub mod runner;
#[cfg(not(target_arch = "wasm32"))]
pub mod runtime_bus;
pub mod shared_state;
pub mod storage;
pub mod task;
pub mod template;
pub mod util;
pub mod value;
pub mod vm;

// ============================================================================
// 宿主与网络：引擎外壳、HTTP/WS、配置、会话、数据源
// ============================================================================

pub mod archive;
pub mod config;
#[cfg(not(target_arch = "wasm32"))]
pub mod engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod http_types;
#[cfg(not(target_arch = "wasm32"))]
pub mod httpd;
pub mod logger;
#[cfg(not(target_arch = "wasm32"))]
pub mod multipart;
#[cfg(not(target_arch = "wasm32"))]
pub mod mysql_pool;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
pub mod shutdown;
#[cfg(not(target_arch = "wasm32"))]
pub mod startup;
#[cfg(not(target_arch = "wasm32"))]
pub mod tempdir;
#[cfg(not(target_arch = "wasm32"))]
pub mod tls;
#[cfg(not(target_arch = "wasm32"))]
pub mod webdic;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;

// ============================================================================
// 安全治理：能力策略、沙箱、配额、租户、扩展签名
// ============================================================================

pub mod capability;
#[cfg(not(target_arch = "wasm32"))]
pub mod extsign;
pub mod limits;
pub mod quota;
pub mod sandbox;
pub mod tenant;

// ============================================================================
// 工具链：格式化、JSON Schema、LSP、覆盖率与编辑器设置
// ============================================================================

pub mod coverage;
pub mod format;
pub mod jsonschema;
#[cfg(not(target_arch = "wasm32"))]
pub mod lsp;
#[cfg(not(target_arch = "wasm32"))]
mod lsp_index;
pub mod settings;

// ============================================================================
// 调试：断点 / 单步 / 变量视图与词库文本调试
// ============================================================================

pub mod debug;
pub use debug::vars as debug_vars;
#[cfg(not(target_arch = "wasm32"))]
pub use debug::dic as dic_debug;

// ============================================================================
// DAP：Debug Adapter Protocol 调试适配器
// ============================================================================

#[cfg(not(target_arch = "wasm32"))]
pub mod dap;

// ============================================================================
// 扩展与进程：原生扩展宿主、执行器隔离 worker
// ============================================================================

/// SQLite 连接池（内部实现，随 数据库 内置函数一起使用）。
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub mod db_pool;
#[cfg(not(target_arch = "wasm32"))]
pub mod ext_host;
#[cfg(not(target_arch = "wasm32"))]
pub mod extloader;
/// 执行器子进程隔离 worker：独立进程加载并执行子词库（由父进程以隐藏参数启动）。
#[cfg(not(target_arch = "wasm32"))]
pub mod worker;
/// 执行器隔离的父进程侧：启动 worker、收发 JSON、超时回收。
#[cfg(not(target_arch = "wasm32"))]
pub mod worker_client;

// ============================================================================
// 公开入口：引擎 SDK、C ABI、运行器与测试辅助
// ============================================================================

// 统一运行时外壳：C ABI 与引擎 SDK。
#[cfg(not(target_arch = "wasm32"))]
pub mod ffi;
#[cfg(not(target_arch = "wasm32"))]
pub mod sdk;
/// 单元测试共享辅助（仅测试构建）。
#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_support;

// Fuzz 目标专用薄包装：只在 `fuzz-support` 特性下编译，不进入正常构建。
#[cfg(feature = "fuzz-support")]
#[doc(hidden)]
pub mod fuzz_support;

pub const VERSION: &str = "0.6.0";

/// 扩展库适配号：库依赖的引擎能力发生破坏性变更时递增。
///
/// 库的 `nebula.ini` 写 `适配版本 = N` 声明自己按哪一代能力编写：
/// N 小于本值时说明库落后于引擎，N 大于本值说明库要求更新的引擎。
/// 与 `VERSION` 解耦——产品版本号频繁发布，但适配号只在词库 API 破坏性变更时动。
pub const LIB_ADAPTER_VERSION: u32 = 3;

use std::sync::Once;
static INIT: Once = Once::new();

#[cfg(not(target_arch = "wasm32"))]
static LIB_ASSETS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets/lib");

/// 把内嵌库（`assets/lib/*.n`）中本地缺失的文件释放到 `dir`；已存在的文件不覆盖。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn release_builtin_lib(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for f in LIB_ASSETS.files() {
        let name = f.path().to_string_lossy().replace('\\', "/");
        if !name.ends_with(".n") {
            continue;
        }
        let path = dir.join(&name);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 单个文件写失败不影响其余库加载：本地已有的文件照常参与自动引入。
        let _ = std::fs::write(&path, f.contents());
    }
    Ok(())
}

/// 注册内置字典函数（幂等）。宿主在直接使用词库执行 API（如 CLI）前应先调用； Engine::new 会自动调用。
pub fn init() {
    INIT.call_once(|| {
        funcs::register_all();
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

/// 从启动词库出发，沿 `$引入` 收集整棵依赖树的词库文件（全量预检用）。
#[cfg(not(target_arch = "wasm32"))]
pub fn dependency_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    lsp_index::dependency_files(root)
}

#[cfg(not(target_arch = "wasm32"))]
pub use funcs::db::{sqlite_query, sqlite_tables, sqlite_update_cell, SqliteQuery, SqliteTable};
#[cfg(not(target_arch = "wasm32"))]
pub use funcs::server::register_object_method;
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

// ============================================================================
// 分类入口：按用途聚合模块路径；既有 `nebula::<模块>` 路径保持不变。
// ============================================================================

/// 语言前端入口：词法、语法、AST、编译、类型。
pub mod lang {
    pub use crate::{
        ast, compile, compile_cache, decimal, diagnostic, error, expr, grammar, ir, layout, lower,
        model, parser, pattern, strict, syntax, types,
    };
}

/// 运行时入口：值、解释器、VM、内置函数、引入与执行。
pub mod runtime {
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub use crate::jit;
    pub use crate::{
        atomic_fs, cancel, channel, cond, count, funcs, imports, inputs, interp, memtrack,
        output_segments, pool, regex_util, runner, shared_state, task, template, util, value, vm,
    };
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::{broadcast, filelock, globaldb, runtime_bus};
}

/// 宿主与网络入口：引擎外壳、HTTP/WS、配置、会话、数据源。
pub mod host {
    pub use crate::{archive, config, logger};
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::{
        engine, http_types, httpd, multipart, mysql_pool, process, session, shutdown, startup,
        tempdir, tls, webdic, ws,
    };
}

/// 安全治理入口：能力策略、沙箱、配额、租户、扩展签名。
pub mod security {
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::extsign;
    pub use crate::{capability, limits, quota, sandbox, tenant};
}

/// 工具链入口：格式化、JSON Schema、LSP、覆盖率与编辑器设置。
pub mod toolkit {
    pub use crate::{coverage, format, jsonschema, settings};
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::lsp;
}

/// 扩展与进程入口：原生扩展宿主、执行器隔离 worker。
pub mod extension {
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::{db_pool, ext_host, extloader, worker, worker_client};
}
