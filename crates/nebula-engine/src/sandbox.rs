//! 词库沙箱：路径与网络访问的黑/白名单。
//!
//! 能力：
//!   - **路径**：命中 `deny_paths` 前缀即拒绝；`allow_paths` 非空时仅允许命中项
//!     （前缀按**规范化后的绝对路径**比较，解析符号链接，Windows 下大小写不敏感）；
//!   - **网络**：命中 `deny_net` 即拒绝；`allow_net` 非空时仅允许命中项；
//!     默认拒绝内网/本机地址（私有段、回环、未指定、链路本地、多播）；
//!   - **函数名单**：内置高危函数黑名单及自定义黑白名单（`$创建执行$` 用）。
//!
//! 未提供把工作目录收窄的能力。网络侧出网前把域名解析为 IP 列表并逐个校验（解析失败按拒绝处理），
//! 其余为静态判定（`check_path`
//! / `check_net` / `is_lan` / `check_lan_addr`/`scan`），由引擎在读写与出网前调用。

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;

use crate::error::{EngineError, Result};

// ===================== 高危函数名单 =====================
// 注销后会读词库目录外文件、拿机器人密钥或控制进程的函数。

/// 内置高危函数名单（按用途分组）。
pub const BLOCKED: &[&str] = &[
    "创建终端",
    "创建Shell终端",
    "终端_监听执行",
    "STOP",
    "重启",
    "添加定时任务",
    "删除定时任务",
    "定时任务列表",
    "创建WS",
    "WS连接",
    "WS断开",
    "WS发送",
    "创建服务器",
    "核心服务器",
    "设置Ngrok",
    // 「插件变量」通道里等价于上述全局函数的高危键（`$插件变量 opui.设置Ngrok …$` 等）。
    "opui.核心服务器",
    "opui.设置Ngrok",
    "设置工作目录",
    "设置系统变量",
    // 备份服务器：会把整个应用数据目录打包落盘（可被用于读取/外带数据、耗尽磁盘）。
    "备份服务器",
    "线程变量",
    "PHP",
    "Python",
    "执行DEX",
    "Shizuku检查",
    "Shizuku执行",
    "回收站",
    "打开浏览器",
    "音频转Silk",
    "发送通知",
    "设备信息",
    "设备电量",
];

/// 函数名是否在内置高危名单内。
pub fn is_blocked(name: &str) -> bool {
    BLOCKED.contains(&name)
}

/// 按自定义黑白名单判断函数名是否被禁用（供 `$创建执行$`）：
///   - `allow` 非空 → 白名单模式，仅允许 `allow` 内函数；
///   - `allow` 为空且 `block` 非空 → 以 `block` 为准；
///   - 两者皆空 → 回退内置高危名单。
pub fn is_blocked_with(block: &HashSet<String>, allow: &HashSet<String>, name: &str) -> bool {
    if !allow.is_empty() {
        return !allow.contains(name);
    }
    if !block.is_empty() {
        return block.contains(name);
    }
    is_blocked(name)
}

/// 内置高危名单副本。
pub fn default_blocked() -> Vec<String> {
    BLOCKED.iter().map(|s| (*s).to_string()).collect()
}

/// 匹配 `$函数名 参数…$` 形式的调用。
static CALL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\$([^$\n]{0,200}?)\$").expect("callRe compile"));

