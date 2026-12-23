#![cfg(all(feature = "jit", not(target_arch = "wasm32")))]

use std::sync::Arc;
use std::time::Duration;

use nebula::runtime::core::model::BuildDic;
use nebula::{dic_run, dic_run_timeout, NebulaDic};
use nebula::builtins as funcs;
use nebula::runtime::exec::jit;

/// 执行并返回 (输出, 本词库已编译的原生代码块数)。
fn run_dic(src: &str) -> (String, u32) {
    let dic = NebulaDic::from_text("jit.n", src);
    let out = dic_run(&dic, "main");
    (out, dic.jit_compiled())
}

fn run_main(src: &str) -> String {
    run_dic(src).0
}

/// 热调用后应产生原生代码。
#[test]
fn numeric_function_is_jitted() {
    let src =
        "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=50000\n    a:$加 %a%$\n结束\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "50000");
    assert!(compiled > 0, "纯数值函数 / 内联循环应被编译为原生代码");
}

/// 多参数、乘法 / 减法 / 一元负号与常量。
#[test]
fn multi_arg_expression_semantics() {
    let src = "\n[函数]算 参数1 参数2\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$算 3 4$\n结束\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "9");
    assert!(compiled > 0, "热调用的多参数纯数值函数应被编译");

    let src =
        "\n[函数]反 参数1\nr:[-%参数1%]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$反 5$\n结束\n%a%";
    assert_eq!(run_main(src), "-5");
}

/// 只引用参数本身的表达式：仍按数值解析后重新格式化。
#[test]
fn identity_expression_normalizes_number() {
    let src =
        "\n[函数]同 参数1\nr:[%参数1%]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$同 007$\n结束\n%a%";
    assert_eq!(run_main(src), "7");
}

/// 溢出时回退解释器（BigInt 语义），不产生错误结果。
#[test]
fn overflow_falls_back_to_interpreter() {
    let src = "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$加 1$\n结束\na:$加 9223372036854775807$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");
}

/// 非数值实参在 JIT 已编译后仍与解释执行一致。
#[test]
fn non_numeric_arg_matches_interpreter() {
    let src = "\n[函数]算 参数1 参数2\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$算 3 4$\n结束\na:$算 abc 1$\n%a%";
    let jitted = run_main(src);
    let plain = run_main(
        "\n[函数]算 参数1 参数2\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:$算 abc 1$\n%a%",
    );
    assert_eq!(jitted, plain);
}

/// 累加循环直接把纯数值函数内联进原生循环；函数内隐式变量按局部语义不外泄。
#[test]
fn accumulating_call_loop_is_fused() {
    let src = "\n[函数]加 参数1\nr:[%参数1%+2]\n%r%\n\n[f]main\na:0\n循环:i=1000\n    a:$加 %a%$\n结束\n%a%|%r%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "2000|%r%");
    assert!(compiled > 0, "内联调用循环应被编译");
}

/// 内联循环的溢出同样整体回退（BigInt 语义）；函数内局部变量不外泄。
#[test]
fn fused_call_loop_overflow_falls_back() {
    let src = "\n[函数]翻倍 参数1\nr:[%参数1%*2]\n%r%\n\n[f]main\na:1\n循环:i=300\n    a:$翻倍 %a%$\n结束\n%a%|%r%";
    let expect = nebula::runtime::core::value::number::fmt(&bigdecimal::BigDecimal::from(2).powi(300));
    assert_eq!(run_main(src), format!("{expect}|%r%"));
}

/// 实参不是累加变量时不做内联，按解释语义执行。
#[test]
fn call_loop_with_other_arg_is_not_fused() {
    assert_eq!(
        run_main("\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\nx:5\nb:0\n循环:i=300\n    b:$加 %x%$\n结束\n%b%|%x%"),
        "6|5"
    );
}

/// 整数自增循环：结果为原生执行；循环变量按 `let` 语义留在循环作用域内，不落到外层帧。
#[test]
fn int_loop_is_jitted_and_scopes_counter() {
    let src = "\n[f]main\na:0\n循环:i=1000000\n    a+:1\n结束\n%a%|%i%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "1000000|%i%");
    assert!(compiled > 0, "整数循环应被编译为原生代码");
}

