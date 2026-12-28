use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;

use crate::base::error::{EngineError, Result};

pub const BLOCKED: &[&str] = &[
    "创建执行",
    "设置一键隔离",
    "执行网页词库",
    "执行网页词库文件",
    "执行词库函数",
    "执行PHP网页词库",
    "执行PHP网页词库文件",
    "调试执行",
    "调试会话",
    "创建终端",
    "创建Shell终端",
    "执行命令",
    "输入",
    "STOP",
    "重启",
    "设置自启动",
    "设置后台",
    "开启运行监听",
    "关闭运行监听",
    "清空运行监听",
    "添加定时任务",
    "删除定时任务",
    "定时任务列表",
    "创建WS",
    "注册WS",
    "创建服务器",
    "注册路由",
    "取消路由",
    "终止服务器",
    "设置Ngrok",
    "设置工作目录",
    "全局变量",
    "临时写",
    "回收库",
    "备份服务器",
    "监视目录",
    "注册机器人",
    "重载机器人",
    "机器人移除",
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
    "进程列表",
    "进程信息",
];

/// 函数名是否在内置高危名单内。
/// 仅用于远程包安全扫描提示的额外高风险函数：WS连接 在沙箱下不再硬禁用，
/// 改为与 创建访问 一样由「网络出」能力 + ALLOW_NET 管控；但扫描仍提示风险。
pub const SCAN_EXTRA: &[&str] = &["WS连接"];

pub fn is_blocked(name: &str) -> bool {
    BLOCKED.contains(&name)
}

/// 安全扫描使用的高危函数判定：沙箱拦截名单 + 仅扫描提示名单。
pub fn is_scanned_high_risk(name: &str) -> bool {
    is_blocked(name) || SCAN_EXTRA.contains(&name)
}

/// 按自定义黑白名单判断函数名是否被禁用（供 $创建执行$）： - allow 非空 → 白名单模式，仅允许 allow 内函数； - allow 为空且 block 非空 → 以 block 为准； - 两者皆空 → 回退内置高危名单。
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

static CALL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\$([^$\n]{0,200}?)\$").expect("callRe compile"));

/// 扫描词库内容，返回调用的内置高危函数名（去重、按名称排序）。
pub fn scan(content: &str) -> Vec<String> {
    let mut hit: HashSet<String> = HashSet::new();
    for line in content.split('\n') {
        // 行注释以 `//` 开始，但 `ws://` / `http://` 这类 URL 里的 `//` 不是注释。
        let bytes = line.as_bytes();
        let mut cut = line.len();
        for i in 0..bytes.len().saturating_sub(1) {
            if bytes[i] == b'/' && bytes[i + 1] == b'/' && (i == 0 || bytes[i - 1] != b':') {
                cut = i;
                break;
            }
        }
        let line = &line[..cut];
        for cap in CALL_RE.captures_iter(line) {
            if let Some(m) = cap.get(1) {
                let mut it = m.as_str().split_whitespace();
                if let Some(name) = it.next() {
                    if is_scanned_high_risk(name) {
                        hit.insert(name.to_string());
                    }
                }
            }
        }
    }
    let mut out: Vec<String> = hit.into_iter().collect();
    out.sort();
    out
}

#[derive(Clone, Debug, Default)]
pub struct Sandbox {
    pub allow_paths: Vec<String>,
    pub deny_paths: Vec<String>,
    pub allow_net: Vec<String>,
    pub deny_net: Vec<String>,
    pub enabled: bool,
}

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

    /// 关闭沙箱（关闭后 check_path/check_net 全部放行）。
    pub fn disable(&mut self) {
        self.enabled = false;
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

/// 默认策略下主机是否允许：IP 字面量直接判定；域名解析后要求所有 IP 均非内网， 否则拒绝。解析失败或结果为空按拒绝处理。
fn default_net_allowed(host: &str, port: u16) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !is_lan(ip);
    }
    match resolve_ips(host, port) {
        Ok(ips) if !ips.is_empty() => ips.iter().all(|ip| !is_lan(*ip)),
        _ => false,
    }
}