/// 扫描词库内容，返回调用的内置高危函数名（去重、按名称排序）。
/// 行内 `//` 之后的注释会被忽略。
pub fn scan(content: &str) -> Vec<String> {
    let mut hit: HashSet<String> = HashSet::new();
    for line in content.split('\n') {
        let line = match line.find("//") {
            Some(i) => &line[..i],
            None => line,
        };
        for cap in CALL_RE.captures_iter(line) {
            if let Some(m) = cap.get(1) {
                let mut it = m.as_str().split_whitespace();
                if let Some(name) = it.next() {
                    if is_blocked(name) {
                        hit.insert(name.to_string());
                    } else if name == "插件变量" {
                        // 值通道：高危判定看第 2 个参数（键），如 `$插件变量 opui.设置Ngrok …$`。
                        if let Some(key) = it.next() {
                            if is_blocked(key) {
                                hit.insert(key.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut out: Vec<String> = hit.into_iter().collect();
    out.sort();
    out
}

// ===================== 沙箱配置 =====================

/// 沙箱策略：路径与网络的黑/白名单及开关。
#[derive(Clone, Debug, Default)]
pub struct Sandbox {
    /// 允许访问的路径前缀（空＝不按白名单限制）。
    pub allow_paths: Vec<String>,
    /// 禁止访问的路径前缀。
    pub deny_paths: Vec<String>,
    /// 允许访问的网络（空＝不按白名单限制）。
    pub allow_net: Vec<String>,
    /// 禁止访问的网络。
    pub deny_net: Vec<String>,
    /// 是否启用。
    pub enabled: bool,
}

/// 配置文件的反序列化载体（JSON）。字段全部可选。
#[derive(Debug, Default, Deserialize)]
struct SandboxConfig {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    allow_paths: Vec<String>,
    #[serde(default)]
    deny_paths: Vec<String>,
    #[serde(default)]
    allow_net: Vec<String>,
    #[serde(default)]
    deny_net: Vec<String>,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        Sandbox::default()
    }

    /// 启用沙箱。
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// 关闭沙箱（关闭后 `check_path`/`check_net` 全部放行）。
    pub fn disable(&mut self) {
        self.enabled = false;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 从 JSON 配置文件加载策略。
    pub fn load(&mut self, path: &Path) -> Result<()> {
        let text = std::fs::read_to_string(path)?;
        self.parse(&text)
    }

    /// 从 JSON 文本解析策略。
    pub fn parse(&mut self, text: &str) -> Result<()> {
        let cfg: SandboxConfig = serde_json::from_str(text)
            .map_err(|e| EngineError::new(format!("沙箱配置解析失败：{e}")))?;
        self.enabled = cfg.enabled;
        self.allow_paths = cfg.allow_paths;
        self.deny_paths = cfg.deny_paths;
        self.allow_net = cfg.allow_net;
        self.deny_net = cfg.deny_net;
        Ok(())
    }

    /// 路径是否允许访问。未启用时一律放行。
    pub fn check_path(&self, p: &Path) -> bool {
        if !self.enabled {
            return true;
        }
        let norm = path_key(&normalize_path(p));
        for d in &self.deny_paths {
            if path_prefix_match(&norm, &path_key(&normalize_path(Path::new(d)))) {
                return false;
            }
        }
        if !self.allow_paths.is_empty() {
            return self
                .allow_paths
                .iter()
                .any(|a| path_prefix_match(&norm, &path_key(&normalize_path(Path::new(a)))));
        }
        true
    }

    /// 网络地址是否允许访问。未启用时一律放行。
    pub fn check_net(&self, host: &str, port: u16) -> bool {
        if !self.enabled {
            return true;
        }
        if self.deny_net.iter().any(|d| net_match(d, host, port)) {
            return false;
        }
        if !self.allow_net.is_empty() {
            return self.allow_net.iter().any(|a| net_match(a, host, port));
        }
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower.ends_with(".localhost") {
            return false;
        }
        // 默认策略：禁止内网/本机地址。域名先解析为 IP，再逐个校验。
        default_net_allowed(host, port)
    }
}

/// 解析主机名为 IP 列表，去重。
fn resolve_ips(host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
    use std::net::ToSocketAddrs;
    let mut ips: Vec<IpAddr> = Vec::new();
    for addr in (host, port).to_socket_addrs()? {
        let ip = addr.ip();
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    Ok(ips)
}

/// 默认策略下主机是否允许：IP 字面量直接判定；域名解析后要求**所有** IP 均非内网，
/// 否则拒绝。解析失败或结果为空按拒绝处理。
fn default_net_allowed(host: &str, port: u16) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !is_lan(ip);
    }
    match resolve_ips(host, port) {
        Ok(ips) if !ips.is_empty() => ips.iter().all(|ip| !is_lan(*ip)),
        // 解析失败（或空结果）：按拒绝处理，避免 DNS 失败时的绕过。
        _ => false,
    }
}

/// 进程级全局沙箱。
fn global() -> &'static Mutex<Sandbox> {
    static SANDBOX: OnceLock<Mutex<Sandbox>> = OnceLock::new();
    SANDBOX.get_or_init(|| Mutex::new(Sandbox::default()))
}

/// 替换全局沙箱策略。
pub fn set_sandbox(sb: Sandbox) {
    *global().lock().unwrap() = sb;
}

/// 读取全局沙箱策略快照。
pub fn current() -> Sandbox {
    global().lock().unwrap().clone()
}

/// 启用全局沙箱。
pub fn enable() {
    global().lock().unwrap().enable();
}

/// 关闭全局沙箱。
pub fn disable() {
    global().lock().unwrap().disable();
}

/// 从文件加载全局沙箱策略。
pub fn load(path: &Path) -> Result<()> {
    global().lock().unwrap().load(path)
}

/// 路径是否允许访问（读取全局沙箱策略）。
pub fn check_path(p: &Path) -> bool {
    global().lock().unwrap().check_path(p)
}

/// 网络地址是否允许访问（读取全局沙箱策略）。
pub fn check_net(host: &str, port: u16) -> bool {
    global().lock().unwrap().check_net(host, port)
}

// ===================== 内网地址判定 =====================

/// 判断 IP 是否属于需要禁止的内网/本机范围：
/// 私有段（10/8、172.16/12、192.168/16、fc00::/7）、回环、未指定、
/// 链路本地（169.254/16、fe80::/10）以及多播。
pub fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 唯一本地地址
                || (seg[0] & 0xffc0) == 0xfe80 // fe80::/10 链路本地
        }
    }
}

/// 校验目标地址（host 或 host:port）是否指向内网，命中返回错误。
pub fn check_lan_addr(addr: &str) -> Result<()> {
    let addr = addr.trim();
    if addr.is_empty() {
        return Err(EngineError::new("目标地址为空"));
    }
    if let Ok(ip) = addr.parse::<IpAddr>() {
        return if is_lan(ip) { Err(lan_err(ip)) } else { Ok(()) };
    }
    // 形如 host:port / [v6]:port / 裸域名：取主机部分再判定。
    let (host, port) = split_host_port(addr);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if is_lan(ip) { Err(lan_err(ip)) } else { Ok(()) };
    }
    // 域名：解析为 IP 列表后逐个校验；解析失败按拒绝处理。
    match resolve_ips(host, port) {
        Ok(ips) if !ips.is_empty() => {
            for ip in ips {
                if is_lan(ip) {
                    return Err(lan_err(ip));
                }
            }
            Ok(())
        }
        _ => Err(EngineError::new(format!("沙箱模式无法解析目标地址 {host}"))),
    }
}

fn lan_err(ip: IpAddr) -> EngineError {
    EngineError::new(format!("沙箱模式禁止访问内网地址 {ip}"))
}

/// 拆分 `host:port` / `[v6]:port` / 裸 `host`（无端口时 port 记为 0）。
fn split_host_port(addr: &str) -> (&str, u16) {
    if let Some(rest) = addr.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = &rest[..end];
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(0);
            return (host, port);
        }
    }
    match addr.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            (h, p.parse::<u16>().unwrap_or(0))
        }
        _ => (addr, 0),
    }
}

