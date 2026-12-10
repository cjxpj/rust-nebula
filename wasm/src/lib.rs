// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under the MIT License: use, modify and distribute freely,
// provided that the copyright and permission notice are retained.
// Full text: the LICENSE file at the repository root.
// SPDX-License-Identifier: MIT

//! wasm 的唯一导出层。
//!
//! 函数体都只有一行「调引擎」，逻辑不在这里复制一份：引擎侧原有的
//! `crates/nebula/src/wasm_api.rs` 已删除，避免同一个导出出现两份实现而悄悄漂移。
//!
//! 不要改成 `pub use nebula::...`：`#[wasm_bindgen]` 的跨 crate 再导出行为不稳定
//! （导出符号在 rlib 里、元数据在最终 cdylib 里），薄包装是唯一可靠写法。

use wasm_bindgen::prelude::*;

use nebula::{dic_run as engine_dic_run, init, NebulaDic};

/// 惰性初始化引擎（首次调用时注册内置函数）。
fn ensure_init() {
    init();
}

/// 以指定路径与触发词执行一段词库源码，返回匹配输出。
#[wasm_bindgen]
pub fn dic_run(path: &str, content: &str, trigger: &str) -> String {
    ensure_init();
    engine_dic_run(&NebulaDic::from_text(path, content), trigger)
}

/// 以默认触发词 main（执行 [f]main） 执行一段词库源码。
#[wasm_bindgen]
pub fn run_dic(text: &str) -> String {
    dic_run("main.n", text, "main")
}

