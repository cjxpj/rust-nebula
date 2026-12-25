//! 执行器：解释执行、VM 抽象、JIT 与延迟执行。

pub mod defer;
pub mod inline_cache;
pub mod interp;
pub mod mir;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub mod jit;
pub mod vm;