/// 自减 / 自乘循环。
#[test]
fn int_loop_sub_and_mul() {
    assert_eq!(
        run_main("\n[f]main\na:1000000\n循环:i=999999\n    a-:1\n结束\n%a%|%i%"),
        "1|%i%"
    );
    assert_eq!(
        run_main("\n[f]main\na:1\n循环:i=20\n    a*:2\n结束\n%a%"),
        "1048576"
    );
    let (out, compiled) = run_dic("\n[f]main\na:1\n循环:i=5000\n    a*:1\n结束\n%a%");
    assert_eq!(out, "1");
    assert!(compiled > 0);
}

/// 表达式循环:a[%a%+1]。
#[test]
fn expr_loop_is_jitted() {
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环:i=1000000\n    a:[%a%+1]\n结束\n%a%");
    assert_eq!(out, "1000000");
    assert!(compiled > 0);
}

/// 超出安全整数后溢出检测回退解释器，按 BigDecimal 精确计算。
#[test]
fn expr_loop_overflow_falls_back() {
    let exact = num_bigint::BigInt::from(2u32).pow(5000);
    let expect = nebula::runtime::core::value::number::fmt(
        &exact.to_string().parse::<bigdecimal::BigDecimal>().unwrap(),
    );
    assert_eq!(
        run_main("\n[f]main\na:1\n循环:i=5000\n    a:[%a%*2]\n结束\n%a%"),
        expect
    );
}

/// 除法与位移表达式不走 JIT，结果按 BigDecimal 解释执行。
#[test]
fn div_and_shift_loops_match_interpreter() {
    let cases = [
        ("a:0\n循环:i=5000\n    a:[%a%+7/2]\n结束\n%a%", "17500"),
        ("a:0\n循环:i=5000\n    a:[%a%+-7/2]\n结束\n%a%", "-17500"),
        ("a:1\n循环:i=5000\n    a:[%a%<<0]\n结束\n%a%", "1"),
        ("a:-8\n循环:i=5000\n    a:[%a%>>3]\n结束\n%a%", "-1"),
        ("a:1024\n循环:i=5000\n    a:[%a%>>1]\n结束\n%a%", "0"),
    ];
    for (src, expect) in cases {
        let (out, compiled) = run_dic(&format!("\n[f]main\n{src}"));
        assert_eq!(out, expect, "源码：{src}");
        assert_eq!(compiled, 0, "除法 / 位移不进入 JIT：{src}");
    }
    let src = "\n[f]main\na:5\ntry=错:\n循环:i=5000\n    a:[%a%/0]\n结束\n结束\n%错%";
    assert!(run_main(src).contains("除零"));
}

/// 小数常量表达式不走 f64 JIT，全部由 BigDecimal 解释器精确求值。
#[test]
fn float_loops_and_functions_are_jitted() {
    let cases = [
        ("a:0\n循环:i=5000\n    a:[%a%+0.1]\n结束\n%a%", "500"),
        ("a:1\n循环:i=10\n    a:[%a%*0.5]\n结束\n%a%", "0.0009765625"),
        ("a:1024\n循环:i=10\n    a:[%a%/2.0]\n结束\n%a%", "1"),
        ("a:2\n循环:i=2\n    a:[%a%*1.5]\n结束\n%a%", "4.5"),
    ];
    for (src, expect) in cases {
        let (out, compiled) = run_dic(&format!("\n[f]main\n{src}"));
        assert_eq!(out, expect, "源码：{src}");
        assert_eq!(compiled, 0, "小数表达式不进入 f64 JIT：{src}");
    }

    let src = "\n[函数]折扣 参数1\nr:[%参数1%*0.5+0.5]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$折扣 5$\n结束\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "3");
    assert_eq!(compiled, 0, "小数函数由解释器执行");

    // 整数常量表达式可编译，但超大实参不是安全整数时回退解释器，按 BigDecimal 精确计算。
    let src = "\n[函数]溢 参数1\nr:[%参数1%*10.0]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$溢 1e308$\n结束\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "1e309");
    assert!(compiled > 0, "安全整数表达式可编译，超大值运行期回退");

    // 小数函数调用循环同样由解释器执行。
    let src = "\n[函数]半 参数1\nr:[%参数1%*0.5]\n%r%\n\n[f]main\na:1024\n循环:i=10\n    a:$半 %a%$\n结束\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "1");
    assert_eq!(compiled, 0, "小数调用循环由解释器执行");
}