// ===================== 路径工具 =====================

/// 规范化路径：优先解析符号链接并绝对化（`canonicalize`）。
///
/// 目标不存在（写文件 / 新建目录的常见情况）时，退化为「解析最深的已存在祖先 + 拼回剩余段」，
/// 避免父目录里的符号链接把后续写入带到白名单之外；Windows 下剥离 `\\?\` verbatim 前缀。
fn normalize_path(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return strip_verbatim(c);
    }
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let mut existing = abs.as_path();
    let mut rest = PathBuf::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(existing) {
            return strip_verbatim(normalize_lexical(&c.join(&rest)));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest = Path::new(name).join(rest);
                existing = parent;
            }
            _ => break,
        }
    }
    strip_verbatim(normalize_lexical(&abs))
}

/// 词法规范化：消除 `.` 与 `..`（不改动文件系统）。
fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 比较用的路径键：统一分隔符，Windows 下大小写不敏感。
fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if cfg!(windows) {
        s.replace('/', "\\").to_ascii_lowercase()
    } else {
        s
    }
}

/// `path` 是否等于或位于 `prefix` 目录之下（按路径分隔符边界比较）。
fn path_prefix_match(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return false;
    }
    if path == prefix {
        return true;
    }
    match path.strip_prefix(prefix) {
        Some(rest) => rest.starts_with('\\') || rest.starts_with('/'),
        None => false,
    }
}

