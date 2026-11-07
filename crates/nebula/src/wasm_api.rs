//! wasm 导出入口：把「执行词库」能力直接暴露在引擎 wasm 产物里。
//!
//! 仅 wasm32 目标编译；桌面 / 移动端不引入 wasm-bindgen。

use wasm_bindgen::prelude::*;

use crate::{dic_run as engine_dic_run, init, NebulaDic};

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
