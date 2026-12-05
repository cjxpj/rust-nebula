// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under the MIT License: use, modify and distribute freely,
// provided that the copyright and permission notice are retained.
// Full text: the LICENSE file at the repository root.
// SPDX-License-Identifier: MIT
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
    let dic = NebulaDic::from_text(path, content);
    engine_dic_run(&dic, trigger)
}

/// 以默认触发词 main（执行 [f]main） 执行一段词库源码。
#[wasm_bindgen]
pub fn run_dic(text: &str) -> String {
    dic_run("main.n", text, "main")
}
