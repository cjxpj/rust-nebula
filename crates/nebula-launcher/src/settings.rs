//! 启动器配置：编辑后重新编译生效，不再读取同名环境变量。

/// 默认数据根目录；None 表示可执行文件同目录（`pkg/`、`Nebula/` 等直接平铺）。
pub const DATA_ROOT: Option<&str> = None;
