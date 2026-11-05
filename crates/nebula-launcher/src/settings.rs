//! 启动器配置：编辑后重新编译生效，不再读取同名环境变量。

/// 默认缓存/数据根目录；None 表示可执行文件同目录下的 Nebula。
pub const CACHE_ROOT: Option<&str> = None;
