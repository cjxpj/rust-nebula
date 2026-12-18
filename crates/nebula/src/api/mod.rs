//! 对外入口：C ABI SDK、C ABI 公共辅助、Fuzz 与单元测试辅助。

#[cfg(not(target_arch = "wasm32"))]
pub mod ffi;
#[cfg(feature = "fuzz-support")]
#[doc(hidden)]
pub mod fuzz_support;
#[cfg(not(target_arch = "wasm32"))]
pub mod sdk;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod test_support;
