//! 宿主配置：所有进程级安全与资源上限都在这里集中声明。
//!
//! 常量只是初始默认值；策略项可存放在全局变量里（`$全局变量 名称 值$`），
//! 读取时全局变量优先，未设置才回退到这里的默认值。

/// 读取全局变量文本；未设置或空串返回 None。
fn raw_var(name: &str) -> Option<String> {
    let value = crate::runtime::core::value::get_global_var(name)?;
    let text = crate::runtime::core::value::convert::any_to_string(&value);
    (!text.trim().is_empty()).then_some(text)
}

fn truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "是" | "开启" | "on"
    )
}

/// 布尔设置：全局变量优先，未设置用 `default`。
pub fn bool_of(name: &str, default: bool) -> bool {
    raw_var(name).map(|v| truthy(&v)).unwrap_or(default)
}

/// 整数设置：全局变量优先，未设置或无法解析用 `default`。
pub fn int_of(name: &str, default: i64) -> i64 {
    raw_var(name)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

pub fn u64_of(name: &str, default: u64) -> u64 {
    int_of(name, default as i64).max(0) as u64
}

pub fn usize_of(name: &str, default: usize) -> usize {
    int_of(name, default as i64).max(0) as usize
}

pub fn u32_of(name: &str, default: u32) -> u32 {
    int_of(name, default as i64).clamp(0, u32::MAX as i64) as u32
}

/// 文本设置：全局变量为空时返回 `default`。
pub fn text_of(name: &str, default: Option<&str>) -> Option<String> {
    raw_var(name).or_else(|| default.map(str::to_string))
}

/// 列表设置：逗号 / 分号 / 换行分隔；全局变量为空时用 `default`。
pub fn list_of(name: &str, default: &[&str]) -> Vec<String> {
    match raw_var(name) {
        Some(raw) => raw
            .split([',', '，', ';', '；', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        None => default.iter().map(|s| (*s).to_string()).collect(),
    }
}

// ---------------------------------------------------------------------------
// 配置读取入口：每个 settings 常量都有同名全局变量可覆盖
// ---------------------------------------------------------------------------

macro_rules! getters_bool {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先，未设置回退常量默认值。")]
            pub fn $f() -> bool {
                bool_of(stringify!($c), $c)
            }
        )*
    };
}

macro_rules! getters_u64 {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先，未设置回退常量默认值。")]
            pub fn $f() -> u64 {
                u64_of(stringify!($c), $c)
            }
        )*
    };
}

macro_rules! getters_usize {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先，未设置回退常量默认值。")]
            pub fn $f() -> usize {
                usize_of(stringify!($c), $c)
            }
        )*
    };
}

macro_rules! getters_u32 {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先，未设置回退常量默认值。")]
            pub fn $f() -> u32 {
                u32_of(stringify!($c), $c)
            }
        )*
    };
}

macro_rules! getters_text {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先，未设置回退常量默认值。")]
            pub fn $f() -> String {
                text_of(stringify!($c), Some($c)).unwrap_or_default()
            }
        )*
    };
}

macro_rules! getters_text_opt {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先，未设置回退常量默认值。")]
            pub fn $f() -> Option<String> {
                text_of(stringify!($c), $c)
            }
        )*
    };
}

macro_rules! getters_list {
    ($($f:ident => $c:ident),* $(,)?) => {
        $(
            #[doc = concat!("读取 `", stringify!($c), "`：全局变量同名键优先（逗号 / 分号 / 换行分隔），未设置回退常量默认值。")]
            pub fn $f() -> Vec<String> {
                list_of(stringify!($c), $c)
            }
        )*
    };
}

getters_bool! {
    mem_track_allocs => MEM_TRACK_ALLOCS,
    http_gzip => HTTP_GZIP,
    ws_require_token_without_origin => WS_REQUIRE_TOKEN_WITHOUT_ORIGIN,
    http2_enabled => HTTP2_ENABLED,
    http2_prior_knowledge_any => HTTP2_PRIOR_KNOWLEDGE_ANY,
    metrics_public => METRICS_PUBLIC,
    log_stdout => LOG_STDOUT,
    config_strict => CONFIG_STRICT,
    disable_csrf => DISABLE_CSRF,
    allow_extensions => ALLOW_EXTENSIONS,
    ext_allow_unsigned => EXT_ALLOW_UNSIGNED,
    ext_host => EXT_HOST,
    executor_isolation => EXECUTOR_ISOLATION,
    disable_sandbox => DISABLE_SANDBOX,
    install_signal_handlers => INSTALL_SIGNAL_HANDLERS,
    trust_proxy => TRUST_PROXY,
    ws_deflate => WS_DEFLATE,
    tenant_auth_required => TENANT_AUTH_REQUIRED,
}