// 执行期沙箱继承标记：父词库或其调用方启用沙箱时，本次调用栈内新建/调用的所有词库都必须继承沙箱，
// 不允许通过执行器、网页词库、指针等派生执行把限制降级。
thread_local! {
    static INHERITED: Cell<bool> = const { Cell::new(false) };
    /// 派生执行的能力策略：即使全局沙箱关闭，执行器子词库也必须受到
    /// 文件范围与内网访问限制，不能只依赖可被脚本改写的函数黑名单。
    static INHERIT_POLICY: RefCell<Option<Sandbox>> = const { RefCell::new(None) };
    /// 执行器显式放行的额外能力：bit0 进程执行，bit1 高危内置。
    static EXEC_CAPS: Cell<u8> = const { Cell::new(0) };
}

/// 执行器默认能力：只允许应用目录/库目录，公网可访问但内网拒绝。
fn executor_policy() -> Sandbox {
    let mut sb = Sandbox::default();
    sb.enable();
    for root in [crate::base::paths::app_dir_path(), crate::base::paths::pkg_root()] {
        let s = root.to_string_lossy().to_string();
        if !s.is_empty() && !sb.allow_paths.contains(&s) {
            sb.allow_paths.push(s);
        }
    }
    sb
}

pub fn inherit_active() -> bool {
    INHERITED.with(|c| c.get())
}

/// 进入继承作用域；离开时恢复进入前的标记与能力策略。嵌套调用只升不降。
pub struct InheritGuard {
    prev: bool,
    prev_policy: Option<Option<Sandbox>>,
    /// 执行器内的能力子策略：全局策略为 Enforce 时随继承作用域一起压栈。
    /// 字段无需读取，靠 Drop 弹出，故以下划线命名。
    _cap: crate::security::capability::CapScope,
}

impl Drop for InheritGuard {
    fn drop(&mut self) {
        INHERITED.with(|c| c.set(self.prev));
        if let Some(prev) = self.prev_policy.take() {
            INHERIT_POLICY.with(|p| *p.borrow_mut() = prev);
        }
    }
}

pub fn enter_inherit(active: bool) -> InheritGuard {
    let prev = INHERITED.with(|c| c.get());
    let prev_policy = if active && !prev {
        let old = INHERIT_POLICY.with(|p| p.borrow_mut().replace(executor_policy()));
        Some(old)
    } else {
        None
    };
    INHERITED.with(|c| c.set(prev || active));
    let cap = crate::security::capability::enter_inherited();
    InheritGuard {
        prev,
        prev_policy,
        _cap: cap,
    }
}

/// 执行器显式放行进程执行 / 高危内置能力的线程作用域；嵌套只叠加。
pub struct ExecCapsGuard {
    prev: u8,
}

impl Drop for ExecCapsGuard {
    fn drop(&mut self) {
        EXEC_CAPS.with(|c| c.set(self.prev));
    }
}

/// 进入执行器能力放行作用域：沙箱开启时，词库可显式允许进程执行或高危内置。
pub fn enter_exec_caps(allow_process: bool, allow_caps: bool) -> ExecCapsGuard {
    let bits = (allow_process as u8) | ((allow_caps as u8) << 1);
    let prev = EXEC_CAPS.with(|c| {
        let p = c.get();
        c.set(p | bits);
        p
    });
    ExecCapsGuard { prev }
}

fn process_exec_allowed() -> bool {
    EXEC_CAPS.with(|c| c.get() & 1 != 0)
}

fn executor_caps_allowed() -> bool {
    EXEC_CAPS.with(|c| c.get() & 2 != 0)
}

