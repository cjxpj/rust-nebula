//! Cranelift JIT 回归：纯数值函数 / 整数循环，以及溢出、非数值回退路径。
//!
//! 仅在启用 `jit` 特性且非 wasm 目标时编译。

#![cfg(all(feature = "jit", not(target_arch = "wasm32")))]

use std::sync::Arc;
use std::time::Duration;

use nebula_engine::{dic_run, dic_run_timeout, funcs, jit, model::BuildDic, NebulaDic};

/// 执行并返回 `(输出, 本词库已编译的原生代码块数)`。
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
    let src = "\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=50000\na:$加 %a%$\n<循环\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "50000");
    assert!(compiled > 0, "纯数值函数 / 内联循环应被编译为原生代码");
}

/// 多参数、乘法 / 减法 / 一元负号与常量。
#[test]
fn multi_arg_expression_semantics() {
    let src = "\n[函数]算(参数1,参数2)\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$算 3 4$\n<循环\n%a%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "9");
    assert!(compiled > 0, "热调用的多参数纯数值函数应被编译");

    let src = "\n[函数]反(参数1)\nr:[-%参数1%]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$反 5$\n<循环\n%a%";
    assert_eq!(run_main(src), "-5");
}

/// 只引用参数本身的表达式：仍按数值解析后重新格式化。
#[test]
fn identity_expression_normalizes_number() {
    let src = "\n[函数]同(参数1)\nr:[%参数1%]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$同 007$\n<循环\n%a%";
    assert_eq!(run_main(src), "7");
}

/// 溢出时回退解释器（BigInt 语义），不产生错误结果。
#[test]
fn overflow_falls_back_to_interpreter() {
    let src = "\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$加 1$\n<循环\na:$加 9223372036854775807$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");
}

/// 非数值实参在 JIT 已编译后仍与解释执行一致。
#[test]
fn non_numeric_arg_matches_interpreter() {
    let src = "\n[函数]算(参数1,参数2)\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$算 3 4$\n<循环\na:$算 abc 1$\n%a%";
    let jitted = run_main(src);
    let plain = run_main("\n[函数]算(参数1,参数2)\nr:[%参数1%*2+%参数2%-1]\n%r%\n\n[f]main\na:$算 abc 1$\n%a%");
    assert_eq!(jitted, plain);
}

/// 累加循环直接把纯数值函数内联进原生循环；函数内隐式变量按局部语义不外泄。
#[test]
fn accumulating_call_loop_is_fused() {
    let src = "\n[函数]加(参数1)\nr:[%参数1%+2]\n%r%\n\n[f]main\na:0\n循环>i=1000\na:$加 %a%$\n<循环\n%a%|%r%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "2000|%r%");
    assert!(compiled > 0, "内联调用循环应被编译");
}

/// 内联循环的溢出同样整体回退（BigInt 语义）；函数内局部变量不外泄。
#[test]
fn fused_call_loop_overflow_falls_back() {
    let src = "\n[函数]翻倍(参数1)\nr:[%参数1%*2]\n%r%\n\n[f]main\na:1\n循环>i=300\na:$翻倍 %a%$\n<循环\n%a%|%r%";
    let expect = num_bigint::BigInt::from(2i64).pow(300).to_string();
    assert_eq!(run_main(src), format!("{expect}|%r%"));
}

/// 实参不是累加变量时不做内联，按解释语义执行。
#[test]
fn call_loop_with_other_arg_is_not_fused() {
    assert_eq!(
        run_main("\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\nx:5\nb:0\n循环>i=300\nb:$加 %x%$\n<循环\n%b%|%x%"),
        "6|5"
    );
}

/// 整数自增循环：结果与循环变量均正确写回。
#[test]
fn int_loop_is_jitted_and_writes_back() {
    let src = "\n[f]main\na:0\n循环>i=1000000\na+:1\n<循环\n%a%|%i%";
    let (out, compiled) = run_dic(src);
    assert_eq!(out, "1000000|1000000");
    assert!(compiled > 0, "整数循环应被编译为原生代码");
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
    // 大轮数走原生乘循环（乘 1 不会溢出）。
    let (out, compiled) = run_dic("\n[f]main\na:1\n循环>i=5000\na*:1\n<循环\n%a%");
    assert_eq!(out, "1");
    assert!(compiled > 0);
}

/// 表达式循环 `a:[%a%+1]`。
#[test]
fn expr_loop_is_jitted() {
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环>i=1000000\na:[%a%+1]\n<循环\n%a%");
    assert_eq!(out, "1000000");
    assert!(compiled > 0);
}

/// 表达式循环溢出：整体回退解释器，得到 BigInt 结果。
#[test]
fn expr_loop_overflow_falls_back() {
    let expect = num_bigint::BigInt::from(2i64).pow(5000).to_string();
    assert_eq!(
        run_main("\n[f]main\na:1\n循环>i=5000\na:[%a%*2]\n<循环\n%a%"),
        expect
    );
}

