//! 基础设施原语（叶子层）：错误、路径、配置解析、纯文本/编码、取消、正则安全、内存统计与文件原语。
//! 禁止依赖其他业务区域。

pub mod cancel;
pub mod config;
pub mod error;
pub mod fs;
pub mod memtrack;
pub mod paths;
pub mod regex_util;
pub mod util;
