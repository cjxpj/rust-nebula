//! Cranelift JIT 回归：纯数值函数 / 整数循环，以及溢出、非数值回退路径。
//!
//! 仅在启用 `jit` 特性且非 wasm 目标时编译。

#![cfg(all(feature = "jit", not(target_arch = "wasm32")))]

use nebula_engine::{dic_run, jit, NebulaDic};

fn run_main(src: &str) -> String {
    dic_run(&NebulaDic::from_text("jit.n", src), "main")
}

/// 热调用后应产生原生代码。
#[test]
fn numeric_function_is_jitted() {
    let src = "\n[函数=1]加\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=50000\na:$加 %a%$\n<循环\n%a%";
    let before = jit::compiled_functions();
    assert_eq!(run_main(src), "50000");
    assert!(
        jit::compiled_functions() > before,
        "纯数值函数应被编译为原生代码"
    );
}

/// 多参数、乘法 / 减法 / 一元负号与常量。
#[test]
fn multi_arg_expression_semantics() {
    let src = "\n[函数=2]算\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:0\n循环>i=100\na:$算 3 4$\n<循环\n%a%";
    assert_eq!(run_main(src), "9");

    let src = "\n[函数=1]反\nr:[-%参数1%]\n%r%\n\n[f]main\na:0\n循环>i=100\na:$反 5$\n<循环\n%a%";
    assert_eq!(run_main(src), "-5");
}

/// 只引用参数本身的表达式：仍按数值解析后重新格式化。
#[test]
fn identity_expression_normalizes_number() {
    let src = "\n[函数=1]同\nr:[%参数1%]\n%r%\n\n[f]main\na:0\n循环>i=100\na:$同 007$\n<循环\n%a%";
    assert_eq!(run_main(src), "7");
}

/// 溢出时回退解释器（BigInt 语义），不产生错误结果。
#[test]
fn overflow_falls_back_to_interpreter() {
    let src = "\n[函数=1]加\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=100\na:$加 1$\n<循环\na:$加 9223372036854775807$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");
}

/// 非数值实参在 JIT 已编译后仍与解释执行一致。
#[test]
fn non_numeric_arg_matches_interpreter() {
    let src = "\n[函数=2]算\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:0\n循环>i=100\na:$算 3 4$\n<循环\na:$算 abc 1$\n%a%";
    let jitted = run_main(src);
    let plain = run_main("\n[函数=2]算\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:$算 abc 1$\n%a%");
    assert_eq!(jitted, plain);
}

/// 累加循环直接把纯数值函数内联进原生循环；函数结果变量在循环后可见。
#[test]
fn accumulating_call_loop_is_fused() {
    let src = "\n[函数=1]加\nr:[%参数1%+2]\n%r%\n\n[f]main\na:0\n循环>i=1000\na:$加 %a%$\n<循环\n%a%|%r%";
    assert_eq!(run_main(src), "2000|2000");
}

/// 内联循环的溢出同样整体回退，函数结果变量与累加变量保持一致。
#[test]
fn fused_call_loop_overflow_falls_back() {
    let src = "\n[函数=1]翻倍\nr:[%参数1%*2]\n%r%\n\n[f]main\na:1\n循环>i=100\na:$翻倍 %a%$\n<循环\n%a%|%r%";
    assert_eq!(
        run_main(src),
        "1267650600228229401496703205376|1267650600228229401496703205376"
    );
}

/// 实参不是累加变量时不做内联，按解释语义执行。
#[test]
fn call_loop_with_other_arg_is_not_fused() {
    assert_eq!(
        run_main("\n[函数=1]加\nr:[%参数1%+1]\n%r%\n\n[f]main\nx:5\nb:0\n循环>i=100\nb:$加 %x%$\n<循环\n%b%|%x%"),
        "6|5"
    );
}

/// 整数自增循环：结果与循环变量均正确写回。
#[test]
fn int_loop_is_jitted_and_writes_back() {
    let src = "\n[f]main\na:0\n循环>i=1000000\na+:1\n<循环\n%a%|%i%";
    let before = jit::compiled_functions();
    assert_eq!(run_main(src), "1000000|1000000");
    assert!(
        jit::compiled_functions() > before,
        "整数循环应被编译为原生代码"
    );
}

/// 自减 / 自乘循环。
#[test]
fn int_loop_sub_and_mul() {
    assert_eq!(
        run_main("\n[f]main\na:1000000\n循环>i=999999\na-:1\n<循环\n%a%|%i%"),
        "1|999999"
    );
    assert_eq!(
        run_main("\n[f]main\na:1\n循环>i=20\na*:2\n<循环\n%a%"),
        "1048576"
    );
}

/// 表达式循环 `a:[%a%+1]`。
#[test]
fn expr_loop_is_jitted() {
    assert_eq!(
        run_main("\n[f]main\na:0\n循环>i=1000000\na:[%a%+1]\n<循环\n%a%"),
        "1000000"
    );
}

/// 表达式循环溢出：整体回退解释器，得到 BigInt 结果。
#[test]
fn expr_loop_overflow_falls_back() {
    assert_eq!(
        run_main("\n[f]main\na:1\n循环>i=100\na:[%a%*2]\n<循环\n%a%"),
        "1267650600228229401496703205376"
    );
}

/// 不引用自身目标的表达式循环仍按解释语义执行（JIT 不接管）。
#[test]
fn expr_loop_with_other_vars_is_not_jitted() {
    assert_eq!(
        run_main("\n[f]main\nb:3\n循环>i=100\na:[%b%+1]\n<循环\n%a%|%b%"),
        "4|3"
    );
}
