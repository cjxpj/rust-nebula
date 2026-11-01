//! 启动器配置：编辑后重新编译生效，不再读取同名环境变量。
//!
//! 每个常量上方的文档注释说明用途。

/// 管理面板口令；None 表示未设置，此时面板只允许本机回环访问。
pub const PANEL_PASSWORD: Option<&str> = None;
/// 默认缓存/数据根目录；None 表示可执行文件同目录下的 Nebula。
pub const CACHE_ROOT: Option<&str> = None;
