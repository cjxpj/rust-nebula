use nebula::lang::ast::parse_body;
use nebula::lang::compile::{compile, Instr, Op};
use nebula::{dic_run, NebulaDic};

fn compile_body(lines: &[&str]) -> Vec<Instr> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let nums: Vec<i64> = (1..=owned.len() as i64).collect();
    let (lines, _, _) = nebula::lang::syntax::normalize_indent_if(&owned, &nums, 1);
    compile(&parse_body(&lines, &nums))
}

#[test]
fn leaf_loop_body_is_fused() {
    let instrs = compile_body(&["循环:i=1000000", "n+:%i%", ""]);
    assert!(
        instrs.iter().any(|i| i.op == Op::LoopFast),
        "叶子循环体应融合为 OpLoopFast"
    );
}

#[test]
fn nested_block_loop_body_is_not_fused() {
    let instrs = compile_body(&["循环:i=3", "    如果:%i%>1", "        x:%i%", ""]);
    assert!(
        !instrs.iter().any(|i| i.op == Op::LoopFast),
        "含嵌套块的循环体不应融合"
    );
}

#[test]
fn break_loop_body_is_not_fused() {
    let instrs = compile_body(&["循环:i=3", "    n+:%i%", "    >中断", ""]);
    assert!(
        !instrs.iter().any(|i| i.op == Op::LoopFast),
        "含循环控制的循环体不应融合"
    );
}

/// 单条整数自增的融合循环：结果与普通循环一致；循环变量按 `let` 语义留在循环
/// 作用域内，循环外读不到。
#[test]
fn fast_int_loop_keeps_accumulator_value() {
    let src = "\n[f]main\na:0\n循环:i=1000\n    a+:1\n结束\n%a%|%i%";
    let d = NebulaDic::from_text("fast_loop.n", src);
    assert_eq!(dic_run(&d, "main"), "1000|%i%");
}

/// 循环体内读取循环变量时，每轮仍必须写回（%i% 输出正确）。
#[test]
fn fast_loop_with_live_counter_outputs_each_iteration() {
    let src = "\n[f]main\n循环:i=3\n    v%i%\n结束";
    let d = NebulaDic::from_text("live_loop.n", src);
    assert_eq!(dic_run(&d, "main"), "v0v1v2");
}

/// 非整数右操作数 / 插值赋值不能走快路径，但语义必须保持。
#[test]
fn interpolation_assignment_loop_semantics() {
    let src = "\n[f]main\na:0\n循环:i=3\n    a:[%a%+1]\n结束\n%a%";
    let d = NebulaDic::from_text("interp_loop.n", src);
    assert_eq!(dic_run(&d, "main"), "3");
}

fn run_main(src: &str) -> String {
    let d = NebulaDic::from_text("expr.n", src);
    dic_run(&d, "main")
}

/// 表达式赋值快路径：四则 / 乘方 / 位移 / 浮点 / 欧几里得除法。
#[test]
fn expr_assignment_arithmetic_semantics() {
    assert_eq!(run_main("\n[f]main\na:[2^10]\n%a%"), "1024");
    assert_eq!(run_main("\n[f]main\na:[1<<4]\n%a%"), "16");
    assert_eq!(run_main("\n[f]main\na:[7/2]\n%a%"), "3.5");
    assert_eq!(run_main("\n[f]main\na:[-7/2]\n%a%"), "-3.5");
    assert_eq!(run_main("\n[f]main\na:[1/2.0]\n%a%"), "0.5");
}

/// 溢出时必须回退 BigInt 路径，结果与 [算术] 一致。
#[test]
fn expr_assignment_overflow_falls_back() {
    assert_eq!(
        run_main("\n[f]main\na:[9223372036854775807+1]\n%a%"),
        "9223372036854775808"
    );
}

/// 非数值变量必须回退原路径，保持既有文本语义。
#[test]
fn expr_assignment_non_numeric_falls_back() {
    assert_eq!(run_main("\n[f]main\na:abc\nb:[%a%+1]\n%b%"), "[abc+1]");
}

/// 普通字面量赋值快路径。
#[test]
fn plain_literal_assignment_semantics() {
    assert_eq!(run_main("\n[f]main\na:你好\n%a%"), "你好");
    assert_eq!(run_main("\n[f]main\na:1\n%a%"), "1");
    assert_eq!(run_main("\n[f]main\na:\n%a%"), "");
}

/// 字面量反向范围只按升序执行：循环体不执行，并报 NEB0041 错误。
#[test]
fn reversed_literal_range_is_empty_and_reported() {
    let src = "\n[f]main\n循环:i=5~1\n    不该出现\n结束\n";
    let d = NebulaDic::from_text("range.n", src);
    assert_eq!(dic_run(&d, "main"), "");
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.code == "NEB0041" && w.level == "error"),
        "应报 NEB0041 错误: {:?}",
        d.data.warnings
    );
}

