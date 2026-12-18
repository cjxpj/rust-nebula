//! AST → 字节码编译：指令模型、编译器驱动与各类语句 / 块的分模块实现。

mod block;
mod ctx;
mod driver;
mod flow;
mod instr;
mod loops;
mod match_block;
mod stmt;

pub use driver::{compile, compile_with};
pub use instr::{decode_instrs, encode_instrs, Instr, Op};
pub(crate) use match_block::MATCH_CASE_SEP;
