use nebula_engine::ast::parse_body;
use nebula_engine::compile::{compile, Instr, Op};
use nebula_engine::{dic_run, NebulaDic};

fn compile_body(lines: &[&str]) -> Vec<Instr> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let nums: Vec<i64> = (1..=owned.len() as i64).collect();
    let (lines, _, _) = nebula_engine::syntax::normalize_indent_if(&owned, &nums, 1);
    compile(&parse_body(&lines, &nums))
}

#[test]
fn leaf_loop_body_is_fused() {
    let instrs = compile_body(&["循环 i=1000000:", "n+:%i%", ""]);
    assert!(
        instrs.iter().any(|i| i.op == Op::LoopFast),
        "叶子循环体应融合为 OpLoopFast"
    );
}

#[test]
fn nested_block_loop_body_is_not_fused() {
    let instrs = compile_body(&["循环 i=3:", "    如果:%i%>1:", "        x:%i%", ""]);
    assert!(
        !instrs.iter().any(|i| i.op == Op::LoopFast),
        "含嵌套块的循环体不应融合"
    );
}

#[test]
fn break_loop_body_is_not_fused() {
    let instrs = compile_body(&["循环 i=3:", "    n+:%i%", "    >中断", ""]);
    assert!(
        !instrs.iter().any(|i| i.op == Op::LoopFast),
        "含循环控制的循环体不应融合"
    );
}

/// 单条整数自增的融合循环：结果与循环变量终值必须与普通循环一致。
#[test]
fn fast_int_loop_keeps_values_visible() {
    let src = "\n[f]main\na:0\n循环 i=1000:\n    a+:1\n%a%|%i%";
    let d = NebulaDic::from_text("fast_loop.n", src);
    assert_eq!(dic_run(&d, "main"), "1000|1000");
}

/// 循环体内读取循环变量时，每轮仍必须写回（%i% 输出正确）。
#[test]
fn fast_loop_with_live_counter_outputs_each_iteration() {
    let src = "\n[f]main\n循环 i=3:\n    v%i%";
    let d = NebulaDic::from_text("live_loop.n", src);
    assert_eq!(dic_run(&d, "main"), "v1v2v3");
}

/// 非整数右操作数 / 插值赋值不能走快路径，但语义必须保持。
#[test]
fn interpolation_assignment_loop_semantics() {
    let src = "\n[f]main\na:0\n循环 i=3:\n    a:[%a%+1]\n%a%";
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
    assert_eq!(run_main("\n[f]main\na:[7/2]\n%a%"), "3");
    assert_eq!(run_main("\n[f]main\na:[-7/2]\n%a%"), "-4");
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
    assert_eq!(
        run_main("\n[f]main\na:abc\nb:[%a%+1]\n%b%"),
        "abc+1"
    );
}

/// 普通字面量赋值快路径。
#[test]
fn plain_literal_assignment_semantics() {
    assert_eq!(run_main("\n[f]main\na:你好\n%a%"), "你好");
    assert_eq!(run_main("\n[f]main\na:1\n%a%"), "1");
    assert_eq!(run_main("\n[f]main\na:\n%a%"), "");
}