getters_u64! {
    max_fuel => MAX_FUEL,
    max_wall_ms => MAX_WALL_MS,
    pool_shutdown_grace_ms => POOL_SHUTDOWN_GRACE_MS,
    dap_eval_fuel => DAP_EVAL_FUEL,
    dap_eval_wall_ms => DAP_EVAL_WALL_MS,
    http_header_timeout_ms => HTTP_HEADER_TIMEOUT_MS,
    http_keepalive_idle_ms => HTTP_KEEPALIVE_IDLE_MS,
    startup_route_wait_ms => STARTUP_ROUTE_WAIT_MS,
    http2_body_timeout_ms => HTTP2_BODY_TIMEOUT_MS,
    http2_idle_timeout_ms => HTTP2_IDLE_TIMEOUT_MS,
    ws_idle_timeout_ms => WS_IDLE_TIMEOUT_MS,
    multipart_spool_max_bytes => MULTIPART_SPOOL_MAX_BYTES,
    dic_cache_mem_ttl_secs => DIC_CACHE_MEM_TTL_SECS,
    dic_cache_dep_check_secs => DIC_CACHE_DEP_CHECK_SECS,
    temp_retention_secs => TEMP_RETENTION_SECS,
    log_max_bytes => LOG_MAX_BYTES,
    zip_max_entry_bytes => ZIP_MAX_ENTRY_BYTES,
    zip_max_total_bytes => ZIP_MAX_TOTAL_BYTES,
    ext_host_timeout_ms => EXT_HOST_TIMEOUT_MS,
    executor_pool_idle_ms => EXECUTOR_POOL_IDLE_MS,
    executor_pool_acquire_ms => EXECUTOR_POOL_ACQUIRE_MS,
    shutdown_drain_ms => SHUTDOWN_DRAIN_MS,
    tenant_auth_token_max_bytes => TENANT_AUTH_TOKEN_MAX_BYTES,
    tenant_auth_window_secs => TENANT_AUTH_WINDOW_SECS,
    tenant_auth_lock_secs => TENANT_AUTH_LOCK_SECS,
    db_pool_idle_ms => DB_POOL_IDLE_MS,
    db_pool_acquire_ms => DB_POOL_ACQUIRE_MS,
}

getters_usize! {
    max_output_bytes => MAX_OUTPUT_BYTES,
    max_call_depth => MAX_CALL_DEPTH,
    max_async_threads => MAX_ASYNC_THREADS,
    pool_max_workers => POOL_MAX_WORKERS,
    pool_queue_capacity => POOL_QUEUE_CAPACITY,
    dap_eval_max_chars => DAP_EVAL_MAX_CHARS,
    dap_vars_max_per_level => DAP_VARS_MAX_PER_LEVEL,
    dap_vars_max_depth => DAP_VARS_MAX_DEPTH,
    max_allocation_bytes => MAX_ALLOCATION_BYTES,
    max_memory_bytes => MAX_MEMORY_BYTES,
    http_max_body_bytes => HTTP_MAX_BODY_BYTES,
    http_max_stream_body_bytes => HTTP_MAX_STREAM_BODY_BYTES,
    http_max_conns_per_ip => HTTP_MAX_CONNS_PER_IP,
    http_max_conns => HTTP_MAX_CONNS,
    http_max_half_open_per_ip => HTTP_MAX_HALF_OPEN_PER_IP,
    http_keepalive_max_requests => HTTP_KEEPALIVE_MAX_REQUESTS,
    http_gzip_min_bytes => HTTP_GZIP_MIN_BYTES,
    ws_max_message_bytes => WS_MAX_MESSAGE_BYTES,
    ws_max_queue_bytes => WS_MAX_QUEUE_BYTES,
    regex_max_replacements => REGEX_MAX_REPLACEMENTS,
    multipart_max_bytes => MULTIPART_MAX_BYTES,
    multipart_max_file_bytes => MULTIPART_MAX_FILE_BYTES,
    multipart_max_files => MULTIPART_MAX_FILES,
    multipart_max_field_bytes => MULTIPART_MAX_FIELD_BYTES,
    json_schema_max_bytes => JSON_SCHEMA_MAX_BYTES,
    json_schema_max_depth => JSON_SCHEMA_MAX_DEPTH,
    json_schema_max_nodes => JSON_SCHEMA_MAX_NODES,
    json_schema_max_issues => JSON_SCHEMA_MAX_ISSUES,
    dic_cache_mem_max_entries => DIC_CACHE_MEM_MAX_ENTRIES,
    dic_cache_mem_max_bytes => DIC_CACHE_MEM_MAX_BYTES,
    dic_cache_resident_max_entries => DIC_CACHE_RESIDENT_MAX_ENTRIES,
    dic_cache_resident_max_bytes => DIC_CACHE_RESIDENT_MAX_BYTES,
    dic_cache_disk_max_file_bytes => DIC_CACHE_DISK_MAX_FILE_BYTES,
    dic_cache_disk_max_bytes => DIC_CACHE_DISK_MAX_BYTES,
    dic_cache_min_bytes => DIC_CACHE_MIN_BYTES,
    log_max_files => LOG_MAX_FILES,
    zip_max_entries => ZIP_MAX_ENTRIES,
    executor_pool_size => EXECUTOR_POOL_SIZE,
    ws_deflate_min_bytes => WS_DEFLATE_MIN_BYTES,
    tenant_auth_max_fails => TENANT_AUTH_MAX_FAILS,
    tenant_auth_max_states => TENANT_AUTH_MAX_STATES,
    tenant_key_max_bytes => TENANT_KEY_MAX_BYTES,
    db_pool_size => DB_POOL_SIZE,
}

