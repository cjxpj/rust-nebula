// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under the MIT License: use, modify and distribute freely,
// provided that the copyright and permission notice are retained.
// Full text: the LICENSE file at the repository root.
// SPDX-License-Identifier: MIT
//! Nebula 语言引擎与 C ABI SDK：词法 → AST → 字节码 → VM，内置函数、HTTP/WS、
//! 词库库运行环境，以及 [`sdk`] / [`ffi`] 暴露的公开语言 API。
//!
//! 源码按区域组织：`base`（基础原语）、`lang`（语言前端）、`runtime`（运行时核心）、
//! `builtins`（内置函数）、`net`（网络与 Web）、`host`（宿主装配）、`security`（安全治理）、
//! `data`（数据源）、`toolkit`（工具链与调试）、`extension`（扩展与隔离）、`api`（对外入口）。

// ============================================================================
// 区域入口
// ============================================================================

pub mod api;
pub mod base;
pub mod builtins;
pub mod data;
pub mod extension;
pub mod host;
pub mod lang;
pub mod net;
pub mod runtime;
pub mod security;
pub mod toolkit;

// ============================================================================
// 兼容导出：保持既有 `nebula::<模块>` 路径不变
// ============================================================================

pub use base::{cancel, config, error, memtrack, regex_util, util};
pub use base::fs::atomic_fs;
#[cfg(not(target_arch = "wasm32"))]
pub use base::fs::{filelock, tempdir};
pub use base::paths as layout;

pub use lang::{
    ast, compile, cond, diagnostic, expr, grammar, ir, lower, parser, pattern, strict, syntax, types,
};
#[allow(unused_imports)]
pub(crate) use lang::decorator;

pub use runtime::core::{decimal, inputs, model, value};
pub use runtime::dict::{compile_cache, compiled, imports, pkg_index, runner};
pub use runtime::exec::{defer, interp, vm};
pub use runtime::num::count;
pub use runtime::render::{output_segments, template};
pub use runtime::state::{channel, pool, shared_state, task};
#[cfg(not(target_arch = "wasm32"))]
pub use runtime::dict::startup;
#[cfg(not(target_arch = "wasm32"))]
pub use runtime::dict::lib_boot;
#[cfg(not(target_arch = "wasm32"))]
pub use runtime::state::{broadcast, runtime_bus};
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub use runtime::exec::jit;

#[cfg(not(target_arch = "wasm32"))]
pub use net::http::http_types;
#[cfg(not(target_arch = "wasm32"))]
pub use net::http as httpd;
#[cfg(not(target_arch = "wasm32"))]
pub use net::http::{multipart, session, tls};
#[cfg(not(target_arch = "wasm32"))]
#[allow(unused_imports)]
pub(crate) use net::http::chunked;
#[cfg(not(target_arch = "wasm32"))]
pub use net::{webdic, ws};

pub use host::{console, logger, settings};
#[cfg(not(target_arch = "wasm32"))]
pub use host::{engine, process, shutdown};

pub use security::{capability, limits, quota, sandbox, tenant};
#[cfg(not(target_arch = "wasm32"))]
pub use security::extsign;

pub use data::jsonschema;
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub use data::db_pool;
#[cfg(all(feature = "mysql", not(target_arch = "wasm32")))]
pub use data::mysql_pool;

pub use toolkit::{coverage, debug, format, monitor, precompile};
#[cfg(not(target_arch = "wasm32"))]
pub use toolkit::{dap, lsp};
#[cfg(not(target_arch = "wasm32"))]
#[allow(unused_imports)]
pub(crate) use toolkit::lsp::index as lsp_index;
pub use toolkit::debug::vars as debug_vars;
#[cfg(not(target_arch = "wasm32"))]
pub use toolkit::debug::dic as dic_debug;
pub use toolkit::precompile::{fix, lint};
#[cfg(not(target_arch = "wasm32"))]
pub use toolkit::precompile::doccheck;
pub(crate) use toolkit::precompile::typecheck;

