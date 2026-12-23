use nebula::runtime::dict::runner::{check_dic, check_dic_strict, dic_run};
use nebula::{init, NebulaDic};

fn build(src: &str) -> NebulaDic {
    init();
    NebulaDic::from_text("strict.n", src)
}

/// 严格检测把未定义变量 / 未知函数从警告提升为错误。
#[test]
fn strict_check_promotes_silent_warnings() {
    init();
    let src = "\n[f]main\n%从未定义%\n$从未定义函数 1$\n";
    let normal = check_dic("t.n", src).unwrap();
    assert!(
        normal
            .iter()
            .any(|w| w.code == "NEB0015" && w.level == "warning"),
        "普通检测应保留 warning：{:?}",
        normal
    );
    let strict = check_dic_strict("t.n", src).unwrap();
    assert!(
        strict
            .iter()
            .any(|w| w.code == "NEB0015" && w.level == "error"),
        "严格检测应把未定义变量提升为 error：{:?}",
        strict
    );
    assert!(
        strict
            .iter()
            .any(|w| w.code == "NEB0016" && w.level == "error"),
        "严格检测应把未知函数提升为 error：{:?}",
        strict
    );
}

/// 严格模式下隐式赋值停在块内，不漂到函数帧。
#[test]
fn strict_implicit_assignment_stays_in_block() {
    init();
    let let_src = "\n[f]main\n如果:1\n    let x:1\n结束\n%x%\n";
    assert_eq!(dic_run(&build(let_src), "main"), "%x%", "let 应受块级作用域限制");
    let src = "\n[f]main\n如果:1\n    x:1\n结束\n%x%\n";
    assert_eq!(dic_run(&build(src), "main"), "1");
    let out = nebula::lang::strict::with_thread_enabled(true, || dic_run(&build(src), "main"));
    assert_eq!(out, "%x%", "严格模式下块内隐式变量不应泄漏到块外");

    // 循环体同理：严格模式下不能因为循环快路径而丢掉块作用域。
    let loop_src = "\n[f]main\n循环:i=3\n    x:1\n结束\n%x%\n";
    assert_eq!(dic_run(&build(loop_src), "main"), "1");
    let out = nebula::lang::strict::with_thread_enabled(true, || dic_run(&build(loop_src), "main"));
    assert_eq!(out, "%x%", "严格模式下循环体内的隐式变量不应泄漏到循环外");
}

/// 严格模式的运行期错误附带调用栈。
#[test]
fn strict_error_includes_call_stack() {
    init();
    let src = "\n[函数]内层\n$报错 出错$\n\n[函数]外层\n$内层$\n\n[f]main\n$外层$\n";
    let out = nebula::lang::strict::with_thread_enabled(true, || dic_run(&build(src), "main"));
    assert!(out.contains("调用栈："), "应输出调用栈：{:?}", out);
    assert!(out.contains("内层"), "调用栈应包含内层函数：{:?}", out);
}
