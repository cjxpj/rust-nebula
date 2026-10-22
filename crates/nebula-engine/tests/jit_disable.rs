//! JIT 全局开关回归。
//!
//! 单独一个测试二进制：开关是进程级状态，若与 `tests/jit.rs` 的用例并行，
//! 会让「应产生原生代码」的断言偶发失败。

#![cfg(all(feature = "jit", not(target_arch = "wasm32")))]

use nebula_engine::{dic_run, jit, NebulaDic};

#[test]
fn global_switch_disables_jit() {
    let src = "\n[f]main\na:0\n循环>i=5000\na+:1\n<循环\n%a%";

    jit::set_enabled(false);
    assert!(!jit::enabled());
    assert!(!jit::stats().enabled);

    let dic = NebulaDic::from_text("jit_off.n", src);
    assert_eq!(dic_run(&dic, "main"), "5000");
    assert_eq!(dic.jit_compiled(), 0, "关闭后不应生成原生代码");

    jit::set_enabled(true);
    assert!(jit::enabled());
    let dic = NebulaDic::from_text("jit_on.n", src);
    assert_eq!(dic_run(&dic, "main"), "5000");
    assert!(dic.jit_compiled() > 0, "重新启用后应恢复编译");
}