#[cfg(windows)]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p
}

#[cfg(not(windows))]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    p
}

// ===================== 网络匹配 =====================

/// 名单项是否匹配目标地址。名单项可为 `host` 或 `host:port`。
fn net_match(entry: &str, host: &str, port: u16) -> bool {
    let entry = entry.trim();
    if entry.eq_ignore_ascii_case(host) {
        return true;
    }
    if entry.eq_ignore_ascii_case(&format!("{host}:{port}")) {
        return true;
    }
    false
}

// ===================== 内置函数分发出的统一守卫 =====================
//
// 文件类函数读取/写入前校验路径，出网类函数拨号前校验目标地址。本项目因函数实现分散在
// `builtins/*`，改为在 `interp.rs` 的函数分发出统一拦截（最小侵入）。

/// 文件访问类内置函数 -> 需要做路径校验的参数下标（1 起，0 为函数名）。
const PATH_FUNCS: &[(&str, &[usize])] = &[
    // 键值文本存储（resolveStorePath）
    ("读", &[1]),
    ("写", &[1]),
    // 文件读写（resolveUserPath）
    ("写文件", &[1]),
    ("读文件", &[1]),
    ("读文件_随机一行", &[1]),
    ("读文件_行数", &[1]),
    ("读文件行", &[1]),
    ("读文件MD5", &[1]),
    ("存在文件", &[1]),
    ("存在文件夹", &[1]),
    ("存在文件或文件夹", &[1]),
    ("删除文件", &[1]),
    ("删除文件夹", &[1]),
    ("文件夹列表", &[1]),
    ("文件列表", &[1]),
    ("文件夹大小", &[1]),
    ("文件大小", &[1]),
    ("重命名", &[1, 2]),
    ("复制粘贴", &[1, 2]),
    ("文件属性", &[1]),
    ("设置文件属性", &[1]),
    // 二进制读写：`读字节` 同样按路径参数校验。
    ("读字节", &[1]),
    ("下载文件", &[2]),
    // 词库自身操作类（resolveDicPath）。`执行词库文件` 现由 `lib/词库执行.n` 包装，
    // 实际守卫在其底层执行器方法 `创建执行.执行文件` 内以该名字调用。
    ("执行词库文件", &[1]),
];

/// 出网类内置函数 -> URL/主机参数下标。
const NET_FUNCS: &[(&str, usize)] = &[
    ("访问", 1),
    ("访问POST", 1),
    ("访问转发", 1),
    ("创建访问", 1),
    ("访问字节", 1),
    ("访问上传", 1),
    // `访问方法 <方法> <url> …`：URL 在第 2 个参数。
    ("访问方法", 2),
    // WebSocket 客户端与 DNS 解析同样属于出网能力。
    ("WS连接", 1),
    ("DNS解析", 1),
    ("下载文件", 1),
];

