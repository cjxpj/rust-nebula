//! 包管理器默认路径：编辑后重新编译生效，不再读取同名环境变量。
//!
//! 每个常量上方的文档注释说明用途。

/// 全局库根（pkg 目录）；None 表示按 --program、可执行文件目录、当前目录依次探测。
pub const PKG_ROOT: Option<&str> = None;
/// 程序目录；None 表示从当前可执行文件位置推断 pkg 根。
pub const PROGRAM_DIR: Option<&str> = None;
