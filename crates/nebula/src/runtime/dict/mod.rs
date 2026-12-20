//! 词库加载与执行：运行器、引入解析、编译缓存、启动词库入口与库索引。

pub mod compile_cache;
pub mod compiled;
pub mod dic_paths;
pub mod tx;
pub mod imports;
#[cfg(not(target_arch = "wasm32"))]
pub mod lib_boot;
pub mod pkg_index;
pub mod runner;
#[cfg(not(target_arch = "wasm32"))]
pub mod startup;