/// 从 URL 或 `host[:port]` 解析出主机与端口（缺省按 scheme 推断：https=443，其它=80）。
fn url_host_port(raw: &str) -> Option<(String, u16)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (scheme, rest) = match s.find("://") {
        Some(i) => (&s[..i], &s[i + 3..]),
        None => ("http", s),
    };
    // 去掉路径 / 查询 / 片段，得到 authority。
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    // 去掉 userinfo。
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    };
    if authority.starts_with('[') {
        // IPv6：[::1]:8080
        if let Some(end) = authority.find(']') {
            let host = &authority[1..end];
            let port = authority[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(default_port);
            return Some((host.to_string(), port));
        }
        return None;
    }
    match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => {
            let port = p.parse::<u16>().unwrap_or(default_port);
            Some((h.to_string(), port))
        }
        _ => Some((authority.to_string(), default_port)),
    }
}

/// 函数分发出统一守卫：仅当全局沙箱启用时生效（`check_path`/`check_net` 内部已判定启用状态）。
/// 命中拒绝时返回错误，由调用方（`interp.rs`）按普通函数报错处理。
pub fn guard_call(name: &str, inputs: &crate::inputs::Args) -> Result<()> {
    // O(1) 查表：仅高危函数名才需要进一步校验，普通函数直接放行。
    let Some((path_idxs, net_idx)) = GUARD_INDEX.get(name) else {
        return Ok(());
    };
    for &i in path_idxs.iter() {
        let raw = inputs.string(i);
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        if !check_path(Path::new(raw)) {
            return Err(EngineError::new(format!("沙箱模式禁止访问路径：{}", raw)));
        }
    }
    if let Some(i) = net_idx {
        let raw = inputs.string(*i);
        if let Some((host, port)) = url_host_port(&raw) {
            if !check_net(&host, port) {
                return Err(EngineError::new(format!(
                    "沙箱模式禁止访问网络地址：{}",
                    host
                )));
            }
        }
    }
    Ok(())
}

/// 路径/出网守卫合并索引：函数名 -> (路径参数下标, 出网参数下标)。
/// 替代每次调用的线性名扫描（原实现每次对约 30 个名字做字符串比较）。
static GUARD_INDEX: Lazy<HashMap<&'static str, (&'static [usize], Option<usize>)>> =
    Lazy::new(|| {
        const EMPTY: &[usize] = &[];
        let mut m: HashMap<&'static str, (&'static [usize], Option<usize>)> = HashMap::new();
        for (n, idxs) in PATH_FUNCS {
            m.entry(*n).or_insert((EMPTY, None)).0 = *idxs;
        }
        for (n, i) in NET_FUNCS {
            m.entry(*n).or_insert((EMPTY, None)).1 = Some(*i);
        }
        m
    });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_resolves_and_checks_each_ip() {
        // IP 字面量：内网段被拒、公网放行。
        assert!(!default_net_allowed("127.0.0.1", 80));
        assert!(!default_net_allowed("10.0.0.1", 80));
        assert!(!default_net_allowed("192.168.1.1", 80));
        assert!(!default_net_allowed("169.254.1.1", 80));
        assert!(default_net_allowed("8.8.8.8", 80));

        // 域名先解析为 IP 列表，再逐个用 `is_lan` 校验：localhost 解析出的（回环）地址应全部判为内网。
        let ips = resolve_ips("localhost", 80).expect("localhost 应可解析");
        assert!(!ips.is_empty(), "localhost 应至少解析出一个地址");
        assert!(
            ips.iter().all(|ip| is_lan(*ip)),
            "localhost 应解析为内网/回环地址，实际 {ips:?}"
        );
        assert!(!default_net_allowed("localhost", 80));

        // 沙箱启用时 `check_net` 走同一路径。
        let mut sb = Sandbox::new();
        sb.enable();
        assert!(!sb.check_net("127.0.0.1", 80));
        assert!(!sb.check_net("localhost", 80));
        assert!(sb.check_net("8.8.8.8", 80));

        // `check_lan_addr` 对域名同样解析后逐 IP 校验。
        assert!(check_lan_addr("localhost:80").is_err());
        assert!(check_lan_addr("8.8.8.8:80").is_ok());
    }
}
