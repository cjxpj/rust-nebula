//! 运行时核心：值/模型内核、执行器、词库加载、渲染模板、调度状态与内置函数注册表。

pub mod core;
pub mod dict;
pub mod exec;
pub mod num;
pub mod registry;
pub mod render;
pub mod state;