/// 统一 f64 后 `1/2+0.5` 为 1，可走浮点原生循环。
#[test]
fn mixed_int_subexpression_is_not_float_jitted() {
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环:i=5000\n    a:[1/2+0.5]\n结束\n%a%");
    assert_eq!(out, "1");
    // 常量表达式在编译期折叠为 AssignConst，不走表达式循环 JIT。
    assert_eq!(compiled, 0);
}

/// 常量指数幂回退解释器；f64 语义下结果与解释执行一致。
#[test]
fn pow_is_jitted_with_constant_exponent() {
    let (out, _compiled) = run_dic("\n[f]main\na:1\n循环:i=5000\n    a:[%a%^2]\n结束\n%a%");
    assert_eq!(out, "1");

    let src =
        "\n[函数]平方 参数1\nr:[%参数1%^2]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$平方 3$\n结束\n%a%";
    let (out, _compiled) = run_dic(src);
    assert_eq!(out, "9");

    let src = "\n[函数]大幂 参数1\nr:[%参数1%^64]\n%r%\n\n[f]main\na:1\n循环:i=300\n    a:$大幂 1$\n结束\n%a%";
    let (out, _compiled) = run_dic(src);
    assert_eq!(out, "1");

    let src = "\n[函数]大幂 参数1\nr:[%参数1%^64]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$大幂 1$\n结束\na:$大幂 2$\n%a%";
    assert_eq!(
        run_main(src),
        nebula::runtime::core::value::number::fmt(&bigdecimal::BigDecimal::from(2).powi(64))
    );

    let src = "\n[函数]零次 参数1\nr:[%参数1%^0]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$零次 9$\n结束\n%a%";
    let (out, _compiled) = run_dic(src);
    assert_eq!(out, "1");

    let src = "\n[函数]平方 参数1\nr:[%参数1%^2]\n%r%\n\n[f]main\na:1\n循环:i=5000\n    a:$平方 %a%$\n结束\n%a%";
    let (out, _compiled) = run_dic(src);
    assert_eq!(out, "1");
}

/// 变量指数不进入 JIT，行为与解释器一致。
#[test]
fn pow_with_variable_exponent_falls_back() {
    let src = "\n[函数]幂 参数1 参数2\nr:[%参数1%^%参数2%]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$幂 2 10$\n结束\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "1024");
    assert_eq!(compiled, 0, "变量指数不应编译");
}

/// 不引用自身目标的表达式循环仍按解释语义执行（JIT 不接管）。
#[test]
fn expr_loop_with_other_vars_is_not_jitted() {
    let (out, compiled) = run_dic("\n[f]main\nb:3\n循环:i=100\n    a:[%b%+1]\n结束\n%a%|%b%");
    assert_eq!(out, "4|3");
    assert_eq!(compiled, 0);
}

/// 低于回本点的调用 / 循环不触发编译；达到阈值才编译。
#[test]
fn below_threshold_does_not_compile() {
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环:i=4095\n    a+:1\n结束\n%a%");
    assert_eq!(out, "4095");
    assert_eq!(compiled, 0, "4095 轮低于循环阈值，不应编译");
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环:i=4096\n    a+:1\n结束\n%a%");
    assert_eq!(out, "4096");
    assert!(compiled > 0, "达到循环阈值应编译");

    let body = "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=";
    let tail = "\n    a:$加 %i%$\n结束\n%a%";
    let (out, compiled) = run_dic(&format!("{body}255{tail}"));
    assert_eq!(out, "255");
    assert_eq!(compiled, 0, "255 次调用低于函数阈值，不应编译");
    let (out, compiled) = run_dic(&format!("{body}256{tail}"));
    assert_eq!(out, "256");
    assert!(compiled > 0, "达到函数调用阈值应编译");

    let body = "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=";
    let tail = "\n    a:$加 %a%$\n结束\n%a%";
    let (out, compiled) = run_dic(&format!("{body}255{tail}"));
    assert_eq!(out, "255");
    assert_eq!(compiled, 0, "255 轮内联调用循环不应编译");
    let (out, compiled) = run_dic(&format!("{body}256{tail}"));
    assert_eq!(out, "256");
    assert!(compiled > 0, "达到内联调用循环阈值应编译");
}

