#![cfg(all(feature = "jit", not(target_arch = "wasm32")))]

use nebula::{dic_run, NebulaDic};
use nebula::runtime::exec::jit;

#[test]
fn global_switch_disables_jit() {
    let src = "\n[f]main\na:0\n循环:i=5000\n    a+:1\n结束\n%a%";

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
