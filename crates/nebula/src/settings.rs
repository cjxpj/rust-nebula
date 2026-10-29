//! 宿主配置：所有进程级安全与资源上限都在这里集中声明。
//!
//! 这是唯一的配置入口：修改本文件后重新编译即可生效，引擎不再读取同名环境变量。
//! 每个常量上方的文档注释说明用途；运行时仍可用服务器对象方法、`$设置日志级别$`
//! 等显式 API 临时覆盖单个实例，但默认值全部来自这里。

// ---------------------------------------------------------------------------
// 执行配额
// ---------------------------------------------------------------------------

/// 单次顶层执行允许消耗的 VM 指令数；0 表示不限制。
pub const MAX_FUEL: u64 = 10_000_000;
/// 单次顶层执行允许的墙钟毫秒数；0 表示不限制。
pub const MAX_WALL_MS: u64 = 30_000;
/// 单次执行允许追加的输出字节数；0 表示不限制。
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// 用户函数、函数值与类方法的最大调用层级，超过后报可捕获的 NEB0055。
pub const MAX_CALL_DEPTH: usize = 64;

// ---------------------------------------------------------------------------
// 内存与输入上限
// ---------------------------------------------------------------------------

/// 单次分配（整读文件、JSON 解析、文本重复、数组创建）允许的最大字节数。
pub const MAX_ALLOCATION_BYTES: usize = 64 * 1024 * 1024;
/// HTTP 请求体默认上限；服务器对象方法可以按实例覆盖，但不会超过硬上限。
pub const HTTP_MAX_BODY_BYTES: usize = 1024 * 1024;
/// 单个来源 IP 默认同时连接数；0 表示不限制，硬上限为 4096。
pub const HTTP_MAX_CONNS_PER_IP: usize = 64;
/// 是否允许未认证的远端访问 `/metrics`；默认只允许回环地址。
pub const METRICS_PUBLIC: bool = false;
/// WebSocket 单条消息默认上限；硬上限为 16 MiB。
pub const WS_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// WebSocket 每个连接的发送队列默认字节上限；硬上限为 32 MiB。
pub const WS_MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// 一次正则替换默认允许的最大替换次数；上限 1_000_000。
pub const REGEX_MAX_REPLACEMENTS: usize = 10_000;

// ---------------------------------------------------------------------------
// 文件、临时目录与日志
// ---------------------------------------------------------------------------

/// 受管临时目录在进程启动清扫时保留的秒数；0 表示不自动清扫。
pub const TEMP_RETENTION_SECS: u64 = 24 * 60 * 60;
/// 启动时的日志级别：trace/debug/info/warn/error/off。
pub const LOG_LEVEL: &str = "info";
/// 启动时的日志格式：text 或 json（JSON Lines）。
pub const LOG_FORMAT: &str = "text";
/// 启动时是否同时写标准输出；false 时只写日志文件。
pub const LOG_STDOUT: bool = true;
/// 启动时写入的日志文件路径；None 表示只写标准输出。
pub const LOG_FILE: Option<&str> = None;
/// 单个日志文件的轮转上限字节数，硬上限 1 GiB。
pub const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 日志轮转保留的历史文件个数，硬上限 100。
pub const LOG_MAX_FILES: usize = 5;
/// REPL 历史文件的默认路径；None 表示使用应用私有目录下的 repl-history.txt。
pub const REPL_HISTORY: Option<&str> = None;
/// ZIP 解压允许的最大条目数，硬上限 1,000,000。
pub const ZIP_MAX_ENTRIES: usize = 100_000;
/// ZIP 单个条目解压后的最大字节数，硬上限 8 GiB。
pub const ZIP_MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// ZIP 一次解压所有条目累计的最大字节数，硬上限 16 GiB。
pub const ZIP_MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// 配置校验
// ---------------------------------------------------------------------------

/// 启动时校验 config.yaml 的 schema 文件；None 表示使用配置目录下的 config.schema.json。
pub const CONFIG_SCHEMA: Option<&str> = None;
/// 启动配置校验失败时是否中止启动；false 只记录警告。
pub const CONFIG_STRICT: bool = false;

// ---------------------------------------------------------------------------
// 审计日志
// ---------------------------------------------------------------------------

/// 审计日志文件路径；None 表示审计默认关闭。
pub const AUDIT_FILE: Option<&str> = None;
/// 审计记录的默认操作者名称。
pub const AUDIT_ACTOR: &str = "engine";
/// 单个审计文件轮转上限字节数，硬上限 1 GiB。
pub const AUDIT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 审计轮转保留的历史文件个数，硬上限 100。
pub const AUDIT_MAX_FILES: usize = 5;

// ---------------------------------------------------------------------------
// 会话、CSRF 与安全开关
// ---------------------------------------------------------------------------

/// 会话 Cookie 的 HMAC 密钥，至少 32 个字符；None 表示每次启动随机生成。
pub const SESSION_KEY: Option<&str> = None;
/// 只用于验证旧会话的上一把密钥，便于平滑轮换；None 表示不保留旧密钥。
pub const SESSION_KEY_OLD: Option<&str> = None;
/// 是否全局关闭 CSRF 双提交校验；只应在测试或已有其他防护时设为 true。
pub const DISABLE_CSRF: bool = false;
/// 是否允许 HTTP 客户端在未显式启用时自动跟随 3xx 跳转；默认 false。
pub const HTTP_FOLLOW_REDIRECTS: bool = false;
/// 是否自动加载库私有目录中的原生扩展；默认 false，属于供应链信任边界。
pub const ALLOW_EXTENSIONS: bool = false;
/// 是否允许完全没有 `.sig` 旁签的原生扩展；只用于本地开发。
pub const EXT_ALLOW_UNSIGNED: bool = false;
/// 自定义可信扩展公钥文件；None 表示从库目录向上查找 trusted-keys.json。
pub const EXT_TRUST_FILE: Option<&str> = None;
/// 执行器内是否允许调用被 BLOCKED 的高危内置函数；默认 false。
pub const ALLOW_EXECUTOR_CAPS: bool = false;
/// 沙箱启用时是否允许启动外部进程；默认 false。
pub const ALLOW_PROCESS_EXEC: bool = false;
/// 是否允许 MySQL 使用 disabled TLS 模式（明文连接）；默认 false。
pub const MYSQL_ALLOW_PLAINTEXT: bool = false;
/// Engine 启动时额外放行的文件路径前缀；空列表表示只放行数据目录与 pkg 根。
pub const ALLOW_PATHS: &[&str] = &[];
/// Engine 启动时额外放行的网络主机；空列表表示只允许非内网地址。
pub const ALLOW_NET: &[&str] = &[];
/// 是否关闭 Engine 默认启用的进程级沙箱；生产环境不要设为 true。
pub const DISABLE_SANDBOX: bool = false;