/// 当前线程的派生执行策略（如执行器沙箱）。
fn inherited_policy() -> Option<Sandbox> {
    INHERIT_POLICY.with(|p| p.borrow().clone())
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

/// 是否有任何沙箱生效（全局或派生执行器）。
pub fn active() -> bool {
    current().enabled || inherit_active()
}

/// 按全局变量里的运行期设置重建全局沙箱；Engine 启动与 `$全局变量$` 写入共用。
pub fn apply_global_from_runtime() {
    if crate::host::settings::disable_sandbox() {
        disable();
        return;
    }
    let mut sb = Sandbox::default();
    sb.enable();
    let base = crate::base::paths::app_dir_path();
    sb.allow_paths.push(base.to_string_lossy().to_string());
    // 程序目录下的 pkg/ 是库的安装根：库初始化与升级会写 `%库目录%`。
    let pkg_root = crate::base::paths::pkg_root();
    if !pkg_root.as_os_str().is_empty() {
        sb.allow_paths.push(pkg_root.to_string_lossy().to_string());
    }
    for p in crate::host::settings::allow_paths() {
        let p = p.trim();
        if !p.is_empty() {
            sb.allow_paths.push(p.to_string());
        }
    }
    for h in crate::host::settings::allow_net() {
        let h = h.trim();
        if !h.is_empty() {
            sb.allow_net.push(h.to_string());
        }
    }
    set_sandbox(sb);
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

/// 路径是否允许访问（全局策略与当前派生执行策略同时满足）。
pub fn check_path(p: &Path) -> bool {
    if !global().lock().unwrap().check_path(p) {
        return false;
    }
    match inherited_policy() {
        Some(sb) if !sb.check_path(p) => false,
        _ => true,
    }
}

/// 网络地址是否允许访问（全局策略与当前派生执行策略同时满足）。
pub fn check_net(host: &str, port: u16) -> bool {
    if !global().lock().unwrap().check_net(host, port) {
        return false;
    }
    match inherited_policy() {
        Some(sb) if !sb.check_net(host, port) => false,
        _ => true,
    }
}

/// 判断 IP 是否属于需要禁止的内网/本机范围： 私有段（10/8、172.16/12、192.168/16、fc00::/7）、回环、未指定、 链路本地（169.254/16、fe80::/10）以及多播。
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
                // 运营商级 NAT、基准测试网段、文档/保留网段也都不应被当作公网目标。
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        }
        IpAddr::V6(v6) => {
            // IPv4-mapped（::ffff:127.0.0.1）、NAT64（64:ff9b::/96）与 6to4 内嵌的
            // IPv4 地址必须先按 IPv4 规则判断，否则可绕过内网限制直连回环/私网。
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_lan(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            if seg[0] == 0x0064
                && seg[1] == 0xff9b
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0
            {
                let o = [
                    (seg[6] >> 8) as u8,
                    (seg[6] & 0xff) as u8,
                    (seg[7] >> 8) as u8,
                    (seg[7] & 0xff) as u8,
                ];
                return is_lan(IpAddr::V4(std::net::Ipv4Addr::from(o)));
            }
            // 6to4（2002:V4ADDR::/48）的前 32 位直接内嵌 IPv4，同样需要按 IPv4 判断。
            if seg[0] == 0x2002 {
                let o = [
                    (seg[1] >> 8) as u8,
                    (seg[1] & 0xff) as u8,
                    (seg[2] >> 8) as u8,
                    (seg[2] & 0xff) as u8,
                ];
                return is_lan(IpAddr::V4(std::net::Ipv4Addr::from(o)));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
        }
    }
}

/// 校验目标地址（host 或 host:port）是否指向内网，命中返回错误。
pub fn check_lan_addr(addr: &str) -> Result<()> {
    let addr = addr.trim();
    if addr.is_empty() {
        return Err(EngineError::new("目标地址为空"));
    }
    // 接受完整 URL（创建访问/发送 直接传 URL），先拆成 host:port 再按地址规则判断。
    let normalized;
    let addr = if addr.contains("://") {
        match url_host_port(addr) {
            Some((host, port)) => {
                normalized = format!("{}:{}", host, port);
                normalized.as_str()
            }
            None => return Err(EngineError::new(format!("沙箱模式无法解析目标地址 {addr}"))),
        }
    } else {
        addr
    };
    if let Ok(ip) = addr.parse::<IpAddr>() {
        return if is_lan(ip) { Err(lan_err(ip)) } else { Ok(()) };
    }
    let (host, port) = split_host_port(addr);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if is_lan(ip) { Err(lan_err(ip)) } else { Ok(()) };
    }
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

/// 拆分 host:port / [v6]:port / 裸 host（无端口时 port 记为 0）。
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

/// 规范化路径：优先解析符号链接并绝对化（canonicalize）。
///
/// 相对路径按数据目录解析，与 `$读文件` / `$写文件` 等内置函数保持一致；
/// 数据目录即进程当前工作目录。
pub(crate) fn normalize_path(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        crate::base::paths::app_dir_path().join(p)
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return strip_verbatim(c);
    }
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

/// 词法规范化：消除 . 与 ..（不改动文件系统）。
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
pub(crate) fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if cfg!(windows) {
        s.replace('/', "\\").to_ascii_lowercase()
    } else {
        s
    }
}

