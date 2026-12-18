//! 运行时核心：值/模型内核、执行器、词库加载、渲染模板、调度状态与内置函数注册表。

pub mod core;
pub mod dict;
pub mod exec;
pub mod num;
pub mod registry;
pub mod render;
pub mod state;

// 兼容旧分类入口 `nebula::runtime::<模块>`。
pub use crate::base::{cancel, memtrack, regex_util, util};
pub use crate::builtins as funcs;
pub use crate::lang::cond;
pub use crate::runtime::core::{inputs, value};
pub use crate::runtime::dict::{imports, runner};
pub use crate::runtime::exec::{interp, vm};
pub use crate::runtime::num::count;
pub use crate::runtime::render::{output_segments, template};
pub use crate::runtime::state::{channel, pool, shared_state, task};
#[cfg(not(target_arch = "wasm32"))]
pub use crate::{
    base::fs::{atomic_fs, filelock},
    runtime::dict::startup,
    runtime::state::{broadcast, runtime_bus},
};
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub use crate::runtime::exec::jit;