#[cfg(not(target_arch = "wasm32"))]
pub use extension::{ext_host, extloader, worker, worker_client};

#[cfg(not(target_arch = "wasm32"))]
pub use api::{ffi, sdk};
#[cfg(feature = "fuzz-support")]
#[doc(hidden)]
pub use api::fuzz_support;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(unused_imports)]
pub(crate) use api::test_support;

/// 内置函数兼容入口：旧路径 `nebula::funcs` 继续可用。
pub use builtins as funcs;

/// macOS 原生窗口主线程泵（宿主主线程循环里调用；其他平台为空操作）。
pub use builtins::ui_pump;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 扩展库适配号：库依赖的引擎能力发生破坏性变更时递增。
///
/// 库的 `nebula.ini` 写 `适配版本 = N` 声明自己按哪一代能力编写：
/// N 小于本值时说明库落后于引擎，N 大于本值说明库要求更新的引擎。
/// 与 `VERSION` 解耦——产品版本号频繁发布，但适配号只在词库 API 破坏性变更时动。
pub const LIB_ADAPTER_VERSION: u32 = 6;

use std::sync::Once;
static INIT: Once = Once::new();

#[cfg(not(target_arch = "wasm32"))]
static LIB_ASSETS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets/lib");

/// 内嵌字体的 gzip 副本（构建期由 `build.rs` 从 `assets/font.ttf` 生成）。
#[cfg(not(target_arch = "wasm32"))]
static BUNDLED_FONT_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font.ttf.gz"));

/// 读取内嵌资源：目前只有 `font.ttf`（解压一次后缓存为静态字节）。
///
/// 优先由调用方读数据目录 `lib/font.ttf`（`release_builtin_lib` 首次启动释放）；
/// 这里只作为离线 / 只读目录下的兜底。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn bundled_font(name: &str) -> Option<&'static [u8]> {
    if name != "font.ttf" {
        return None;
    }
    static FONT: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        use std::io::Read as _;
        let mut out = Vec::with_capacity(3_200_000);
        let mut dec = flate2::read::GzDecoder::new(BUNDLED_FONT_GZ);
        dec.read_to_end(&mut out).ok().map(|_| out)
    })
    .as_deref()
}

/// 把内嵌库（`assets/lib/*.n`）中本地缺失的文件释放到 `dir`；已存在的文件不覆盖。
/// 同时把压缩内嵌的 `font.ttf` 释放到 `dir/font.ttf`（首次启动解压一次）。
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
    let font_path = dir.join("font.ttf");
    if !font_path.exists() {
        if let Some(bytes) = bundled_font("font.ttf") {
            let _ = std::fs::write(&font_path, bytes);
        }
    }
    Ok(())
}

/// 注册内置字典函数（幂等）。宿主在直接使用词库执行 API（如 CLI）前应先调用； Engine::new 会自动调用。
pub fn init() {
    INIT.call_once(|| {
        #[cfg(not(target_arch = "wasm32"))]
        builtins::sys::mark_start();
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

/// 从启动词库出发，沿 `$引入` 收集整棵依赖树的词库文件（全量预检用）。
#[cfg(not(target_arch = "wasm32"))]
pub fn dependency_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    toolkit::lsp::index::dependency_files(root)
}

#[cfg(not(target_arch = "wasm32"))]
pub use builtins::server::register_object_method;
#[cfg(not(target_arch = "wasm32"))]
pub use host::engine::{log_tag, log_tag_err, Engine, EngineConfig};
pub use base::error::{EngineError, Result};
#[cfg(not(target_arch = "wasm32"))]
pub use net::http::http_types::{HttpHandler, HttpRequest, HttpResponse, RouteRegistry, WsHandler};
pub use runtime::dict::runner::{
    dic_list_tests, dic_run, dic_run_script, dic_run_test, dic_run_timeout, NebulaDic, RunOutcome,
    TestOutcome,
};
pub use runtime::core::value::Value;