/// path 是否等于或位于 prefix 目录之下（按路径分隔符边界比较）。
pub(crate) fn path_prefix_match(path: &str, prefix: &str) -> bool {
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

/// 名单项是否匹配目标地址。名单项可为 host 或 host:port。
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

pub(crate) const PATH_FUNCS: &[(&str, &[usize])] = &[
    ("读", &[1]),
    ("写", &[1]),
    ("读写", &[1]),
    ("写文件", &[1]),
    ("追加写文件", &[1]),
    ("读文件", &[1]),
    ("读文件_随机一行", &[1]),
    ("读文件_行数", &[1]),
    ("读文件行", &[1]),
    ("读文件范围", &[1]),
    ("读文件MD5", &[1]),
    ("读文件SHA256", &[1]),
    ("读文件SHA512", &[1]),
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
    ("读字节", &[1]),
    ("程序信息", &[1]),
    ("打开文件", &[1]),
    ("下载文件", &[2]),
    ("执行词库文件", &[1, 3]),
    // 创建mysql 的第 5 参是可选根证书路径；第 3 参主机由 NET_FUNCS 校验。
    ("创建mysql", &[5]),
    ("加载证书", &[1, 2]),
    ("加载域名证书", &[2, 3]),
    ("设置客户端证书", &[1]),
    ("追加字节", &[1]),
    ("解压", &[1, 2]),
    ("全部解压", &[1]),
    ("输出文件", &[1]),
    ("输出静态", &[1]),
    ("写图片", &[1]),
    ("读图片", &[1]),
    ("打开sqlite", &[1]),
    ("打开数据库", &[2]),
    ("执行词库函数", &[1]),
    ("执行网页词库文件", &[1]),
    ("读配置", &[1]),
    ("写配置", &[1]),
    ("配置值", &[1]),
    ("配置节", &[1]),
    ("校验配置", &[1]),
    ("配置密钥", &[1]),
    ("清理临时目录", &[1]),
    ("加文件锁", &[1]),
];

pub(crate) const PROCESS_EXEC: &[&str] = &[
    "启动进程",
    "结束进程",
    "执行命令",
    "创建终端",
    "创建Shell终端",
    "PHP",
    "Python",
    "执行DEX",
    "Shizuku执行",
];

pub(crate) const NET_FUNCS: &[(&str, usize)] = &[
    ("访问", 1),
    ("访问POST", 1),
    ("访问转发", 1),
    ("创建访问", 1),
    ("访问上传", 1),
    ("访问方法", 2),
    ("WS连接", 1),
    ("DNS解析", 1),
    ("下载文件", 1),
    ("创建mysql", 3),
    // MongoDB：连接地址是 URI，第 1 参按网络地址校验。
    ("创建mongodb", 1),
    // Redis：地址（host[:port] 或 redis:// URI）按网络地址校验。
    ("创建redis", 1),
    // 腾讯接口 的第 3 参是 host，.调用 时按该 host 发起 HTTPS 请求。
    ("腾讯接口", 3),
];

/// 从 URL 或 host[:port] 解析出主机与端口（缺省按 scheme 推断：https=443，其它=80）。
pub(crate) fn url_host_port(raw: &str) -> Option<(String, u16)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (scheme, rest) = match s.find("://") {
        Some(i) => (&s[..i], &s[i + 3..]),
        None => ("http", s),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => 443,
        "mongodb" | "mongodb+srv" => 27017,
        "redis" | "rediss" => 6379,
        _ => 80,
    };
    if authority.starts_with('[') {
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

/// SQLite 内存数据库标记（不是文件路径）。
pub(crate) fn is_memory_database_path(raw: &str) -> bool {
    raw.eq_ignore_ascii_case(":内存:") || raw.eq_ignore_ascii_case(":memory:")
}

/// MongoDB 打开函数的连接地址：`创建mongodb 地址` 或 `打开数据库 "mongodb" 地址`。
///
/// 返回 Some 表示这个调用应按网络地址（URI）校验，而不是按文件路径。
pub(crate) fn mongo_open_uri(name: &str, inputs: &crate::runtime::core::inputs::Args) -> Option<String> {
    if name == "创建mongodb" {
        return Some(inputs.string(1));
    }
    if name == "打开数据库" {
        let kind = inputs.string(1).trim().to_ascii_lowercase();
        if kind == "mongodb" || kind == "mongo" {
            return Some(inputs.string(2));
        }
    }
    None
}

/// Redis 打开函数的连接地址：`创建redis 地址` 或 `打开数据库 "redis" 地址`。
///
/// 返回 Some 表示这个调用应按网络地址校验，而不是按文件路径。
pub(crate) fn redis_open_addr(name: &str, inputs: &crate::runtime::core::inputs::Args) -> Option<String> {
    if name == "创建redis" {
        return Some(inputs.string(1));
    }
    if name == "打开数据库" {
        let kind = inputs.string(1).trim().to_ascii_lowercase();
        if kind == "redis" {
            return Some(inputs.string(2));
        }
    }
    None
}

/// 供原生类方法使用的路径守卫：原生类方法不经过函数名分发表，必须显式调用。
/// 空路径按「未提供」跳过；未启用沙箱时放行。
pub fn guard_path_arg(raw: &str) -> Result<()> {
    let raw = raw.trim();
    if raw.is_empty() || !active() {
        return Ok(());
    }
    if check_path(Path::new(raw)) {
        Ok(())
    } else {
        Err(EngineError::new(format!("沙箱模式禁止访问路径：{}", raw)))
    }
}

/// 供原生类方法使用的网络守卫：接受 URL 或 host[:port]，按全局与派生策略校验。
/// 空地址按「未提供」跳过；未启用沙箱时放行；无法解析的非空地址按拒绝处理。
pub fn guard_net_arg(raw: &str) -> Result<()> {
    if !active() {
        return Ok(());
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let Some((host, port)) = url_host_port(raw) else {
        return Err(EngineError::new(format!(
            "沙箱模式无法解析网络地址：{}",
            raw
        )));
    };
    if check_net(&host, port) {
        Ok(())
    } else {
        Err(EngineError::new(format!(
            "沙箱模式禁止访问网络地址：{}",
            host
        )))
    }
}

/// 原生类方法与构造函数的统一守卫分类。
///
/// 原生类方法不经过函数名分发表（GUARD_INDEX），过去依赖每个方法在处理参数前
/// 手写 guard_path_arg；一旦新增方法漏写就会绕过沙箱。此表由
/// [`guard_native`] 统一执行，未登记的方法按拒绝处理（fail closed）。
#[derive(Debug, Clone, Copy)]
pub enum NativeGuard {
    /// 这些参数下标是文件/目录路径。
    Path(&'static [usize]),
    /// 这些参数下标是 URL 或 host[:port]。
    Net(&'static [usize]),
    /// 同时包含路径参数与网络参数。
    PathAndNet {
        path: &'static [usize],
        net: &'static [usize],
    },
    /// 会拉起外部进程，是否放行由执行器 `设置进程执行` 决定。
    Process,
    /// SQLite 等数据库路径参数；`:内存:` / `:memory:` 不按文件检查。
    DbPath(usize),
    /// 没有文件/网络/进程能力。
    None,
}

/// 一条原生方法登记：参数名用于自检（文档化参数含义），guard 用于实际校验。
#[derive(Debug, Clone, Copy)]
pub struct NativeMethodSpec {
    pub class: &'static str,
    pub method: &'static str,
    pub params: &'static [&'static str],
    pub guard: NativeGuard,
}

/// 当前所有注入原生类的方法登记表（类名 + 方法名唯一定位）。
///
/// 新增注入类或方法时必须同步补表，否则 `guard_native` 会按「未知原生方法」拒绝；
/// `tests/native_class_guard.rs` 的自检测试会遍历 injected_classes() 校验完整性。
static NATIVE_METHODS: &[NativeMethodSpec] = &[
    // ZIP工具：实例由 $打开压缩文件$ 构造，方法通过实例里的路径操作。
    NativeMethodSpec {
        class: "ZIP工具",
        method: "new",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "写",
        params: &["本地路径", "条目名"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "写文本",
        params: &["条目名", "内容"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "读",
        params: &["条目名"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "列表",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "信息",
        params: &["条目名"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "解压",
        params: &["条目名", "目标目录"],
        guard: NativeGuard::Path(&[1]),
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "全部解压",
        params: &["目标目录"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "测试",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "删除",
        params: &["条目名"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "ZIP工具",
        method: "关闭",
        params: &[],
        guard: NativeGuard::None,
    },
    // 文件：打开后通过句柄读写，只有构造函数带路径参数。
    NativeMethodSpec {
        class: "文件",
        method: "new",
        params: &["路径", "模式"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "文件",
        method: "读",
        params: &["字节数"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "读行",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "读行集",
        params: &["行数"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "写",
        params: &["数据"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "写行",
        params: &["数据"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "追加",
        params: &["数据"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "定位",
        params: &["位置"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "位置",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "大小",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "截断",
        params: &["长度"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "刷新",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "关闭",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "已关闭",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "路径",
        params: &[],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "文件",
        method: "模式",
        params: &[],
        guard: NativeGuard::None,
    },
    // ZIP：全部是直接传 ZIP 路径的一次性操作。
    NativeMethodSpec {
        class: "ZIP",
        method: "new",
        params: &["zip路径"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "压缩",
        params: &["源目录", "目标zip"],
        guard: NativeGuard::Path(&[0, 1]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "解压",
        params: &["zip路径", "目标目录"],
        guard: NativeGuard::Path(&[0, 1]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "添加",
        params: &["zip路径", "源路径", "条目名"],
        guard: NativeGuard::Path(&[0, 1]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "写入",
        params: &["zip路径", "条目名", "内容"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "读取",
        params: &["zip路径", "条目名"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "解压条目",
        params: &["zip路径", "条目名", "目标目录"],
        guard: NativeGuard::Path(&[0, 2]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "列表",
        params: &["zip路径"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "信息",
        params: &["zip路径", "条目名"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "测试",
        params: &["zip路径"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "重置",
        params: &["zip路径"],
        guard: NativeGuard::Path(&[0]),
    },
    NativeMethodSpec {
        class: "ZIP",
        method: "删除",
        params: &["zip路径", "条目名"],
        guard: NativeGuard::Path(&[0]),
    },
    // 机器人：第 4 个参数是管理员词库路径（重载/停止/沙箱都从该词库执行）。
    NativeMethodSpec {
        class: "机器人",
        method: "注册",
        params: &["平台", "账号", "运行", "管理员词库"],
        guard: NativeGuard::Path(&[3]),
    },
    NativeMethodSpec {
        class: "机器人",
        method: "状态",
        params: &["平台", "账号", "运行", "状态", "信息", "扩展"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "机器人",
        method: "移除",
        params: &["平台", "账号"],
        guard: NativeGuard::None,
    },
    // 事件：监听可以直接传词库路径或指针（指针不是路径，函数层已按值传递）。
    NativeMethodSpec {
        class: "事件",
        method: "监听",
        params: &["事件名", "词库路径", "触发词"],
        guard: NativeGuard::Path(&[1]),
    },
    NativeMethodSpec {
        class: "事件",
        method: "发送",
        params: &["事件名", "数据"],
        guard: NativeGuard::None,
    },
    NativeMethodSpec {
        class: "事件",
        method: "取消",
        params: &["事件名"],
        guard: NativeGuard::None,
    },
    // 输出：只写标准输出，不碰文件 / 网络 / 进程。
    NativeMethodSpec {
        class: "输出",
        method: "打印",
        params: &[],
        guard: NativeGuard::None,
    },
    // 词库函数：读取词库文件并列出函数。
    NativeMethodSpec {
        class: "词库函数",
        method: "列表",
        params: &["词库路径"],
        guard: NativeGuard::Path(&[0]),
    },
];

/// 全部原生方法登记（供自检测试与文档生成）。
pub fn native_methods() -> &'static [NativeMethodSpec] {
    NATIVE_METHODS
}

/// 按类名与方法名查登记。
pub fn native_method_spec(class: &str, method: &str) -> Option<&'static NativeMethodSpec> {
    NATIVE_METHODS
        .iter()
        .find(|s| s.class == class && s.method == method)
}

/// 是否为已登记的原生类（只按类名判断，允许 new 等未在方法表中的入口）。
pub fn is_native_class(class: &str) -> bool {
    NATIVE_METHODS.iter().any(|s| s.class == class)
}

/// 原生方法/构造函数统一守卫。
///
/// `args` 是去掉方法名后的 0 基参数（已求值的字符串；非字符串值为空串）。
/// 未登记的方法一律拒绝：新增原生方法若忘记补表，会在这里暴露而不是静默放行。
pub fn guard_native(class: &str, method: &str, args: &[String]) -> Result<()> {
    let Some(spec) = native_method_spec(class, method) else {
        return Err(EngineError::new(format!(
            "未知原生方法：{}.{}（未在原生方法守卫表登记）",
            class, method
        )));
    };
    // 资源级能力先于旧的路径/网络/进程守卫；Legacy 模式在内部直接放行。
    crate::security::capability::guard_native_cap(class, method, &spec.guard, args)?;
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match spec.guard {
        NativeGuard::Path(idxs) => {
            for &i in idxs {
                guard_path_arg(arg(i))?;
            }
        }
        NativeGuard::Net(idxs) => {
            for &i in idxs {
                guard_net_arg(arg(i))?;
            }
        }
        NativeGuard::PathAndNet { path, net } => {
            for &i in path {
                guard_path_arg(arg(i))?;
            }
            for &i in net {
                guard_net_arg(arg(i))?;
            }
        }
        NativeGuard::Process => {
            if (current().enabled || inherit_active()) && !process_exec_allowed() {
                return Err(EngineError::new(format!(
                    "沙箱模式禁止启动外部进程：{}.{}（如确需使用请在执行器上调用 设置进程执行 true）",
                    class, method
                )));
            }
        }
        NativeGuard::DbPath(i) => {
            let raw = arg(i).trim();
            if raw.is_empty() || is_memory_database_path(raw) {
                return Ok(());
            }
            guard_path_arg(raw)?;
        }
        NativeGuard::None => {}
    }
    Ok(())
}

/// 函数分发出统一守卫：仅当全局沙箱启用时生效（check_path/check_net 内部已判定启用状态）。
pub fn guard_call(name: &str, inputs: &crate::runtime::core::inputs::Args) -> Result<()> {
    // 资源级能力先于旧的沙箱黑白名单；Legacy 模式在内部直接放行，行为与旧版一致。
    crate::security::capability::guard_builtin(name, inputs)?;
    // 执行器（派生执行）里的高危能力不能被脚本通过 删除禁用函数/允许函数 重新打开：
    // 这里是能力层兜底，优先于词库级黑白名单。
    if inherited_policy().is_some() && is_blocked(name) && !executor_caps_allowed() {
        return Err(EngineError::new(format!(
            "执行器沙箱禁止调用高危能力：{}（如确需使用请在执行器上调用 设置高危能力 true）",
            name
        )));
    }
    // 拉起子进程的内置函数没有「安全的参数形态」：即使文件/网络白名单通过，
    // 也等于把宿主权限交给脚本。默认拒绝，确有需要时由词库在执行器上显式放行。
    if (current().enabled || inherit_active())
        && PROCESS_EXEC.contains(&name)
        && !process_exec_allowed()
    {
        return Err(EngineError::new(format!(
            "沙箱模式禁止启动外部进程：{}（如确需使用请在执行器上调用 设置进程执行 true）",
            name
        )));
    }
    let Some((path_idxs, net_idx)) = GUARD_INDEX.get(name) else {
        return Ok(());
    };
    let mongo_uri = mongo_open_uri(name, inputs);
    let redis_addr = redis_open_addr(name, inputs);
    // MongoDB / Redis 的「路径」参数实际是连接地址，交给下面的网络校验。
    if mongo_uri.is_none() && redis_addr.is_none() {
        for &i in path_idxs.iter() {
            // `@/` 按当前词库资源根展开后再校验，避免被当成字面量相对路径拒绝。
            let expanded = crate::builtins::expand_at_path(&inputs.string(i));
            let raw = expanded.trim();
            if raw.is_empty() {
                continue;
            }
            // SQLite 的内存数据库不是文件路径，不能按路径白名单拦截。
            if matches!(name, "打开sqlite" | "打开数据库") && is_memory_database_path(raw) {
                continue;
            }
            if !check_path(Path::new(raw)) {
                return Err(EngineError::new(format!("沙箱模式禁止访问路径：{}", raw)));
            }
        }
    }
    if let Some(raw) = mongo_uri.as_deref().or(redis_addr.as_deref()) {
        let raw = raw.trim();
        if !raw.is_empty() {
            let lookup = if !raw.contains("://") && mongo_uri.is_none() {
                format!("redis://{raw}")
            } else {
                raw.to_string()
            };
            if let Some((host, port)) = url_host_port(&lookup) {
                if !check_net(&host, port) {
                    return Err(EngineError::new(format!(
                        "沙箱模式禁止访问网络地址：{}",
                        host
                    )));
                }
            }
        }
    } else if let Some(i) = net_idx {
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
        assert!(!default_net_allowed("127.0.0.1", 80));
        assert!(!default_net_allowed("10.0.0.1", 80));
        assert!(!default_net_allowed("192.168.1.1", 80));
        assert!(!default_net_allowed("169.254.1.1", 80));
        assert!(default_net_allowed("8.8.8.8", 80));

        let ips = resolve_ips("localhost", 80).expect("localhost 应可解析");
        assert!(!ips.is_empty(), "localhost 应至少解析出一个地址");
        assert!(
            ips.iter().all(|ip| is_lan(*ip)),
            "localhost 应解析为内网/回环地址，实际 {ips:?}"
        );
        assert!(!default_net_allowed("localhost", 80));

        let mut sb = Sandbox::new();
        sb.enable();
        assert!(!sb.check_net("127.0.0.1", 80));
        assert!(!sb.check_net("localhost", 80));
        assert!(sb.check_net("8.8.8.8", 80));

        assert!(check_lan_addr("localhost:80").is_err());
        assert!(check_lan_addr("8.8.8.8:80").is_ok());
        // 创建访问/发送 直接传完整 URL，也要能拆出 host:port 再判断。
        assert!(check_lan_addr("http://127.0.0.1:8080/x").is_err());
        assert!(check_lan_addr("http://8.8.8.8/x").is_ok());
    }

    #[test]
    fn guard_net_arg_rejects_lan_and_malformed() {
        let _scope = enter_inherit(true);
        assert!(guard_net_arg("http://127.0.0.1:8080/x").is_err());
        assert!(guard_net_arg("http://[::1]:8080/x").is_err());
        assert!(guard_net_arg("http://8.8.8.8/x").is_ok());
        assert!(
            guard_net_arg("http://").is_err(),
            "无法解析的地址应按拒绝处理"
        );
    }

    #[test]
    fn executor_cannot_reopen_blocked_capabilities() {
        let _scope = enter_inherit(true);
        let args = crate::runtime::core::inputs::Args {
            list: vec![crate::runtime::core::value::Value::Null],
        };
        assert!(guard_call("定时任务列表", &args).is_err());
        assert!(guard_call("回收站", &args).is_err());
        // 普通函数不受影响。
        assert!(guard_call("计算", &args).is_ok());
    }

    #[test]
    fn open_database_path_is_checked() {
        let _scope = enter_inherit(true);
        let outside =
            std::env::temp_dir().join(format!("nebula_db_guard_{}.db", std::process::id()));
        let args = crate::runtime::core::inputs::Args {
            list: vec![
                crate::runtime::core::value::Value::Str("打开数据库".to_string()),
                crate::runtime::core::value::Value::Str("sqlite".to_string()),
                crate::runtime::core::value::Value::Str(outside.to_string_lossy().into_owned()),
            ],
        };
        assert!(guard_call("打开数据库", &args).is_err());
    }

    #[test]
    fn memory_database_path_is_not_checked_as_file() {
        let _scope = enter_inherit(true);
        let args = crate::runtime::core::inputs::Args {
            list: vec![
                crate::runtime::core::value::Value::Str("打开数据库".to_string()),
                crate::runtime::core::value::Value::Str("sqlite".to_string()),
                crate::runtime::core::value::Value::Str(":内存:".to_string()),
            ],
        };
        assert!(guard_call("打开数据库", &args).is_ok());
    }

    #[test]
    fn is_lan_blocks_ipv4_mapped_and_special_ranges() {
        // IPv4-mapped IPv6 与 NAT64 会让同一个内网地址以 IPv6 字面量出现。
        for host in [
            "::ffff:127.0.0.1",
            "::ffff:7f00:1",
            "64:ff9b::7f00:1",
            "100.64.0.1",
            "198.18.0.1",
            "192.0.0.1",
            "10.0.0.1",
            "169.254.1.1",
            "fd00::1",
            "fe80::1",
        ] {
            let ip: std::net::IpAddr = host.parse().unwrap();
            assert!(is_lan(ip), "内网地址未被拦截：{host}");
        }
        for host in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            let ip: std::net::IpAddr = host.parse().unwrap();
            assert!(!is_lan(ip), "公网地址被误判为内网：{host}");
        }
    }

    #[test]
    fn ws_connect_is_net_guarded_not_hard_blocked() {
        // WS连接 不再进沙箱硬禁用名单：由「网络出」能力 + ALLOW_NET 校验；
        // 远程包安全扫描仍把它作为高风险调用提示。
        assert!(!is_blocked("WS连接"));
        assert!(is_scanned_high_risk("WS连接"));
        assert!(NET_FUNCS.iter().any(|(n, _)| *n == "WS连接"));
        let hits = scan("\n[f]main\nW:$WS连接 ws://127.0.0.1:9222/devtools/browser/x$\n");
        assert!(hits.iter().any(|n| n == "WS连接"), "扫描应提示 WS连接：{hits:?}");
    }
}
