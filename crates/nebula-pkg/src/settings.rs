//! 包管理器默认路径：编辑后重新编译生效，不再读取同名环境变量。

/// GitHub 国内镜像前缀（按顺序尝试）；GitHub 下载默认先走镜像，全部失败才回退官方地址。
/// 每项写成 `https://<镜像域名>/`，实际请求为 `<镜像>/<原 GitHub 地址>`；空数组表示只用官方地址。
pub const GITHUB_MIRRORS: &[&str] = &["https://ghfast.top/", "https://gh-proxy.com/"];

/// 全局库根（pkg 目录）；None 表示按 --program、可执行文件目录、当前目录依次探测。
pub const PKG_ROOT: Option<&str> = None;
/// 程序目录；None 表示从当前可执行文件位置推断 pkg 根。
pub const PROGRAM_DIR: Option<&str> = None;
/// 安装审计文件路径；None 表示不写审计（默认），建议写绝对路径，相对路径按当前工作目录解析。
pub const AUDIT_FILE: Option<&str> = None;
/// 安装审计的操作者名；空串回退 np。
pub const AUDIT_ACTOR: &str = "np";
/// 安装审计单文件上限字节数（默认 10 MiB，限制在 1 字节到 1 GiB）。
pub const AUDIT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 安装审计保留的归档数量（默认 5，限制在 1 到 100）。
pub const AUDIT_MAX_FILES: usize = 5;
