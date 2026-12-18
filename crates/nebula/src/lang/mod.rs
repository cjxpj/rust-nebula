//! 语言前端：词法、语法、AST、模式匹配、类型、字节码/IR、编译、装饰器与诊断。

pub mod ast;
pub mod compile;
pub mod cond;
pub(crate) mod decorator;
pub mod diagnostic;
pub mod expr;
pub mod grammar;
pub mod ir;
pub mod lower;
pub mod parser;
pub mod pattern;
pub mod strict;
pub mod syntax;
pub mod types;

// 兼容旧分类入口 `nebula::lang::<模块>`。
pub use crate::base::{error, paths as layout};
pub use crate::runtime::core::{decimal, model};
pub use crate::runtime::dict::compile_cache;