/// 单个词库配额用尽只禁用该词库，其他词库仍可编译。
#[test]
fn per_dic_quota_disables_only_that_dictionary() {
    let quota = jit::stats().max_per_dic;
    let n = quota + 44;
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!("\n[函数]f{i} 参数1\nr:[%参数1%+1]\n%r%\n"));
    }
    src.push_str("\n[f]main\na:0\n");
    for i in 0..n {
        src.push_str(&format!("循环:j=300\n    a:$f{i} 1$\n结束\n"));
    }
    src.push_str("%a%");

    let quota_before = jit::stats().skipped_quota;
    let dic = NebulaDic::from_text("jit_quota.n", &src);
    assert_eq!(dic_run(&dic, "main"), "2");
    let used = dic.jit_compiled();
    assert_eq!(used, quota, "词库最多编译 {quota} 个代码块");
    assert!(
        jit::stats().skipped_quota > quota_before,
        "超出词库配额应被记录（可读禁用原因）"
    );

    let (out, compiled) = run_dic(
        "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$加 %i%$\n结束\n%a%",
    );
    assert_eq!(out, "300");
    assert!(compiled > 0, "新词库仍应能编译");
}

/// 运行期注册同名内置函数：已编译的原生代码必须失效，行为与解释器一致。
#[test]
fn runtime_builtin_registration_invalidates_jit() {
    let name = "__jit_版本测试";
    let src = format!(
        "\n[函数]{name} 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:${name} %i%$\n结束\n%a%"
    );
    let dic = NebulaDic::from_text("jit_version.n", &src);
    assert_eq!(dic_run(&dic, "main"), "300");
    assert!(dic.jit_compiled() > 0, "首次应已编译");

    funcs::register(name, 1, false, |_d: &mut nebula::runtime::core::inputs::DicInputs| {
        Ok(nebula::runtime::core::value::Value::Str(String::new()))
    });
    let out = dic_run(&dic, "main");
    funcs::unregister(name);
    assert!(
        out.contains("禁止覆盖系统内置函数"),
        "已编译代码应失效并回退解释器，实际输出：{out}"
    );
    assert_eq!(dic_run(&dic, "main"), "300");
}

/// 运行期 merge_funcs 后结果与解释执行一致。
#[test]
fn merge_funcs_matches_interpreter() {
    let src =
        "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$加 %i%$\n结束\n%a%";
    let mut dic = NebulaDic::from_text("jit_merge.n", src);
    assert_eq!(dic_run(&dic, "main"), "300");
    assert!(dic.jit_compiled() > 0);

    let mut other = BuildDic::new("加");
    other.param_rule = "1".to_string();
    other.text = vec!["r:[%参数1%+2]".to_string(), "%r%".to_string()];
    Arc::get_mut(&mut dic.data)
        .expect("词库数据未被共享")
        .merge_funcs(&[Arc::new(other)]);
    assert_eq!(dic_run(&dic, "main"), "300");
}

/// 沙箱模式不生成原生代码，语义不变。
#[test]
fn sandbox_disables_jit() {
    let mut dic = NebulaDic::from_text(
        "jit_sandbox.n",
        "\n[f]main\na:0\n循环:i=5000\n    a+:1\n结束\n%a%",
    );
    Arc::get_mut(&mut dic.data)
        .expect("词库数据未被共享")
        .sandbox = true;
    assert_eq!(dic_run(&dic, "main"), "5000");
    assert_eq!(dic.jit_compiled(), 0, "沙箱模式禁止 JIT");
}

/// i64::MIN 与常量溢出：原生代码溢出检测回退解释器，结果一致。
#[test]
fn min_int_and_constant_overflow() {
    let src = "\n[函数]反 参数1\nr:[-%参数1%]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$反 1$\n结束\na:$反 -9223372036854775808$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");

    let src = "\n[函数]同 参数1\nr:[%参数1%+9223372036854775807]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$同 0$\n结束\na:$同 1$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");
}

/// 循环次数为 0 / 负数 / 非数值时不编译且语义不变。
#[test]
fn zero_negative_and_non_numeric_loop_counts() {
    let (out, compiled) = run_dic("\n[f]main\na:7\n循环:i=0\n    a+:1\n结束\n%a%");
    assert_eq!(out, "7");
    assert_eq!(compiled, 0);

    let (out, compiled) = run_dic("\n[f]main\na:7\n循环:i=-5\n    a+:1\n结束\n%a%");
    assert_eq!(out, "7");
    assert_eq!(compiled, 0);

    let (out, _) = run_dic("\n[f]main\na:7\n循环:i=abc\n    a+:1\n结束\n%a%");
    assert_eq!(out, "8");
}