/// 不引用自身目标的表达式循环仍按解释语义执行（JIT 不接管）。
#[test]
fn expr_loop_with_other_vars_is_not_jitted() {
    let (out, compiled) = run_dic("\n[f]main\nb:3\n循环>i=100\na:[%b%+1]\n<循环\n%a%|%b%");
    assert_eq!(out, "4|3");
    assert_eq!(compiled, 0);
}

// ===================== 阈值 / 配额 / 版本 =====================

/// 低于回本点的调用 / 循环不触发编译；达到阈值才编译。
#[test]
fn below_threshold_does_not_compile() {
    // 整数循环：4095 轮不编译，4096 轮编译。
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环>i=4095\na+:1\n<循环\n%a%");
    assert_eq!(out, "4095");
    assert_eq!(compiled, 0, "4095 轮低于循环阈值，不应编译");
    let (out, compiled) = run_dic("\n[f]main\na:0\n循环>i=4096\na+:1\n<循环\n%a%");
    assert_eq!(out, "4096");
    assert!(compiled > 0, "达到循环阈值应编译");

    // 函数：255 次调用不编译，256 次编译。
    let body = "\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=";
    let tail = "\na:$加 %i%$\n<循环\n%a%";
    let (out, compiled) = run_dic(&format!("{body}255{tail}"));
    assert_eq!(out, "256");
    assert_eq!(compiled, 0, "255 次调用低于函数阈值，不应编译");
    let (out, compiled) = run_dic(&format!("{body}256{tail}"));
    assert_eq!(out, "257");
    assert!(compiled > 0, "达到函数调用阈值应编译");

    // 内联调用循环：255 轮不编译，256 轮编译。
    let body = "\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=";
    let tail = "\na:$加 %a%$\n<循环\n%a%";
    let (out, compiled) = run_dic(&format!("{body}255{tail}"));
    assert_eq!(out, "255");
    assert_eq!(compiled, 0, "255 轮内联调用循环不应编译");
    let (out, compiled) = run_dic(&format!("{body}256{tail}"));
    assert_eq!(out, "256");
    assert!(compiled > 0, "达到内联调用循环阈值应编译");
}

/// 单个词库配额用尽只禁用该词库，其他词库仍可编译。
///
/// 用 `quota + 44` 个热点函数模拟「一个词库塞入远超配额的热点函数」：
/// 实际 5000 个函数时，本词库最多只编译 `max_per_dic` 个，进程级上限因此不会被单个词库耗尽。
#[test]
fn per_dic_quota_disables_only_that_dictionary() {
    let quota = jit::stats().max_per_dic;
    let n = quota + 44;
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!("\n[函数]f{i}(参数1)\nr:[%参数1%+1]\n%r%\n"));
    }
    src.push_str("\n[f]main\na:0\n");
    for i in 0..n {
        src.push_str(&format!("循环>j=300\na:$f{i} 1$\n<循环\n"));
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

    // 新词库不受上一个词库配额影响。
    let (out, compiled) = run_dic("\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$加 %i%$\n<循环\n%a%");
    assert_eq!(out, "301");
    assert!(compiled > 0, "新词库仍应能编译");
}

/// 运行期注册同名内置函数：已编译的原生代码必须失效，行为与解释器一致。
#[test]
fn runtime_builtin_registration_invalidates_jit() {
    let name = "__jit_版本测试";
    let src = format!(
        "\n[函数]{name}(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:${name} %i%$\n<循环\n%a%"
    );
    let dic = NebulaDic::from_text("jit_version.n", &src);
    assert_eq!(dic_run(&dic, "main"), "301");
    assert!(dic.jit_compiled() > 0, "首次应已编译");

    // 模拟插件运行期注册内置函数：解释器此时会报「禁止覆盖系统内置函数」。
    funcs::register(name, 1, false, |_d: &mut nebula_engine::inputs::DicInputs| {
        Ok(nebula_engine::value::Value::Str(String::new()))
    });
    let out = dic_run(&dic, "main");
    funcs::unregister(name);
    assert!(
        out.contains("禁止覆盖系统内置函数"),
        "已编译代码应失效并回退解释器，实际输出：{out}"
    );
    // 注销后再执行（代次再次变化）仍与解释器一致。
    assert_eq!(dic_run(&dic, "main"), "301");
}

/// 运行期 `merge_funcs` 后结果与解释执行一致。
#[test]
fn merge_funcs_matches_interpreter() {
    let src = "\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$加 %i%$\n<循环\n%a%";
    let mut dic = NebulaDic::from_text("jit_merge.n", src);
    assert_eq!(dic_run(&dic, "main"), "301");
    assert!(dic.jit_compiled() > 0);

    let mut other = BuildDic::new("加");
    other.param_rule = "1".to_string();
    other.text = vec!["r:[%参数1%+2]".to_string(), "%r%".to_string()];
    Arc::get_mut(&mut dic.data)
        .expect("词库数据未被共享")
        .merge_funcs(&[Arc::new(other)]);
    // 合并只是追加（同名保留先登记者），结果与未合并时一致。
    assert_eq!(dic_run(&dic, "main"), "301");
}