getters_u32! {
    http2_max_streams => HTTP2_MAX_STREAMS,
    http2_max_header_list_bytes => HTTP2_MAX_HEADER_LIST_BYTES,
    dic_cache_promote_hits => DIC_CACHE_PROMOTE_HITS,
    dic_cache_persist_hits => DIC_CACHE_PERSIST_HITS,
    dic_cache_admit_hits => DIC_CACHE_ADMIT_HITS,
    ext_host_max_restarts => EXT_HOST_MAX_RESTARTS,
}

getters_text! {
    log_level => LOG_LEVEL,
    log_format => LOG_FORMAT,
    capability_mode => CAPABILITY_MODE,
    tenant_auth_file => TENANT_AUTH_FILE,
    tenant_quota_file => TENANT_QUOTA_FILE,
}

getters_text_opt! {
    ws_handshake_token => WS_HANDSHAKE_TOKEN,
    metrics_token => METRICS_TOKEN,
    log_file => LOG_FILE,
    repl_history => REPL_HISTORY,
    config_schema => CONFIG_SCHEMA,
    session_key => SESSION_KEY,
    session_key_old => SESSION_KEY_OLD,
    ext_trust_file => EXT_TRUST_FILE,
    ext_revoke_file => EXT_REVOKE_FILE,
    ext_host_program => EXT_HOST_PROGRAM,
    ext_host_seal_root => EXT_HOST_SEAL_ROOT,
    executor_worker => EXECUTOR_WORKER,
    capability_policy => CAPABILITY_POLICY,
}

getters_list! {
    cors_allow_origins => CORS_ALLOW_ORIGINS,
    allow_paths => ALLOW_PATHS,
    allow_net => ALLOW_NET,
    trusted_proxies => TRUSTED_PROXIES,
}

/// 环境变量代理：ureq 自身不读环境变量（未启用 proxy-from-env），由这里统一补上。
fn env_proxy() -> Option<String> {
    [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]
    .iter()
    .filter_map(|k| std::env::var(k).ok())
    .map(|v| v.trim().to_string())
    .find(|v| !v.is_empty())
}