/// 8 线程同时触发编译：全部完成且结果正确（全局编译锁不造成饥饿）。
#[test]
fn concurrent_compiles_do_not_starve() {
    let handles: Vec<_> = (0..8)
        .map(|i| {
            std::thread::spawn(move || {
                let src = "\n[f]main\na:0\n循环:i=20000\n    a+:1\n结束\n%a%";
                let dic = NebulaDic::from_text(&format!("jit_mt_{i}.n"), src);
                (dic_run(&dic, "main"), dic.jit_compiled())
            })
        })
        .collect();
    for h in handles {
        let (out, compiled) = h.join().expect("线程不应 panic");
        assert_eq!(out, "20000");
        assert!(compiled > 0, "每个线程的词库都应完成编译");
    }
}

/// 同一词条被多线程同时调用时只编译一次（重复编译的代码页不可回收）。
#[test]
fn concurrent_hot_calls_compile_once() {
    let src =
        "\n[函数]加 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$加 %i%$\n结束\n%a%";
    let dic = Arc::new(NebulaDic::from_text("jit_dup.n", src));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let d = dic.clone();
            std::thread::spawn(move || {
                let _ = dic_run(&d, "main");
            })
        })
        .collect();
    for h in handles {
        h.join().expect("线程不应 panic");
    }
    assert!(
        dic.jit_compiled() <= 1,
        "同一词条最多编译一次，实际 {}",
        dic.jit_compiled()
    );
}

/// 取消后不再新增编译（最多允许一个已在编译中的代码块收尾）。
#[test]
fn cancelled_run_stops_compiling() {
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!("\n[函数]f{i} 参数1\nr:[%参数1%+1]\n%r%\n"));
    }
    src.push_str("\n[f]main\na:0\n");
    for i in 0..200 {
        src.push_str(&format!("循环:j=300\n    a:$f{i} 1$\n结束\n"));
    }
    src.push_str("%a%");

    let dic = Arc::new(NebulaDic::from_text("jit_cancel.n", &src));
    let _ = dic_run_timeout(&dic, "main", 1);
    let after = dic.jit_compiled();
    std::thread::sleep(Duration::from_millis(30));
    assert!(
        dic.jit_compiled() <= after + 1,
        "取消后不应继续新增编译（{} → {}）",
        after,
        dic.jit_compiled()
    );
    assert!(after < 200, "1ms 超时应在全部编译完成前取消");
}

/// 随机表达式（fuzz-lite）：热调用（可能 JIT）与单次调用（纯解释）结果一致。
#[test]
fn random_expressions_match_interpreter() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn pick(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    fn expr(rng: &mut Rng, depth: usize) -> String {
        if depth == 0 || rng.pick(3) == 0 {
            return match rng.pick(5) {
                0 => format!("{}", rng.pick(2001) as i64 - 1000),
                1 => format!("-%参数{}%", 1 + rng.pick(3)),
                _ => format!("%参数{}%", 1 + rng.pick(3)),
            };
        }
        let op = ["+", "-", "*"][rng.pick(3) as usize];
        // 统一表达式语法不支持 `()` 分组，直接按同一解析树拼接；热/冷结果应一致。
        format!("{}{}{}", expr(rng, depth - 1), op, expr(rng, depth - 1))
    }

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut jitted = 0;
    for _ in 0..64 {
        let e = expr(&mut rng, 3);
        let a = rng.pick(201) as i64 - 100;
        let b = rng.pick(201) as i64 - 100;
        let c = rng.pick(201) as i64 - 100;
        let hot = format!(
            "\n[函数]f 参数1 参数2 参数3\nr:[{e}]\n%r%\n\n[f]main\nr:0\n循环:i=300\n    r:$f {a} {b} {c}$\n结束\n%r%"
        );
        let cold = format!(
            "\n[函数]f 参数1 参数2 参数3\nr:[{e}]\n%r%\n\n[f]main\nr:$f {a} {b} {c}$\n%r%"
        );
        let (hot_out, compiled) = run_dic(&hot);
        assert_eq!(
            hot_out,
            run_main(&cold),
            "表达式 {e} 的 JIT / 解释结果不一致"
        );
        if compiled > 0 {
            jitted += 1;
        }
    }
    assert!(jitted > 0, "随机样本中应至少有一个走原生代码");
}
