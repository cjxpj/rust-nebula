//! # nebula-wasm
//!
//! 把 `nebula-engine` 的**执行词库**能力封装为 WebAssembly，供浏览器 / Node 侧 JS 调用。
//!
//! ## 导出面（只提供执行词库接口）
//! - [`run_dic`] —— `run_dic(text)`（默认触发词 `main`（执行 `[f]main`））
//! - [`dic_run`] —— `dic_run(path, content, trigger)`，可指定路径与触发词的通用入口
//!
//! 引擎侧以 `cfg(not(target_arch = "wasm32"))` 裁剪了依赖原生 C 库 / 系统能力的模块
//! （SQLite、MySQL、动态库、TCP 服务端、SMTP/TLS、HTTP 客户端、HTML/Markdown 等），
//! wasm 包只包含「解析 → 编译 → 字节码 VM 执行」这条链路及不依赖系统能力的内置函数。

use wasm_bindgen::prelude::*;

use nebula_engine::{dic_run as engine_dic_run, init, NebulaDic};

/// 惰性初始化引擎（首次调用时注册内置函数）。
fn ensure_init() {
    init();
}

/// 以指定路径与触发词执行一段词库源码，返回匹配输出。
///
/// - `path`：词库路径（用于相对引入与报错，可为 `"main.n"`）
/// - `content`：词库源码文本
/// - `trigger`：触发词
#[wasm_bindgen]
pub fn dic_run(path: &str, content: &str, trigger: &str) -> String {
    ensure_init();
    let dic = NebulaDic::from_text(path, content);
    engine_dic_run(&dic, trigger)
}

/// 以默认触发词 `main`（执行 `[f]main`） 执行一段词库源码。
#[wasm_bindgen]
pub fn run_dic(text: &str) -> String {
    dic_run("main.n", text, "main")
}