/// 升序范围与含变量的动态范围都不应误报 NEB0041；范围含起点、不含终点。
#[test]
fn normal_ranges_are_not_reported() {
    let asc = NebulaDic::from_text("range_asc.n", "\n[f]main\n循环:i=1~3\n    %i%\n结束\n");
    assert_eq!(dic_run(&asc, "main"), "12");
    assert!(!asc.data.warnings.iter().any(|w| w.code == "NEB0041"));

    let dyn_src = NebulaDic::from_text("range_dyn.n", "\n[f]main\nn:1\n循环:i=5~%n%\n    不该出现\n结束\n");
    assert_eq!(dic_run(&dyn_src, "main"), "");
    assert!(!dyn_src.data.warnings.iter().any(|w| w.code == "NEB0041"));
}

/// 字面量次数为 0 时循环体不执行，并给出 NEB0046 警告（模板默认就是 0）。
#[test]
fn zero_literal_count_is_empty_and_warned() {
    for src in [
        "\n[f]main\n循环:i=0\n    不该出现\n结束\n",
        "\n[f]main\n循环:0\n    不该出现\n结束\n",
        "\n[f]main\nvar 循环:i=0\n    不该出现\n结束\n",
    ] {
        let d = NebulaDic::from_text("loop_zero.n", src);
        assert_eq!(dic_run(&d, "main"), "");
        assert!(
            d.data.warnings.iter().any(|w| w.code == "NEB0046"),
            "应报 NEB0046: {:?}",
            d.data.warnings
        );
    }
}

/// 正常次数、范围循环或动态次数都不应误报 NEB0046。
#[test]
fn normal_counts_are_not_warned() {
    let count = NebulaDic::from_text("loop_count.n", "\n[f]main\n循环:i=2\n    %i%\n结束\n");
    assert_eq!(dic_run(&count, "main"), "01");
    assert!(!count.data.warnings.iter().any(|w| w.code == "NEB0046"));

    let range = NebulaDic::from_text("loop_range.n", "\n[f]main\n循环:i=0~2\n    %i%\n结束\n");
    assert_eq!(dic_run(&range, "main"), "01");
    assert!(!range.data.warnings.iter().any(|w| w.code == "NEB0046"));

    let dyn_src =
        NebulaDic::from_text("loop_dyn.n", "\n[f]main\nn:0\n循环:i=%n%\n    不该出现\n结束\n");
    assert_eq!(dic_run(&dyn_src, "main"), "");
    assert!(!dyn_src.data.warnings.iter().any(|w| w.code == "NEB0046"));
}

/// 范围循环缺一端（`0~` / `~5`）时报 NEB0091 错误，且运行时不会按兜底值多跑一轮。
#[test]
fn missing_range_bound_is_reported_and_empty() {
    for src in [
        "\n[f]main\n循环:i=0~\n    不该出现\n结束\n",
        "\n[f]main\n循环:i=~5\n    不该出现\n结束\n",
        "\n[f]main\nlet 循环:i=0~\n    不该出现\n结束\n",
    ] {
        let d = NebulaDic::from_text("loop_missing.n", src);
        assert_eq!(dic_run(&d, "main"), "", "缺边界时循环体不应执行：{src}");
        assert!(
            d.data
                .warnings
                .iter()
                .any(|w| w.code == "NEB0091" && w.level == "error"),
            "应报 NEB0091 错误: {:?}",
            d.data.warnings
        );
    }
}

/// 两端齐全的范围循环（含从 0 开始）不应误报 NEB0091；范围含起点、不含终点。
#[test]
fn complete_range_is_not_reported() {
    let src = "\n[f]main\n循环:i=0~2\n    %i%\n结束\n";
    let d = NebulaDic::from_text("loop_complete.n", src);
    assert_eq!(dic_run(&d, "main"), "01");
    assert!(!d.data.warnings.iter().any(|w| w.code == "NEB0091"));

    let dyn_src = NebulaDic::from_text(
        "loop_complete_dyn.n",
        "\n[f]main\nn:2\n循环:i=0~%n%\n    %i%\n结束\n",
    );
    assert_eq!(dic_run(&dyn_src, "main"), "01");
    assert!(!dyn_src.data.warnings.iter().any(|w| w.code == "NEB0091"));
}

/// 范围写法与次数写法等价：`0~n` 与 `i=n` 产出同一序列（含动态终点）。
#[test]
fn range_equals_count_semantics() {
    for (range_src, count_src, expect) in [
        (
            "\n[f]main\n循环:i=0~3\n    %i%\n结束\n",
            "\n[f]main\n循环:i=3\n    %i%\n结束\n",
            "012",
        ),
        (
            "\n[f]main\nn:4\n循环:i=0~%n%\n    %i%\n结束\n",
            "\n[f]main\nn:4\n循环:i=%n%\n    %i%\n结束\n",
            "0123",
        ),
    ] {
        let range = NebulaDic::from_text("range_eq.n", range_src);
        let count = NebulaDic::from_text("count_eq.n", count_src);
        assert_eq!(dic_run(&range, "main"), expect, "范围写法：{range_src}");
        assert_eq!(dic_run(&count, "main"), expect, "次数写法：{count_src}");
    }
}