/// 沙箱模式不生成原生代码，语义不变。
#[test]
fn sandbox_disables_jit() {
    let mut dic = NebulaDic::from_text("jit_sandbox.n", "\n[f]main\na:0\n循环>i=5000\na+:1\n<循环\n%a%");
    Arc::get_mut(&mut dic.data).expect("词库数据未被共享").sandbox = true;
    assert_eq!(dic_run(&dic, "main"), "5000");
    assert_eq!(dic.jit_compiled(), 0, "沙箱模式禁止 JIT");
}

/// `->` 出参函数不接管（结果与解释执行一致）。
#[test]
fn out_param_function_falls_back() {
    let out = run_main(
        "\n[函数]加(参数1)->结果\n结果:[%参数1%+1]\n%结果%\n\n[f]main\na:0\n循环>i=5000\na:$加 %a%$\n<循环\n%a%|%结果%",
    );
    assert_eq!(out, "5000|5000");
}

/// `i64::MIN` 与常量溢出：原生代码溢出检测回退解释器，结果一致。
#[test]
fn min_int_and_constant_overflow() {
    // 取反 i64::MIN 溢出 → 回退解释器（BigInt）。
    let src = "\n[函数]反(参数1)\nr:[-%参数1%]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$反 1$\n<循环\na:$反 -9223372036854775808$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");

    // 常量相加溢出。
    let src = "\n[函数]同(参数1)\nr:[%参数1%+9223372036854775807]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$同 0$\n<循环\na:$同 1$\n%a%";
    assert_eq!(run_main(src), "9223372036854775808");
}

/// 循环次数为 0 / 负数 / 非数值时不编译且语义不变。
///
/// 这些边界直接沿用解释器既有语义（`count` 为 0 / 负数不执行循环体；
/// 非数值按 0 计算时执行一次），JIT 只在 `count` 达到阈值时接管，不得改变结果。
#[test]
fn zero_negative_and_non_numeric_loop_counts() {
    let (out, compiled) = run_dic("\n[f]main\na:7\n循环>i=0\na+:1\n<循环\n%a%");
    assert_eq!(out, "7");
    assert_eq!(compiled, 0);

    let (out, compiled) = run_dic("\n[f]main\na:7\n循环>i=-5\na+:1\n<循环\n%a%");
    assert_eq!(out, "7");
    assert_eq!(compiled, 0);

    let (out, _) = run_dic("\n[f]main\na:7\n循环>i=abc\na+:1\n<循环\n%a%");
    assert_eq!(out, "8");
}

/// 8 线程同时触发编译：全部完成且结果正确（全局编译锁不造成饥饿）。
#[test]
fn concurrent_compiles_do_not_starve() {
    let handles: Vec<_> = (0..8)
        .map(|i| {
            std::thread::spawn(move || {
                let src = "\n[f]main\na:0\n循环>i=20000\na+:1\n<循环\n%a%";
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
    let src = "\n[函数]加(参数1)\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环>i=300\na:$加 %i%$\n<循环\n%a%";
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
        src.push_str(&format!("\n[函数]f{i}(参数1)\nr:[%参数1%+1]\n%r%\n"));
    }
    src.push_str("\n[f]main\na:0\n");
    for i in 0..200 {
        src.push_str(&format!("循环>j=300\na:$f{i} 1$\n<循环\n"));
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
        format!("({}{}{})", expr(rng, depth - 1), op, expr(rng, depth - 1))
    }

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut jitted = 0;
    for _ in 0..64 {
        let e = expr(&mut rng, 3);
        let a = rng.pick(201) as i64 - 100;
        let b = rng.pick(201) as i64 - 100;
        let c = rng.pick(201) as i64 - 100;
        let hot = format!(
            "\n[函数]f(参数1,参数2,参数3)\nr:[{e}]\n%r%\n\n[f]main\nr:0\n循环>i=300\nr:$f {a} {b} {c}$\n<循环\n%r%"
        );
        let cold = format!(
            "\n[函数]f(参数1,参数2,参数3)\nr:[{e}]\n%r%\n\n[f]main\nr:$f {a} {b} {c}$\n%r%"
        );
        let (hot_out, compiled) = run_dic(&hot);
        assert_eq!(hot_out, run_main(&cold), "表达式 {e} 的 JIT / 解释结果不一致");
        if compiled > 0 {
            jitted += 1;
        }
    }
    assert!(jitted > 0, "随机样本中应至少有一个走原生代码");
}
