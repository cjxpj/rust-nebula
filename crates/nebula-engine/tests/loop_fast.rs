//! `OpLoopFast` 融合回归：循环体仅由叶子指令组成时应融合为 `Op::LoopFast`
//! 含嵌套块/循环控制时不融合。

use nebula_engine::ast::parse_body;
use nebula_engine::compile::{compile, Instr, Op};

fn compile_body(lines: &[&str]) -> Vec<Instr> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let nums: Vec<i64> = (1..=owned.len() as i64).collect();
    compile(&parse_body(&owned, &nums))
}

#[test]
fn leaf_loop_body_is_fused() {
    let instrs = compile_body(&["循环>i=1000000", "n+:%i%", "<循环"]);
    assert!(
        instrs.iter().any(|i| i.op == Op::LoopFast),
        "叶子循环体应融合为 OpLoopFast"
    );
}

#[test]
fn nested_block_loop_body_is_not_fused() {
    let instrs = compile_body(&["循环>i=3", "如果>%i%>1", "x:%i%", "<如果", "<循环"]);
    assert!(
        !instrs.iter().any(|i| i.op == Op::LoopFast),
        "含嵌套块的循环体不应融合"
    );
}

#[test]
fn break_loop_body_is_not_fused() {
    let instrs = compile_body(&["循环>i=3", "n+:%i%", ">中断", "<循环"]);
    assert!(
        !instrs.iter().any(|i| i.op == Op::LoopFast),
        "含循环控制的循环体不应融合"
    );
}
