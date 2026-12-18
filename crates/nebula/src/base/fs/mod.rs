//! 文件系统原语：原子写入、文件锁与临时目录。

pub mod atomic_fs;
#[cfg(not(target_arch = "wasm32"))]
pub mod filelock;
#[cfg(not(target_arch = "wasm32"))]
pub mod tempdir;