/// HTTP 客户端代理地址：全局变量优先，其次常量，最后环境变量；空串视为未设置。
///
/// 不读取系统代理（Windows 注册表 ProxyEnable / ProxyServer）：系统代理开关只影响浏览器等应用，
/// 星云仅在显式配置代理时才走代理。
///
/// 返回 `直连` / `off` 这类哨兵值时表示显式关闭代理（不再回退到环境变量），
/// 由调用方解释，见 `funcs::net::proxy_for`。
pub fn http_proxy() -> Option<String> {
    raw_var("HTTP_PROXY")
        .or_else(|| raw_var("HTTPS_PROXY"))
        .or_else(|| raw_var("ALL_PROXY"))
        .or_else(|| {
            HTTP_PROXY
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(env_proxy)
}

/// 不走代理的主机：全局变量 → 常量 → 环境变量；逗号 / 分号 / 竖线 / 换行分隔。
pub fn no_proxy() -> Vec<String> {
    let raw = raw_var("NO_PROXY").or_else(|| raw_var("no_proxy"));
    let text = match raw {
        Some(v) => v,
        None => {
            if !NO_PROXY.is_empty() {
                return NO_PROXY.iter().map(|s| (*s).to_string()).collect();
            }
            match ["NO_PROXY", "no_proxy"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.trim().is_empty())
            {
                Some(v) => v,
                None => return Vec::new(),
            }
        }
    };
    // `|` 也当分隔符：`$全局变量 NO_PROXY a|b$` 里逗号会被 `$...$` 实参切分吃掉。
    split_proxy_list(&text)
}

fn split_proxy_list(text: &str) -> Vec<String> {
    text.split([',', '，', ';', '；', '|', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------------
// 客户端 IP 获取策略（入站反向代理）
// ---------------------------------------------------------------------------

/// 历史默认的转发头优先级：`X-Forwarded-For` → `X-Real-IP`。
pub fn default_client_ip_headers() -> Vec<String> {
    ["x-forwarded-for", "x-real-ip"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// 解析全局变量「代理协议」的原始值，得到（是否采信转发头, 头名优先级列表）。
///
/// - 直连系（`direct`/`off`/`直连`/`关闭`…）：完全不读转发头。
/// - 内置别名（`nginx`/`cloudflare`/`cf`/`frp`/`traefik`…）：映射到该映射方案的常用头。
/// - 其它字符串：直接当作头名列表（逗号 / 分号 / 竖线 / 换行分隔，兼容 `$...$` 实参切分）。
///
/// 头名统一转小写，比较时用 `eq_ignore_ascii_case`，因此大小写不敏感。
/// 这是纯函数，便于单测穷举各平台值。
pub fn parse_client_ip_platform(raw: &str) -> (bool, Vec<String>) {
    let value = raw.trim();
    if value.is_empty() {
        return (false, Vec::new());
    }
    let lower = value.to_ascii_lowercase();
    let headers = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match lower.as_str() {
        "direct" | "off" | "none" | "disable" | "disabled" | "关闭" | "直连" | "无" => {
            (false, Vec::new())
        }
        "nginx" | "ng" => (true, headers(&["x-forwarded-for", "x-real-ip"])),
        "cloudflare" | "cf" => (true, headers(&["cf-connecting-ip", "x-forwarded-for"])),
        "frp" => (true, headers(&["x-forwarded-for", "x-real-ip"])),
        "traefik" | "haproxy" | "envoy" | "caddy" | "kong" => {
            (true, headers(&["x-forwarded-for", "x-real-ip"]))
        }
        other => (
            true,
            split_proxy_list(other)
                .into_iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
        ),
    }
}

/// 全局变量「代理协议」设置的默认代理协议（去首尾空白）；未设置或空串返回 None。
///
/// 作为所有服务器的默认值：服务器实例未单独设置 `代理协议` 时使用它。
pub fn global_proxy_protocol() -> Option<String> {
    text_of("代理协议", None)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 当前客户端 IP 策略：全局变量「代理协议」优先。
///
/// 设置了协议/平台就用它的策略（覆盖 `TRUST_PROXY`）；没设置则回退到
/// `TRUST_PROXY` 加默认头，与历史行为完全一致。每次请求实时读取，
/// 改全局变量「代理协议」后立即生效。
pub fn client_ip_policy() -> (bool, Vec<String>) {
    match global_proxy_protocol() {
        Some(raw) => parse_client_ip_platform(&raw),
        None => (trust_proxy(), default_client_ip_headers()),
    }
}

/// 全局变量写入后需要立即重建的子系统。



// ---------------------------------------------------------------------------
// 执行配额
// ---------------------------------------------------------------------------

/// 单次顶层执行允许消耗的 VM 指令数；0 表示不限制（默认，与常规语言一致）。
/// 需要防死循环时由宿主或租户配额显式收紧。
pub const MAX_FUEL: u64 = 0;
/// 单次顶层执行允许的墙钟毫秒数；0 表示不限制（默认）。
pub const MAX_WALL_MS: u64 = 0;
/// 单次执行允许追加的输出字节数；0 表示不限制（默认）。
pub const MAX_OUTPUT_BYTES: usize = 0;
/// 用户函数、函数值与类方法的最大调用层级，超过后报可捕获的 NEB0055。
/// 解释器用原生栈递归，每层约 20 KiB，2 MiB 线程栈下 100 层即溢出；
/// 64 是当前线程栈配置下的安全值，调高必须同时放大执行线程的栈。
pub const MAX_CALL_DEPTH: usize = 64;
/// 同时存活的后台线程上限（异步 `#:` 与任务对象共享计数），超出后不再新建线程。
pub const MAX_ASYNC_THREADS: usize = 256;

// ---------------------------------------------------------------------------
// 后台线程池
// ---------------------------------------------------------------------------

/// 并发线程池的工作线程上限；实际取值取它与可用 CPU 核数的较小者。
pub const POOL_MAX_WORKERS: usize = 8;
/// 线程池等待队列上限，队列满时提交被拒绝并抛「并发上限」。
pub const POOL_QUEUE_CAPACITY: usize = 256;
/// 停机时等待在途后台任务收尾的毫秒预算。
pub const POOL_SHUTDOWN_GRACE_MS: u64 = 5000;

// ---------------------------------------------------------------------------
// DAP 调试
// ---------------------------------------------------------------------------

/// DAP 调试求值的指令预算：只在暂停线程上的受限求值里生效，不影响正常执行。
pub const DAP_EVAL_FUEL: u64 = 100_000;
/// DAP 调试求值的墙钟上限（毫秒）：超时返回中文错误，不杀死调试会话。
pub const DAP_EVAL_WALL_MS: u64 = 200;
/// DAP 调试求值允许的表达式最大字符数，超过直接拒绝，避免病态输入。
pub const DAP_EVAL_MAX_CHARS: usize = 4096;
/// DAP 变量视图每层最多返回的变量数，超出部分提示分页。
pub const DAP_VARS_MAX_PER_LEVEL: usize = 1000;
/// DAP 变量视图的最大展开深度（作用域里的变量算第 1 层）。
pub const DAP_VARS_MAX_DEPTH: usize = 2;

// ---------------------------------------------------------------------------
// 内存与输入上限
// ---------------------------------------------------------------------------

/// 单次分配（整读文件、JSON 解析、文本重复、数组创建）允许的最大字节数；0 表示不限制（默认）。
/// 服务器部署可显式收紧，收紧值会被夹在 64 KiB..=1 GiB。
pub const MAX_ALLOCATION_BYTES: usize = 0;
/// 单次执行允许累计分配的字节数；0 表示不限制（默认关闭，opt-in）。
/// 未开启分配器统计时只增不减（只统计经 limits 入口的分配，不追踪释放，也不等于进程 RSS）。
/// 宿主或测试可用 Quota::with_max_memory 按次覆盖，0 关闭。
pub const MAX_MEMORY_BYTES: usize = 0;
/// 是否把 memtrack 分配器统计接入累计内存预算（默认关闭；还需宿主二进制安装 TrackingAllocator）。
/// 打开后累计内存按"窗口内净增长"计费，释放会归还额度；关闭时保持只增不减的累计语义。
pub const MEM_TRACK_ALLOCS: bool = false;
// 以下 HTTP / WebSocket / HTTP2 / multipart 数值都是服务器实例的初始默认值：
// `服务器.设置上限 名称 值` 可按实例覆盖，改这里只影响之后新建的服务器。
/// HTTP 请求体默认上限；服务器对象方法可以按实例覆盖，但不会超过硬上限。
/// 普通请求（定长正文与 chunked）只受这一项约束。
pub const HTTP_MAX_BODY_BYTES: usize = 1024 * 1024;
/// 流式请求正文（chunked 与流式 multipart）的总字节上限，硬上限 1 GiB；0 表示只受硬上限约束。
/// 普通请求仍受 HTTP_MAX_BODY_BYTES 约束；multipart 同时受本项与 MULTIPART_MAX_BYTES 的较小者约束。
pub const HTTP_MAX_STREAM_BODY_BYTES: usize = 256 * 1024 * 1024;
/// 单个来源 IP 默认同时连接数；0 表示不限制，硬上限为 4096。
pub const HTTP_MAX_CONNS_PER_IP: usize = 64;
/// 进程内同时处理的 HTTP/1.1 连接上限；超过时对新连接返回 503。
/// 全局名额必须明显大于「单 IP 上限 × 预期来源数」，否则少数来源即可占满。
pub const HTTP_MAX_CONNS: usize = 4096;
/// 单个来源 IP 处于「请求头尚未收完」阶段的连接上限；半开连接与已建立连接分开计数。
pub const HTTP_MAX_HALF_OPEN_PER_IP: usize = 16;
/// 从 accept 起算的请求头接收绝对截止毫秒数；超过即返回 408 并断开。
/// 与单次读超时分离，避免每收到 1 字节就重置计时器（Slowloris）。
pub const HTTP_HEADER_TIMEOUT_MS: u64 = 10_000;
/// HTTP/1.1 长连接单连接最多处理的请求数；0 表示关闭长连接。
pub const HTTP_KEEPALIVE_MAX_REQUESTS: usize = 64;
/// 长连接上两次请求之间的空闲超时毫秒；超时后关闭连接。
pub const HTTP_KEEPALIVE_IDLE_MS: u64 = 15_000;

/// 启动期为「等待路由注册」阻塞请求的窗口上限（毫秒）。
pub const STARTUP_ROUTE_WAIT_MS: u64 = 10_000;

/// 动态响应是否按 Accept-Encoding 协商 gzip（静态资源走预压缩文件，不受此开关影响）。
pub const HTTP_GZIP: bool = true;
/// 动态响应启用 gzip 的最小正文长度：太短的正文压缩收益不抵头部开销。
pub const HTTP_GZIP_MIN_BYTES: usize = 1024;
/// 允许跨域访问的来源白名单；空列表表示沿用 `Access-Control-Allow-Origin: *`。
/// 非空时只回显命中的来源，并追加 `Vary: Origin`。
pub const CORS_ALLOW_ORIGINS: &[&str] = &[];
/// WebSocket 握手缺少 Origin 时是否必须携带令牌（`Authorization: Bearer` 或 `X-WS-Token`）。
/// 非浏览器客户端较多时可保持 false；面向公网的面板建议打开。
pub const WS_REQUIRE_TOKEN_WITHOUT_ORIGIN: bool = false;
/// WebSocket 握手令牌的期望值；None 表示只要求存在非空令牌。
pub const WS_HANDSHAKE_TOKEN: Option<&str> = None;
/// 是否启用 HTTP/2：TLS 通过 ALPN 协商 `h2`，明文支持 h2c prior knowledge。
pub const HTTP2_ENABLED: bool = true;
/// 是否允许非回环来源使用明文 h2c prior knowledge；默认只允许回环地址。
/// 公网明文端口关闭 h2c，避免绕过连接数模型与前置代理的协议混淆。
pub const HTTP2_PRIOR_KNOWLEDGE_ANY: bool = false;
/// HTTP/2 单连接最大并发流（对端可同时打开的请求数）。
pub const HTTP2_MAX_STREAMS: u32 = 32;
/// HTTP/2 单流请求头列表上限（字节）；避免 128 流 × 16MiB 的头部堆放大。
pub const HTTP2_MAX_HEADER_LIST_BYTES: u32 = 64 * 1024;
/// HTTP/2 单流读取请求体的绝对截止毫秒数；超过后取消该流。
pub const HTTP2_BODY_TIMEOUT_MS: u64 = 30_000;
/// HTTP/2 空闲连接回收毫秒；按最近一次连接活动（接受流或完成流）计算。
pub const HTTP2_IDLE_TIMEOUT_MS: u64 = 120_000;
/// 是否允许未认证的远端访问 `/metrics`；默认只允许回环地址。
pub const METRICS_PUBLIC: bool = false;
/// 可选的 `/metrics` 访问令牌；设置后必须带 `X-Metrics-Token` 或 `Authorization: Bearer`。
pub const METRICS_TOKEN: Option<&str> = None;
/// WebSocket 单条消息默认上限；硬上限为 16 MiB。
pub const WS_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// WebSocket 每个连接的发送队列默认字节上限；硬上限为 32 MiB。
pub const WS_MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// WebSocket 服务端空闲超时毫秒：超过该时间收不到任何完整帧即关闭连接，归还连接名额。
pub const WS_IDLE_TIMEOUT_MS: u64 = 300_000;
/// 一次正则替换默认允许的最大替换次数；0 表示不限制（默认）。
pub const REGEX_MAX_REPLACEMENTS: usize = 0;
/// 流式 multipart 一次请求允许的正文总字节数；0 表示回退到普通请求体上限。
pub const MULTIPART_MAX_BYTES: usize = 256 * 1024 * 1024;
/// 流式 multipart 单个文件允许写入临时目录的最大字节数。
pub const MULTIPART_MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// 流式 multipart 单次请求允许的最大文件个数。
pub const MULTIPART_MAX_FILES: usize = 32;
/// 流式 multipart 在路由与鉴权之前落盘的全局并发字节预算（所有连接共享）。
/// 超过后新请求直接 413，避免未认证来源用少数连接写满磁盘。
pub const MULTIPART_SPOOL_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// 流式 multipart 单个普通字段允许的最大字节数。
pub const MULTIPART_MAX_FIELD_BYTES: usize = 64 * 1024;
/// JSON Schema 文档允许的最大字节数；0 表示不限制（默认）。
pub const JSON_SCHEMA_MAX_BYTES: usize = 0;
/// JSON Schema 允许的最大嵌套深度；0 表示不限制（默认）。
pub const JSON_SCHEMA_MAX_DEPTH: usize = 0;
/// 一次校验允许遍历的最大 JSON 节点数；0 表示不限制（默认）。
pub const JSON_SCHEMA_MAX_NODES: usize = 0;
/// 一次校验最多返回的错误条数；0 表示不限制（默认）。
pub const JSON_SCHEMA_MAX_ISSUES: usize = 0;

// ---------------------------------------------------------------------------
// 词库编译缓存
// ---------------------------------------------------------------------------

/// 是否启用词库编译内存缓存；默认关闭，启动词库用全局变量 `DIC_CACHE_MEM` 显式开启。
pub const DIC_CACHE_MEM: bool = false;
/// 内存编译缓存开关：全局变量 `DIC_CACHE_MEM` 优先，未设置时用默认值（关闭）。
pub fn dic_cache_mem_enabled() -> bool {
    bool_of("DIC_CACHE_MEM", DIC_CACHE_MEM)
}
/// 临时内存编译缓存条目的空闲存活秒数；超时未使用即淘汰。
pub const DIC_CACHE_MEM_TTL_SECS: u64 = 300;
/// 临时内存编译缓存条目上限。
pub const DIC_CACHE_MEM_MAX_ENTRIES: usize = 64;
/// 临时内存编译缓存估算字节上限。
pub const DIC_CACHE_MEM_MAX_BYTES: usize = 32 * 1024 * 1024;
/// 常驻内存编译缓存条目上限。
pub const DIC_CACHE_RESIDENT_MAX_ENTRIES: usize = 256;
/// 常驻内存编译缓存估算字节上限。
pub const DIC_CACHE_RESIDENT_MAX_BYTES: usize = 128 * 1024 * 1024;
/// 磁盘编译缓存单个缓存文件的字节上限；超过阈值不写入。0 表示不限制。
pub const DIC_CACHE_DISK_MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
/// 磁盘编译缓存目录总容量字节上限；写入后超限时按修改时间淘汰最旧文件。0 表示不限制。
pub const DIC_CACHE_DISK_MAX_BYTES: usize = 256 * 1024 * 1024;
/// 编译缓存条目的最低估算字节数（约全体词库平均估算大小 1.5 KiB）；小于该值的词库不进内存缓存也不落盘。0 表示不限制。
pub const DIC_CACHE_MIN_BYTES: usize = 1536;
/// 同一编译产物重复出现多少次后才进入缓存；只加载一次的启动词库不缓存。1 表示首次即缓存。
pub const DIC_CACHE_ADMIT_HITS: u32 = 2;
/// 临时层在存活窗口内命中多少次后提升到常驻内存。
pub const DIC_CACHE_PROMOTE_HITS: u32 = 2;
/// 常驻层命中多少次后写入磁盘编译缓存。
pub const DIC_CACHE_PERSIST_HITS: u32 = 2;
/// 依赖文件签名的复核间隔秒数；命中期间不重复做文件 IO。
pub const DIC_CACHE_DEP_CHECK_SECS: u64 = 1;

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

/// 启动时校验 `private/system/config/` 下各配置文件的 schema 文件；None 表示使用数据目录下的 config.schema.json。
pub const CONFIG_SCHEMA: Option<&str> = None;
/// 启动配置校验失败时是否中止启动；false 只记录警告。
pub const CONFIG_STRICT: bool = false;

// ---------------------------------------------------------------------------
// 会话、CSRF 与安全开关
// ---------------------------------------------------------------------------

/// 会话 Cookie 的 HMAC 密钥，至少 32 个字符；None 表示每次启动随机生成。
pub const SESSION_KEY: Option<&str> = None;
/// 只用于验证旧会话的上一把密钥，便于平滑轮换；None 表示不保留旧密钥。
pub const SESSION_KEY_OLD: Option<&str> = None;
/// 是否全局关闭 CSRF 双提交校验；只应在测试或已有其他防护时设为 true。
pub const DISABLE_CSRF: bool = false;
/// HTTP 客户端默认代理，形如 `http://127.0.0.1:7890` / `http://用户:密码@代理:8080`；
/// None 表示只读同名环境变量。全局变量 `HTTP_PROXY` 优先于本项。
/// 只支持 HTTP(S) 代理（ureq 未编译 socks 特性）；写 `直连` / `off` 可显式关闭。
pub const HTTP_PROXY: Option<&str> = None;
/// 不走代理的主机列表；`*` 表示全部直连，`example.com` 同时匹配其子域。
/// 全局变量 `NO_PROXY` 优先；本机回环地址始终直连。
pub const NO_PROXY: &[&str] = &[];
/// 是否自动加载库私有目录中的原生扩展；默认 false，属于供应链信任边界。
pub const ALLOW_EXTENSIONS: bool = false;
/// 是否允许完全没有 `.sig` 旁签的原生扩展；只用于本地开发。
pub const EXT_ALLOW_UNSIGNED: bool = false;
/// 自定义可信扩展公钥文件；None 表示从库目录向上查找 trusted-keys.json。
pub const EXT_TRUST_FILE: Option<&str> = None;
/// 自定义扩展吊销列表；None 表示从库目录向上查找 revoked-extensions.json。
pub const EXT_REVOKE_FILE: Option<&str> = None;
/// 是否把原生扩展交给独立宿主进程加载执行；默认 false，启用后不再进程内加载。
pub const EXT_HOST: bool = false;
/// 扩展宿主程序路径；None 表示用当前可执行文件同目录或上一级的 nebula-ext-host。
pub const EXT_HOST_PROGRAM: Option<&str> = None;
/// 主进程等待扩展宿主单次响应（加载或调用）的超时毫秒数；0 表示 30000。
pub const EXT_HOST_TIMEOUT_MS: u64 = 30_000;
/// 宿主崩溃或超时后允许自动重启的次数；0 表示一次失败即失败关闭。
pub const EXT_HOST_MAX_RESTARTS: u32 = 1;
/// 扩展宿主的封存根目录；None 表示数据目录下的 .ext_seal（测试/嵌入可覆盖）。
pub const EXT_HOST_SEAL_ROOT: Option<&str> = None;
/// 执行器是否默认把子词库放进独立 worker 进程执行；默认 false 保持进程内执行。
pub const EXECUTOR_ISOLATION: bool = false;
/// 执行器隔离使用的 worker 程序路径；None 表示用当前可执行文件同目录的 nebula-worker。
pub const EXECUTOR_WORKER: Option<&str> = None;
/// 执行器隔离的常驻 worker 池容量；0 表示关闭池，每次执行都新建 worker 进程。
pub const EXECUTOR_POOL_SIZE: usize = 4;
/// worker 池中空闲进程保留的毫秒数；超过后由后台回收线程关闭。
pub const EXECUTOR_POOL_IDLE_MS: u64 = 60_000;
/// 池满时等待空闲 worker 的毫秒数；超时后执行器报「执行器繁忙」。
pub const EXECUTOR_POOL_ACQUIRE_MS: u64 = 5_000;
/// 能力策略文件路径（简单 INI/JSON）；None 表示只读取数据目录下的 nebula.ini。
pub const CAPABILITY_POLICY: Option<&str> = None;
/// 能力策略默认模式：legacy 沿用旧沙箱行为，enforce 按清单声明拒绝未授权能力。
pub const CAPABILITY_MODE: &str = "legacy";
/// Engine 启动时额外放行的文件路径前缀；空列表表示只放行数据目录与 pkg 根。
pub const ALLOW_PATHS: &[&str] = &[];
/// Engine 启动时额外放行的网络主机；空列表表示只允许非内网地址。
pub const ALLOW_NET: &[&str] = &[];
/// 是否关闭 Engine 默认沙箱；默认关闭全局沙箱，沙箱只由执行器一键隔离按需启用。
pub const DISABLE_SANDBOX: bool = true;
/// 进程退出时等待在飞请求排空的毫秒数；硬上限 300000。
pub const SHUTDOWN_DRAIN_MS: u64 = 30_000;
/// 是否注册操作系统信号处理（Unix SIGTERM/SIGINT，Windows 控制台事件）。
pub const INSTALL_SIGNAL_HANDLERS: bool = true;
/// 是否信任反向代理传来的 X-Forwarded-For/X-Real-IP；默认关闭。
pub const TRUST_PROXY: bool = false;
/// 可信反向代理的地址或 CIDR 列表；只有这些来源的头会被采信。
pub const TRUSTED_PROXIES: &[&str] = &[];
/// 是否为 WebSocket 协商 permessage-deflate；默认关闭。
pub const WS_DEFLATE: bool = false;
/// 小于该字节数的 WebSocket 消息不压缩，避免小包膨胀。
pub const WS_DEFLATE_MIN_BYTES: usize = 256;

// ---------------------------------------------------------------------------
// 多租户认证与配额
// ---------------------------------------------------------------------------

/// 是否要求所有绑定租户的 HTTP 路由强制认证；默认 false，仅在租户目录存在令牌文件时认证。
pub const TENANT_AUTH_REQUIRED: bool = false;
/// 租户令牌文件名，放在租户根目录；文件不存在表示该租户不启用认证。
pub const TENANT_AUTH_FILE: &str = "auth.token";
/// 租户令牌文件允许的最大字节数，超过按配置错误拒绝认证。
pub const TENANT_AUTH_TOKEN_MAX_BYTES: u64 = 4096;
/// 同一租户与来源 IP 在窗口内允许的认证失败次数；达到后锁定。
pub const TENANT_AUTH_MAX_FAILS: usize = 5;
/// 认证失败计数窗口的秒数，早于窗口的失败不再计入。
pub const TENANT_AUTH_WINDOW_SECS: u64 = 300;
/// 认证失败达到上限后的锁定秒数，锁定期间直接返回 429。
pub const TENANT_AUTH_LOCK_SECS: u64 = 300;
/// 认证失败状态表最多保留的条目数，超出时淘汰一条旧记录。
pub const TENANT_AUTH_MAX_STATES: usize = 4096;
/// 租户配额覆盖文件名，放在租户根目录；不存在时只使用全局配额。
pub const TENANT_QUOTA_FILE: &str = "tenant.ini";
/// 单个租户密钥文件允许读取的最大字节数。
pub const TENANT_KEY_MAX_BYTES: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// 数据库连接池
// ---------------------------------------------------------------------------

/// 同一个数据库目标最多同时保留的活动连接数；0 表示不限制（默认）。
/// 不限制时每次「打开数据库」都能直接新建连接，不会等待或报「连接池等待超时」。
pub const DB_POOL_SIZE: usize = 0;
/// 空闲连接保留的毫秒数；超过后在下次获取或归还时关闭回收。
pub const DB_POOL_IDLE_MS: u64 = 60_000;
/// 池大小有限时，获取连接最多等待的毫秒数；池大小不限时不会进入等待。
pub const DB_POOL_ACQUIRE_MS: u64 = 5_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_list_accepts_pipe_and_common_separators() {
        assert_eq!(
            split_proxy_list("127.0.0.1|localhost| .内网 "),
            vec![
                "127.0.0.1".to_string(),
                "localhost".to_string(),
                ".内网".to_string()
            ]
        );
        assert_eq!(
            split_proxy_list("a, b; c\n\nd"),
            vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string()
            ]
        );
        assert!(split_proxy_list("  ").is_empty());
    }

    #[test]
    fn client_ip_platform_builtin_presets() {
        // 直连系：完全不采信转发头。
        for raw in ["direct", "OFF", "直连", "关闭", "无"] {
            let (trust, names) = parse_client_ip_platform(raw);
            assert!(!trust, "{} 应关闭转发头", raw);
            assert!(names.is_empty());
        }
        // nginx / frp：XFF 优先，X-Real-IP 兜底。
        for raw in ["nginx", "NG", "frp", "traefik"] {
            let (trust, names) = parse_client_ip_platform(raw);
            assert!(trust);
            assert_eq!(names, vec!["x-forwarded-for", "x-real-ip"]);
        }
        // cloudflare：CF-Connecting-IP 优先。
        let (trust, names) = parse_client_ip_platform("cloudflare");
        assert!(trust);
        assert_eq!(names, vec!["cf-connecting-ip", "x-forwarded-for"]);
        let (_, names_cf) = parse_client_ip_platform("cf");
        assert_eq!(names, names_cf);
    }

    #[test]
    fn client_ip_platform_custom_headers_are_lowercased_and_split() {
        let (trust, names) =
            parse_client_ip_platform("CF-Connecting-IP|X-Forwarded-For, X-Real-IP");
        assert!(trust);
        assert_eq!(
            names,
            vec!["cf-connecting-ip", "x-forwarded-for", "x-real-ip"]
        );
    }

    #[test]
    fn client_ip_platform_empty_means_no_trust() {
        let (trust, names) = parse_client_ip_platform("   ");
        assert!(!trust);
        assert!(names.is_empty());
    }
}
