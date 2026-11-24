// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under The Nebula License 1.0: use, modify and distribute freely,
// provided that notices are retained and modified versions are not named "Nebula".
// Full text: the LICENSE file in this directory.
// SPDX-License-Identifier: LicenseRef-Nebula-1.0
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
