//! 预编译检测：解析期静态检查（NEB 诊断）、lint 规则、类型检查、文本修正与文档检查。

pub(crate) mod checks;
#[cfg(not(target_arch = "wasm32"))]
pub mod doccheck;
pub mod fix;
pub mod lint;
pub mod signatures;
pub mod typecheck;
