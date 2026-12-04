//! 包管理器默认路径：编辑后重新编译生效，不再读取同名环境变量。

/// GitHub 国内镜像前缀（按顺序尝试）；GitHub 下载默认先走镜像，全部失败才回退官方地址。
/// 每项写成 `https://<镜像域名>/`，实际请求为 `<镜像>/<原 GitHub 地址>`；空数组表示只用官方地址。
/// ghfast.top 已长期失联（能建连但不响应），默认只保留实测可用的镜像。
pub const GITHUB_MIRRORS: &[&str] = &["https://gh-proxy.com/", "https://ghproxy.net/"];

/// 全局库根（pkg 目录）；None 表示按 --program、可执行文件目录、当前目录依次探测。
pub const PKG_ROOT: Option<&str> = None;
/// 程序目录；None 表示从当前可执行文件位置推断 pkg 根。
pub const PROGRAM_DIR: Option<&str> = None;
