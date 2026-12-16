use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::chunked::{self, ChunkError};
use crate::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use crate::ws;

/// HTTP/2 服务端实现（TLS ALPN `h2` 与明文 h2c）；作为子模块以复用本模块的请求管线。
#[path = "httpd_h2.rs"]
mod h2serve;

/// WebSocket over TLS：拆分的同步读写适配器。
#[path = "wss.rs"]
mod wss;

/// 请求体默认上限：1MB。取自 crate::settings::HTTP_MAX_BODY_BYTES，可用服务器对象方法覆盖。
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
/// 单请求体配置上限：64MB。再大的上传应走流式/对象存储，不在内存中一次性读取。
pub const MAX_CONFIGURED_BODY_BYTES: usize = 64 * 1024 * 1024;
const CONN_TIMEOUT: Duration = Duration::from_secs(30);
/// 单个来源 IP 默认同时连接上限；0 表示不限制。
pub const DEFAULT_MAX_CONNS_PER_IP: usize = 64;
/// 单个来源 IP 连接上限的可配置最大值。
pub const MAX_CONFIGURED_CONNS_PER_IP: usize = 4096;
static ACTIVE_CONNS: AtomicUsize = AtomicUsize::new(0);
static CONNS_BY_IP: OnceLock<Mutex<HashMap<IpAddr, usize>>> = OnceLock::new();
static HALF_OPEN_BY_IP: OnceLock<Mutex<HashMap<IpAddr, usize>>> = OnceLock::new();
static REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);
static RESPONSES_2XX: AtomicU64 = AtomicU64::new(0);
static RESPONSES_3XX: AtomicU64 = AtomicU64::new(0);
static RESPONSES_4XX: AtomicU64 = AtomicU64::new(0);
static RESPONSES_5XX: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(true);
static STARTED: OnceLock<Instant> = OnceLock::new();

/// 设置就绪状态：`/readyz` 返回 200（就绪）或 503（未就绪）。
pub fn set_ready(ready: bool) {
    READY.store(ready, Ordering::SeqCst);
}

/// 当前就绪状态。
pub fn is_ready() -> bool {
    READY.load(Ordering::SeqCst)
}

fn count_response(status: u16) {
    let counter = match status {
        200..=299 => &RESPONSES_2XX,
        300..=399 => &RESPONSES_3XX,
        400..=499 => &RESPONSES_4XX,
        _ => &RESPONSES_5XX,
    };
    counter.fetch_add(1, Ordering::Relaxed);
}

fn uptime_seconds() -> u64 {
    STARTED.get_or_init(Instant::now).elapsed().as_secs()
}

/// Prometheus 文本格式的基础运行指标。
pub fn metrics_text() -> String {
    let total = REQUESTS_TOTAL.load(Ordering::Relaxed);
    let c2 = RESPONSES_2XX.load(Ordering::Relaxed);
    let c3 = RESPONSES_3XX.load(Ordering::Relaxed);
    let c4 = RESPONSES_4XX.load(Ordering::Relaxed);
    let c5 = RESPONSES_5XX.load(Ordering::Relaxed);
    let ready = if is_ready() { 1 } else { 0 };
    format!(
        "# HELP nebula_http_requests_total Total HTTP requests handled.\n\
# TYPE nebula_http_requests_total counter\n\
nebula_http_requests_total {total}\n\
# HELP nebula_http_responses_total HTTP responses by status class.\n\
# TYPE nebula_http_responses_total counter\n\
nebula_http_responses_total{{class=\"2xx\"}} {c2}\n\
nebula_http_responses_total{{class=\"3xx\"}} {c3}\n\
nebula_http_responses_total{{class=\"4xx\"}} {c4}\n\
nebula_http_responses_total{{class=\"5xx\"}} {c5}\n\
# HELP nebula_http_active_connections Current accepted TCP connections.\n\
# TYPE nebula_http_active_connections gauge\n\
nebula_http_active_connections {}\n\
# HELP nebula_uptime_seconds Process uptime in seconds.\n\
# TYPE nebula_uptime_seconds gauge\n\
nebula_uptime_seconds {}\n\
# HELP nebula_ready Whether the application is ready.\n\
# TYPE nebula_ready gauge\n\
nebula_ready {ready}\n\
# HELP nebula_build_info Build information.\n\
# TYPE nebula_build_info gauge\n\
nebula_build_info{{version=\"{}\"}} 1\n",
        ACTIVE_CONNS.load(Ordering::Relaxed),
        uptime_seconds(),
        env!("CARGO_PKG_VERSION")
    )
}

fn metrics_public() -> bool {
    crate::settings::bool_of("METRICS_PUBLIC", crate::settings::METRICS_PUBLIC)
}

fn remote_is_loopback(remote: &str) -> bool {
    let trimmed = remote.trim();
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    let host = trimmed
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(trimmed)
        .trim_start_matches('[')
        .trim_end_matches(']');
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// 内置运维端点：`/healthz`、`/readyz`、`/metrics`。
/// 用户注册的同路径路由优先，命中路由时不会走到这里。
fn health_endpoint(req: &HttpRequest, server: &HttpServer) -> Option<HttpResponse> {
    let is_metrics = req.path == "/metrics";
    if !matches!(req.path.as_str(), "/healthz" | "/readyz" | "/metrics") {
        return None;
    }
    if !req.method.eq_ignore_ascii_case("GET") && !req.method.eq_ignore_ascii_case("HEAD") {
        let mut resp = HttpResponse::text("method not allowed");
        resp.status = 405;
        set_response_header("Allow", "GET, HEAD");
        return Some(resp);
    }
    if is_metrics && !metrics_allowed(req, server) {
        let mut resp = HttpResponse::text("forbidden");
        resp.status = 403;
        return Some(resp);
    }
    if is_metrics {
        let mut resp = HttpResponse::text(metrics_text());
        resp.content_type = "text/plain; version=0.0.4; charset=utf-8".to_string();
        return Some(resp);
    }
    if req.path == "/readyz" {
        if is_ready() {
            return Some(HttpResponse::text("ready\n"));
        }
        let mut resp = HttpResponse::text("not ready\n");
        resp.status = 503;
        return Some(resp);
    }
    Some(HttpResponse::text("ok\n"))
}

/// `/metrics` 是否可访问。
///
/// 除回环白名单外还要求请求没有携带任何转发头：反代把远端折叠成 127.0.0.1 时，
/// 不能仅凭 remote_addr 就当成回环；配置了 `METRICS_TOKEN` 时还必须校验令牌。
fn metrics_allowed(req: &HttpRequest, server: &HttpServer) -> bool {
    if let Some(expected) =
        crate::settings::text_of("METRICS_TOKEN", crate::settings::METRICS_TOKEN)
    {
        let given = req
            .headers
            .get("x-metrics-token")
            .map(|v| v.trim().to_string())
            .or_else(|| {
                req.headers.get("authorization").and_then(|v| {
                    v.trim()
                        .strip_prefix("Bearer ")
                        .or_else(|| v.trim().strip_prefix("bearer "))
                        .map(|t| t.trim().to_string())
                })
            });
        return given
            .map(|g| ct_eq_bytes(expected.as_bytes(), g.as_bytes()))
            .unwrap_or(false);
    }
    if metrics_public() {
        return true;
    }
    // 只要出现转发头，就说明请求很可能来自反代；此时回环地址不代表真实客户端。
    let proxied = req.headers.contains_key("x-forwarded-for")
        || req.headers.contains_key("x-real-ip")
        || req.headers.contains_key("forwarded");
    if proxied && !proxy_trust_enabled(server) {
        return false;
    }
    remote_is_loopback(&req.remote_addr)
}

/// 定长比较，避免令牌校验被时间侧信道区分。
fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn conns_by_ip() -> &'static Mutex<HashMap<IpAddr, usize>> {
    CONNS_BY_IP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 把 IPv4-mapped IPv6 归一成 IPv4，避免同一来源用两种写法绕过每 IP 上限。
fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

/// 单条转发地址文本的最大长度；合法 IP 文本远小于该值，超长直接忽略。
const MAX_FORWARDED_ENTRY_LEN: usize = 64;
/// 单次请求最多解析的转发地址个数，避免超长头拖慢连接处理。
const MAX_FORWARDED_HOPS: usize = 32;

/// 一个可信代理来源：精确地址视为前缀拉满的网段。
#[derive(Clone, Copy, Debug)]
struct TrustedNet {
    base: IpAddr,
    prefix: u8,
}

fn ip_bits(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// 把地址按前缀清零主机位；调用方保证 `prefix <= ip_bits(ip)`。
fn mask_ip(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask))
        }
        IpAddr::V6(v6) => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask))
        }
    }
}

impl TrustedNet {
    /// 解析 `IP` 或 `IP/前缀`；畸形写法返回 `None`，按“不信任”处理。
    fn parse(raw: &str) -> Option<TrustedNet> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let (addr_text, prefix_text) = match raw.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (raw, None),
        };
        let addr = addr_text.parse::<IpAddr>().ok()?;
        let prefix = match prefix_text {
            None => ip_bits(addr),
            Some(text) => {
                if text.is_empty() || text.len() > 3 || !text.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                text.parse::<u8>().ok()?
            }
        };
        if prefix > ip_bits(addr) {
            return None;
        }
        // IPv4-mapped IPv6 先归一成 IPv4；前缀按 96 位偏移换算，保持与归一后的地址可比。
        let (ip, prefix) = match (addr, canonical_ip(addr)) {
            (IpAddr::V6(_), IpAddr::V4(v4)) => (IpAddr::V4(v4), prefix.checked_sub(96)?),
            (_, canonical) => (canonical, prefix),
        };
        Some(TrustedNet {
            base: mask_ip(ip, prefix),
            prefix,
        })
    }

    fn contains(&self, candidate: IpAddr) -> bool {
        let candidate = canonical_ip(candidate);
        match (self.base, candidate) {
            (IpAddr::V4(base), IpAddr::V4(candidate)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - self.prefix)
                };
                u32::from(base) & mask == u32::from(candidate) & mask
            }
            (IpAddr::V6(base), IpAddr::V6(candidate)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - self.prefix)
                };
                u128::from(base) & mask == u128::from(candidate) & mask
            }
            _ => false,
        }
    }
}

/// 解析可信代理列表；空列表只信任本机回环（127.0.0.0/8 与 ::1）。
fn trusted_nets(entries: &[&str]) -> Vec<TrustedNet> {
    if entries.is_empty() {
        return vec![
            TrustedNet {
                base: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)),
                prefix: 8,
            },
            TrustedNet {
                base: IpAddr::V6(Ipv6Addr::LOCALHOST),
                prefix: 128,
            },
        ];
    }
    entries
        .iter()
        .filter_map(|entry| TrustedNet::parse(entry))
        .collect()
}

fn is_trusted_proxy(nets: &[TrustedNet], ip: IpAddr) -> bool {
    nets.iter().any(|net| net.contains(ip))
}

/// 解析单条转发地址；带端口、带方括号或超长的写法都视为无效。
fn parse_forwarded_ip(raw: &str) -> Option<IpAddr> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_FORWARDED_ENTRY_LEN {
        return None;
    }
    raw.parse::<IpAddr>().ok().map(canonical_ip)
}

fn forwarded_header_values<'a>(
    headers: &'a [(String, String)],
    name: &'a str,
) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .iter()
        .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// 从受信代理传来的头里取最接近客户端的非代理地址；没有可用值时返回 `None`。
///
/// `header_names` 按优先级排列（来自全局变量「代理协议」策略）。对每个头都按
/// 「逗号分隔的链、从右往左跳过受信代理」处理；单值头（如 `CF-Connecting-IP`）
/// 走同一套逻辑，语义一致且天然兼容逗号链。
fn forwarded_client(
    nets: &[TrustedNet],
    headers: &[(String, String)],
    header_names: &[String],
) -> Option<IpAddr> {
    let mut budget = MAX_FORWARDED_HOPS;
    for name in header_names {
        let values: Vec<&str> = forwarded_header_values(headers, name).collect();
        // 代理把地址追加在右侧，最右是离服务器最近的一跳；从右往左跳过受信代理。
        for value in values.iter().rev() {
            for part in value.rsplit(',') {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                if let Some(ip) = parse_forwarded_ip(part) {
                    if !is_trusted_proxy(nets, ip) {
                        return Some(ip);
                    }
                }
            }
            if budget == 0 {
                break;
            }
        }
        if budget == 0 {
            break;
        }
    }
    None
}

/// 读取当前客户端 IP 策略，返回（是否采信转发头, 头名列表）。
/// 单独抽出来是因为调用方（名额统计、metrics 判断）也要用同一份 trust 值。
fn client_ip_policy_refs() -> (bool, Vec<String>) {
    crate::settings::client_ip_policy()
}

/// 单元测试注入版本：覆盖信任配置，头名用历史默认表。
#[cfg(test)]
pub(crate) fn client_ip_with(
    peer: IpAddr,
    headers: &[(String, String)],
    trust_proxy: bool,
    trusted_proxies: &[&str],
) -> IpAddr {
    let names = crate::settings::default_client_ip_headers();
    client_ip_with_names_inner(peer, headers, trust_proxy, trusted_proxies, &names)
}

/// 可注入头名表的版本：单测用它覆盖自定义平台头名。
fn client_ip_with_names(
    peer: IpAddr,
    headers: &[(String, String)],
    trust_proxy: bool,
    header_names: &[String],
) -> IpAddr {
    let proxies = crate::settings::list_of("TRUSTED_PROXIES", crate::settings::TRUSTED_PROXIES);
    let trusted_refs: Vec<&str> = proxies.iter().map(String::as_str).collect();
    client_ip_with_names_inner(peer, headers, trust_proxy, &trusted_refs, header_names)
}

fn client_ip_with_names_inner(
    peer: IpAddr,
    headers: &[(String, String)],
    trust_proxy: bool,
    trusted_proxies: &[&str],
    header_names: &[String],
) -> IpAddr {
    let peer = canonical_ip(peer);
    if !trust_proxy {
        return peer;
    }
    let nets = trusted_nets(trusted_proxies);
    if !is_trusted_proxy(&nets, peer) {
        return peer;
    }
    forwarded_client(&nets, headers, header_names).unwrap_or(peer)
}

/// 只复制当前策略指定的转发头，避免为解析客户端 IP 复制整张头表。
/// 头名来自 `CLIENT_IP_PLATFORM`；比较大小写不敏感。
fn forwarded_header_pairs(
    headers: &HashMap<String, String>,
    header_names: &[String],
) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(key, _)| {
            header_names
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn reserve_ip_slot(counts: &mut HashMap<IpAddr, usize>, ip: IpAddr, limit: usize) -> bool {
    if limit == 0 {
        return true;
    }
    let count = counts.entry(ip).or_insert(0);
    if *count >= limit {
        return false;
    }
    *count += 1;
    true
}

fn release_ip_slot(counts: &mut HashMap<IpAddr, usize>, ip: IpAddr) {
    let empty = match counts.get_mut(&ip) {
        Some(count) => {
            *count = count.saturating_sub(1);
            *count == 0
        }
        None => false,
    };
    if empty {
        counts.remove(&ip);
    }
}

/// 连接计数守卫：线程退出（含提前 return）时归还全局、每 IP 与半开名额。
struct ConnGuard {
    ip: Option<IpAddr>,
    counted_per_ip: bool,
    /// 仍处于「请求头未收完」阶段时计入半开配额；收完头后立即归还。
    half_open_ip: Option<IpAddr>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if let Some(ip) = self.half_open_ip.take() {
            let mut counts = half_open_by_ip()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            release_ip_slot(&mut counts, ip);
        }
        if self.counted_per_ip {
            if let Some(ip) = self.ip {
                let mut counts = conns_by_ip()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                release_ip_slot(&mut counts, ip);
            }
        }
        ACTIVE_CONNS.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ConnGuard {
    /// 请求头已读完：归还半开配额，连接转入正常计数。
    fn mark_headers_done(&mut self) {
        if let Some(ip) = self.half_open_ip.take() {
            let mut counts = half_open_by_ip()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            release_ip_slot(&mut counts, ip);
        }
    }

    /// 读到代理头后把每 IP 名额改绑到真实客户端 IP。
    ///
    /// 返回 `false` 表示真实客户端已超过上限，调用方应关闭连接；此时守卫保持原状。
    fn rebind(&mut self, new_ip: IpAddr, per_ip: usize) -> bool {
        let new_ip = canonical_ip(new_ip);
        let mut counts = conns_by_ip()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if per_ip == 0 {
            if self.counted_per_ip {
                if let Some(old_ip) = self.ip {
                    release_ip_slot(&mut counts, old_ip);
                }
                self.counted_per_ip = false;
            }
            self.ip = Some(new_ip);
            return true;
        }
        if self.counted_per_ip && self.ip == Some(new_ip) {
            return true;
        }
        if !reserve_ip_slot(&mut counts, new_ip, per_ip) {
            return false;
        }
        if self.counted_per_ip {
            if let Some(old_ip) = self.ip {
                release_ip_slot(&mut counts, old_ip);
            }
        }
        self.ip = Some(new_ip);
        self.counted_per_ip = true;
        true
    }
}

/// 连接被拒绝的原因：全局名额耗尽时应返回 503，其余情况直接断开。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReserveError {
    /// 全局连接数达到上限。
    Global,
    /// 该 IP 已建立连接过多或半开连接过多。
    PerIp,
}

/// 预留一个连接名额；全局或每 IP 达到上限时返回错误原因。
fn try_reserve_conn(
    ip: Option<IpAddr>,
    per_ip: usize,
    max_conns: usize,
    max_half_open: usize,
) -> Result<ConnGuard, ReserveError> {
    if ACTIVE_CONNS.fetch_add(1, Ordering::SeqCst) >= max_conns {
        ACTIVE_CONNS.fetch_sub(1, Ordering::SeqCst);
        return Err(ReserveError::Global);
    }
    let Some(ip) = ip else {
        return Ok(ConnGuard {
            ip: None,
            counted_per_ip: false,
            half_open_ip: None,
        });
    };
    // 半开配额独立于每 IP 总量：先占半开名额，读完请求头后由 mark_headers_done 归还。
    let half_open = {
        let mut counts = half_open_by_ip()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reserve_ip_slot(&mut counts, ip, max_half_open)
    };
    if !half_open {
        ACTIVE_CONNS.fetch_sub(1, Ordering::SeqCst);
        return Err(ReserveError::PerIp);
    }
    if per_ip != 0 {
        let allowed = {
            let mut counts = conns_by_ip()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            reserve_ip_slot(&mut counts, ip, per_ip)
        };
        if !allowed {
            let mut counts = half_open_by_ip()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            release_ip_slot(&mut counts, ip);
            ACTIVE_CONNS.fetch_sub(1, Ordering::SeqCst);
            return Err(ReserveError::PerIp);
        }
    }
    Ok(ConnGuard {
        ip: Some(ip),
        counted_per_ip: per_ip != 0,
        half_open_ip: Some(ip),
    })
}

/// 预留一个连接名额；全局或每 IP 达到上限时返回 `None`。
#[cfg(test)]
fn reserve_conn(ip: Option<IpAddr>, per_ip: usize) -> Option<ConnGuard> {
    try_reserve_conn(
        ip,
        per_ip,
        crate::settings::HTTP_MAX_CONNS,
        crate::settings::HTTP_MAX_HALF_OPEN_PER_IP,
    )
    .ok()
}

fn half_open_by_ip() -> &'static Mutex<HashMap<IpAddr, usize>> {
    HALF_OPEN_BY_IP.get_or_init(|| Mutex::new(HashMap::new()))
}


/// 解析每 IP 连接上限；非法或越界返回 `None`。
#[cfg(test)]
fn parse_max_conns_per_ip(raw: &str) -> Option<usize> {
    let value = raw.trim().parse::<usize>().ok()?;
    (value <= MAX_CONFIGURED_CONNS_PER_IP).then_some(value)
}

fn default_max_conns_per_ip() -> usize {
    let v = crate::settings::HTTP_MAX_CONNS_PER_IP;
    if v <= MAX_CONFIGURED_CONNS_PER_IP {
        v
    } else {
        DEFAULT_MAX_CONNS_PER_IP
    }
}

/// 默认监听地址（`$创建服务器` 未传地址时使用），由宿主通过 [set_default_listen] 下发。
static DEFAULT_LISTEN: Mutex<Option<String>> = Mutex::new(None);

/// 设置默认监听地址；空串表示恢复内置默认值。
pub fn set_default_listen(addr: &str) {
    let addr = addr.trim();
    *DEFAULT_LISTEN.lock().unwrap() = if addr.is_empty() {
        None
    } else {
        Some(addr.to_string())
    };
}

/// 当前默认监听地址：宿主下发值 → `127.0.0.1:8080`。
pub fn default_listen_addr() -> String {
    DEFAULT_LISTEN
        .lock()
        .unwrap()
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "127.0.0.1:8080".to_string())
}

/// 单个服务器实例的协议上限。初值来自 settings.rs，运行期可用
/// `服务器.设置上限 名称 值` 覆盖；只影响本实例之后建立的连接/请求。
#[derive(Debug, Clone, Copy)]
pub struct ServerLimits {
    pub max_conns: usize,
    pub max_half_open_per_ip: usize,
    pub header_timeout_ms: u64,
    pub keepalive_max_requests: usize,
    pub keepalive_idle_ms: u64,
    pub stream_body_bytes: usize,
    pub ws_max_message: usize,
    pub ws_max_queue: usize,
    pub ws_idle_ms: u64,
    pub h2_max_streams: u32,
    pub h2_max_header_list: u32,
    pub h2_body_timeout_ms: u64,
    pub h2_idle_timeout_ms: u64,
    pub multipart_max_bytes: usize,
    pub multipart_max_file_bytes: usize,
    pub multipart_max_files: usize,
    pub multipart_max_field_bytes: usize,
}

impl Default for ServerLimits {
    fn default() -> Self {
        ServerLimits {
            max_conns: crate::settings::HTTP_MAX_CONNS,
            max_half_open_per_ip: crate::settings::HTTP_MAX_HALF_OPEN_PER_IP,
            header_timeout_ms: crate::settings::HTTP_HEADER_TIMEOUT_MS,
            keepalive_max_requests: crate::settings::HTTP_KEEPALIVE_MAX_REQUESTS,
            keepalive_idle_ms: crate::settings::HTTP_KEEPALIVE_IDLE_MS,
            stream_body_bytes: crate::settings::HTTP_MAX_STREAM_BODY_BYTES,
            ws_max_message: crate::settings::WS_MAX_MESSAGE_BYTES,
            ws_max_queue: crate::settings::WS_MAX_QUEUE_BYTES,
            ws_idle_ms: crate::settings::WS_IDLE_TIMEOUT_MS,
            h2_max_streams: crate::settings::HTTP2_MAX_STREAMS,
            h2_max_header_list: crate::settings::HTTP2_MAX_HEADER_LIST_BYTES,
            h2_body_timeout_ms: crate::settings::HTTP2_BODY_TIMEOUT_MS,
            h2_idle_timeout_ms: crate::settings::HTTP2_IDLE_TIMEOUT_MS,
            multipart_max_bytes: crate::settings::MULTIPART_MAX_BYTES,
            multipart_max_file_bytes: crate::settings::MULTIPART_MAX_FILE_BYTES,
            multipart_max_files: crate::settings::MULTIPART_MAX_FILES,
            multipart_max_field_bytes: crate::settings::MULTIPART_MAX_FIELD_BYTES,
        }
    }
}

/// 可运行期调整的上限名称。
pub const LIMIT_NAMES: &[&str] = &[
    "最大连接数",
    "每IP半开连接",
    "头部超时",
    "长连接请求数",
    "长连接空闲",
    "流式正文上限",
    "WS消息上限",
    "WS队列上限",
    "WS空闲超时",
    "HTTP2并发流",
    "HTTP2头部上限",
    "HTTP2正文超时",
    "HTTP2空闲超时",
    "multipart正文上限",
    "multipart文件上限",
    "multipart文件数",
    "multipart字段上限",
];

fn limit_int(name: &str, raw: &str, min: u64, max: u64) -> Result<u64, String> {
    let v = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("{name}：{} 不是整数", raw.trim()))?;
    if v < min || v > max {
        return Err(format!("{name}：需要 {min} 到 {max}"));
    }
    Ok(v)
}

fn limit_size(name: &str, raw: &str, min: usize, max: usize) -> Result<usize, String> {
    let v = crate::limits::parse_size(raw)
        .ok_or_else(|| format!("{name}：{} 不是合法字节数（可写 512KB、1MB）", raw.trim()))?;
    if v < min || v > max {
        return Err(format!("{name}：需要 {min} 到 {max} 字节"));
    }
    Ok(v)
}

impl ServerLimits {
    /// 读取一项上限的当前值；名称无效返回 None。
    pub fn get(&self, name: &str) -> Option<String> {
        Some(match name {
            "最大连接数" => self.max_conns.to_string(),
            "每IP半开连接" => self.max_half_open_per_ip.to_string(),
            "头部超时" => self.header_timeout_ms.to_string(),
            "长连接请求数" => self.keepalive_max_requests.to_string(),
            "长连接空闲" => self.keepalive_idle_ms.to_string(),
            "流式正文上限" => self.stream_body_bytes.to_string(),
            "WS消息上限" => self.ws_max_message.to_string(),
            "WS队列上限" => self.ws_max_queue.to_string(),
            "WS空闲超时" => self.ws_idle_ms.to_string(),
            "HTTP2并发流" => self.h2_max_streams.to_string(),
            "HTTP2头部上限" => self.h2_max_header_list.to_string(),
            "HTTP2正文超时" => self.h2_body_timeout_ms.to_string(),
            "HTTP2空闲超时" => self.h2_idle_timeout_ms.to_string(),
            "multipart正文上限" => self.multipart_max_bytes.to_string(),
            "multipart文件上限" => self.multipart_max_file_bytes.to_string(),
            "multipart文件数" => self.multipart_max_files.to_string(),
            "multipart字段上限" => self.multipart_max_field_bytes.to_string(),
            _ => return None,
        })
    }

    /// 设置一项上限；名称或取值无效时返回可直接展示的错误。
    pub fn set(&mut self, name: &str, raw: &str) -> Result<(), String> {
        match name {
            "最大连接数" => self.max_conns = limit_int(name, raw, 1, 65_536)? as usize,
            "每IP半开连接" => {
                self.max_half_open_per_ip = limit_int(name, raw, 0, 4096)? as usize
            }
            "头部超时" => self.header_timeout_ms = limit_int(name, raw, 1, 600_000)?,
            "长连接请求数" => {
                self.keepalive_max_requests = limit_int(name, raw, 0, 100_000)? as usize
            }
            "长连接空闲" => self.keepalive_idle_ms = limit_int(name, raw, 0, 3_600_000)?,
            "流式正文上限" => {
                self.stream_body_bytes =
                    limit_size(name, raw, 0, crate::multipart::MAX_CONFIGURED_STREAM_BODY_BYTES as usize)?
            }
            "WS消息上限" => {
                self.ws_max_message = limit_size(name, raw, 1024, crate::ws::MAX_CONFIGURED_MESSAGE_BYTES)?
            }
            "WS队列上限" => self.ws_max_queue = limit_size(name, raw, 0, 32 * 1024 * 1024)?,
            "WS空闲超时" => self.ws_idle_ms = limit_int(name, raw, 0, 86_400_000)?,
            "HTTP2并发流" => self.h2_max_streams = limit_int(name, raw, 1, 1024)? as u32,
            "HTTP2头部上限" => {
                self.h2_max_header_list = limit_size(name, raw, 1024, 16 * 1024 * 1024)? as u32
            }
            "HTTP2正文超时" => self.h2_body_timeout_ms = limit_int(name, raw, 0, 3_600_000)?,
            "HTTP2空闲超时" => self.h2_idle_timeout_ms = limit_int(name, raw, 0, 3_600_000)?,
            "multipart正文上限" => {
                self.multipart_max_bytes =
                    limit_size(name, raw, 0, crate::multipart::MAX_CONFIGURED_STREAM_BODY_BYTES as usize)?
            }
            "multipart文件上限" => {
                self.multipart_max_file_bytes =
                    limit_size(name, raw, 0, crate::multipart::MAX_CONFIGURED_STREAM_BODY_BYTES as usize)?
            }
            "multipart文件数" => self.multipart_max_files = limit_int(name, raw, 0, 10_000)? as usize,
            "multipart字段上限" => {
                self.multipart_max_field_bytes = limit_size(name, raw, 0, 16 * 1024 * 1024)?
            }
            _ => {
                return Err(format!(
                    "上限名称无效：{name}（可用：{}）",
                    LIMIT_NAMES.join("、")
                ))
            }
        }
        Ok(())
    }
}

/// 注入到服务器的路由函数：按请求路径调用，返回值即响应体。
#[derive(Clone)]
pub struct RouteHandler {
    pub dic: Arc<crate::model::BuildValue>,
    pub scope: crate::value::DicVal,
    pub func: Arc<crate::model::FuncBox>,
    /// 保持注册时作用域根的强引用：父帧只存弱引用，注册所在函数退出后根帧会被释放。
    pub scope_root: Arc<crate::value::Val>,
}

pub struct HttpServer {
    addr: String,
    routes: Arc<RouteRegistry>,
    router_dic: Mutex<Option<String>>,
    router_compiled: Mutex<Option<Vec<u8>>>,
    route_handler: Mutex<Option<RouteHandler>>,
    vars: Mutex<HashMap<String, String>>,
    running: AtomicBool,
    max_body: AtomicUsize,
    max_conns_per_ip: AtomicUsize,
    limits: Mutex<ServerLimits>,
    tls: Mutex<Option<Arc<crate::tls::TlsState>>>,
    /// 本实例的代理协议覆盖值。None 表示沿用全局默认：全局变量「代理协议」，未设置时回退 `TRUST_PROXY`。
    proxy_protocol: Mutex<Option<ProxyProtocol>>,
    /// 测试钩子：settings 里的代理信任是编译期常量，单测用它模拟开启。
    #[cfg(test)]
    trust_override: Mutex<Option<(bool, Vec<String>)>>,
}

/// 一台服务器的代理协议策略：是否采信转发头 + 按优先级读取的头名。
#[derive(Clone, Debug, PartialEq)]
struct ProxyProtocol {
    raw: String,
    trust: bool,
    header_names: Vec<String>,
}

impl ProxyProtocol {
    fn from_raw(raw: &str) -> Self {
        let (trust, header_names) = crate::settings::parse_client_ip_platform(raw);
        Self {
            raw: raw.trim().to_string(),
            trust,
            header_names,
        }
    }
}

impl HttpServer {
    /// 设置本服务器的代理协议（空串 = 清除本实例覆盖，回退全局默认）。
    pub fn set_proxy_protocol(&self, raw: &str) {
        let value = if raw.trim().is_empty() {
            None
        } else {
            Some(ProxyProtocol::from_raw(raw))
        };
        *self
            .proxy_protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }

    /// 当前代理协议原文：本实例显式设置优先，否则取全局默认（全局变量「代理协议」）；都未设置返回空串。
    pub fn proxy_protocol(&self) -> String {
        let guard = self
            .proxy_protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.as_ref() {
            Some(p) => p.raw.clone(),
            None => crate::settings::global_proxy_protocol().unwrap_or_default(),
        }
    }

    /// 本服务器实际生效的客户端 IP 策略。
    fn effective_client_ip_policy(&self) -> (bool, Vec<String>) {
        let guard = self
            .proxy_protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.as_ref() {
            Some(p) => (p.trust, p.header_names.clone()),
            None => client_ip_policy_refs(),
        }
    }
}

impl HttpServer {
    /// 监听地址（如 127.0.0.1:8080）。
    pub fn addr(&self) -> String {
        self.addr.clone()
    }

    /// 本服务器的路由表（词库可把路由注入到指定服务器）。
    pub fn routes(&self) -> Arc<RouteRegistry> {
        self.routes.clone()
    }

    /// 设置路由：登记词库路径（路径相对工作目录，如 private/system/router.n）。
    pub fn set_router_dic(&self, path: Option<String>) {
        *self.router_dic.lock().unwrap() = path;
        *self.router_compiled.lock().unwrap() = None;
        *self.route_handler.lock().unwrap() = None;
    }

    /// 当前路由词库路径。
    pub fn router_dic(&self) -> Option<String> {
        self.router_dic.lock().unwrap().clone()
    }

    /// 设置路由词库的编译数据，并清空路径来源。
    pub fn set_router_compiled(&self, data: Option<Vec<u8>>) {
        *self.router_compiled.lock().unwrap() = data;
        *self.router_dic.lock().unwrap() = None;
        *self.route_handler.lock().unwrap() = None;
    }

    /// 当前路由词库的编译数据。
    pub fn router_compiled(&self) -> Option<Vec<u8>> {
        self.router_compiled.lock().unwrap().clone()
    }

    /// 注入路由函数，并清空词库路径 / 编译数据来源。
    pub fn set_route_handler(&self, handler: Option<RouteHandler>) {
        *self.route_handler.lock().unwrap() = handler;
        *self.router_dic.lock().unwrap() = None;
        *self.router_compiled.lock().unwrap() = None;
    }

    /// 当前注入的路由函数。
    pub fn route_handler(&self) -> Option<RouteHandler> {
        self.route_handler.lock().unwrap().clone()
    }

    /// 设置服务器变量。
    pub fn set_var(&self, k: &str, v: &str) {
        self.vars
            .lock()
            .unwrap()
            .insert(k.to_string(), v.to_string());
    }

    /// 读取服务器变量。
    pub fn var(&self, k: &str) -> Option<String> {
        self.vars.lock().unwrap().get(k).cloned()
    }

    /// 是否正在监听。
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// 当前请求体上限（字节）。
    pub fn max_body(&self) -> usize {
        self.max_body.load(Ordering::Relaxed)
    }

    /// 设置请求体上限（字节）；只影响之后读取的请求。
    pub fn set_max_body(&self, bytes: usize) -> Result<(), String> {
        if bytes == 0 || bytes > MAX_CONFIGURED_BODY_BYTES {
            return Err(format!(
                "请求体上限需要 1 到 {} 字节（可写 512KB、1MB）",
                MAX_CONFIGURED_BODY_BYTES
            ));
        }
        self.max_body.store(bytes, Ordering::Relaxed);
        Ok(())
    }

    /// 当前每 IP 同时连接上限；0 表示不限制。
    pub fn max_conns_per_ip(&self) -> usize {
        self.max_conns_per_ip.load(Ordering::Relaxed)
    }

    /// 设置每 IP 同时连接上限；只影响之后接受的连接，0 表示不限制。
    pub fn set_max_conns_per_ip(&self, limit: usize) -> Result<(), String> {
        if limit > MAX_CONFIGURED_CONNS_PER_IP {
            return Err(format!(
                "每 IP 连接上限需要 0 到 {}（0 表示不限制）",
                MAX_CONFIGURED_CONNS_PER_IP
            ));
        }
        self.max_conns_per_ip.store(limit, Ordering::Relaxed);
        Ok(())
    }

    /// 当前生效的协议上限快照。
    pub fn limits(&self) -> ServerLimits {
        *self
            .limits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 读取某一项协议上限；名称无效返回 None。
    pub fn limit(&self, name: &str) -> Option<String> {
        self.limits().get(name)
    }

    /// 设置某一项协议上限；只影响之后建立的连接/请求。
    pub fn set_limit(&self, name: &str, raw: &str) -> Result<(), String> {
        self.limits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set(name, raw)
    }

    /// 本服务器的 TLS 配置状态；普通服务器返回 None。
    pub fn tls_state(&self) -> Option<Arc<crate::tls::TlsState>> {
        self.tls.lock().ok().and_then(|t| t.clone())
    }

    /// 启用（或复用）本服务器的 TLS 状态；之后 `启动` 会走 TLS 握手。
    pub fn enable_tls(&self) -> Arc<crate::tls::TlsState> {
        let mut tls = self
            .tls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(state) = tls.as_ref() {
            return state.clone();
        }
        let state = Arc::new(crate::tls::TlsState::new());
        *tls = Some(state.clone());
        state
    }

    /// 启动监听（幂等）。TLS 服务器会走 TLS 握手路径。返回错误文本。
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        if self.is_running() {
            return Ok(());
        }
        if let Some(tls) = self.tls_state() {
            return self.start_tls(tls);
        }
        let listener =
            TcpListener::bind(&self.addr).map_err(|e| format!("监听失败 {}：{}", self.addr, e))?;
        self.running.store(true, Ordering::SeqCst);
        let me = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                if !me.is_running() {
                    break;
                }
                if let Ok(s) = stream {
                    // 小响应（头 + 正文）分两次写出时，Nagle + 延迟 ACK 会稳定
                    // 多出 40ms（Linux）/ 200ms（Windows）级别延迟，统一关闭合包等待。
                    let _ = s.set_nodelay(true);
                    let ip = s.peer_addr().ok().map(|a| canonical_ip(a.ip()));
                    // 信任代理时真实客户端 IP 要等读到请求头才知道：accept 阶段先只占
                    // 全局名额，每 IP 名额由 handle_conn 解析头后补占。
                    let per_ip = if proxy_trust_enabled(&me) {
                        0
                    } else {
                        me.max_conns_per_ip()
                    };
                    let guard = match try_reserve_conn(
                        ip,
                        per_ip,
                        me.limits().max_conns,
                        me.limits().max_half_open_per_ip,
                    ) {
                        Ok(guard) => guard,
                        Err(ReserveError::Global) => {
                            // 全局名额耗尽：明确返回 503，避免健康检查/监控把静默断开误判为网络故障。
                            let mut s = s;
                            let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
                            let _ = write_error(&mut s, 503, "Service Unavailable");
                            drop(s);
                            continue;
                        }
                        Err(ReserveError::PerIp) => {
                            drop(s);
                            continue;
                        }
                    };
                    let me2 = me.clone();
                    thread::spawn(move || {
                        let _ = handle_conn(s, me2, guard);
                    });
                }
            }
        });
        Ok(())
    }

    /// 启动 TLS 监听：每个连接读取当前证书快照，支持热加载后新连接立即生效。
    pub fn start_tls(self: &Arc<Self>, tls: Arc<crate::tls::TlsState>) -> Result<(), String> {
        if self.is_running() {
            return Ok(());
        }
        if tls.config().is_none() {
            return Err("TLS 服务器尚未加载证书，请先调用 加载证书".to_string());
        }
        let listener =
            TcpListener::bind(&self.addr).map_err(|e| format!("监听失败 {}：{}", self.addr, e))?;
        self.running.store(true, Ordering::SeqCst);
        let me = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                if !me.is_running() {
                    break;
                }
                let Ok(s) = stream else { continue };
                // 与明文端口一致：TLS / h2 握手与响应都按小包发送，关闭 Nagle。
                let _ = s.set_nodelay(true);
                let remote_addr = s.peer_addr().ok();
                let ip = remote_addr.as_ref().map(|a| canonical_ip(a.ip()));
                let per_ip = if proxy_trust_enabled(&me) {
                    0
                } else {
                    me.max_conns_per_ip()
                };
                let guard = match try_reserve_conn(
                        ip,
                        per_ip,
                        me.limits().max_conns,
                        me.limits().max_half_open_per_ip,
                    ) {
                    Ok(guard) => guard,
                    Err(ReserveError::Global) => {
                        let mut s = s;
                        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
                        let _ = write_error(&mut s, 503, "Service Unavailable");
                        drop(s);
                        continue;
                    }
                    Err(ReserveError::PerIp) => {
                        drop(s);
                        continue;
                    }
                };
                let me2 = me.clone();
                let tls2 = tls.clone();
                thread::spawn(move || {
                    let Some(cfg) = tls2.config() else { return };
                    // TLS 握手交给 tokio-rustls（需要异步 IO 才能协商 ALPN 并直接服务 h2）。
                    let Ok(raw) = s.try_clone() else { return };
                    if s.set_nonblocking(true).is_err() {
                        return;
                    }
                    let handshake = h2serve::runtime().block_on(async move {
                        let tcp = tokio::net::TcpStream::from_std(s)?;
                        let acceptor = tokio_rustls::TlsAcceptor::from(cfg);
                        match tokio::time::timeout(CONN_TIMEOUT, acceptor.accept(tcp)).await {
                            Ok(Ok(stream)) => Ok(stream),
                            Ok(Err(e)) => Err(e),
                            Err(_) => Err(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "TLS 握手超时",
                            )),
                        }
                    });
                    let Ok(tls_stream) = handshake else { return };
                    let alpn = tls_stream.get_ref().1.alpn_protocol().map(|p| p.to_vec());
                    if crate::settings::bool_of("HTTP2_ENABLED", crate::settings::HTTP2_ENABLED)
                        && alpn.as_deref() == Some(b"h2")
                    {
                        let _ = h2serve::serve_tls(tls_stream, me2, remote_addr, guard);
                        return;
                    }
                    let stream = h2serve::SyncTlsStream::new(tls_stream, raw);
                    let _ = handle_tls_conn(stream, me2, remote_addr, guard);
                });
            }
        });
        Ok(())
    }

    /// 关闭监听。
    pub fn close(&self) {
        self.running.store(false, Ordering::SeqCst);
        // 唤醒阻塞在 accept 的监听线程。绑定 0.0.0.0/[::] 时不能直接连绑定地址，
        // 否则 Windows 上可能失败，监听线程会一直挂着。
        let wake = if let Some(port) = self.addr.strip_prefix("0.0.0.0:") {
            format!("127.0.0.1:{}", port)
        } else if let Some(port) = self.addr.strip_prefix("[::]:") {
            format!("[::1]:{}", port)
        } else {
            self.addr.clone()
        };
        let _ = TcpStream::connect(&wake);
    }
}

#[cfg(test)]
impl HttpServer {
    /// 测试钩子：模拟 `TRUST_PROXY`/`TRUSTED_PROXIES`（生产构建不包含该开关）。
    fn set_proxy_trust(&self, trust: bool, trusted: &[&str]) {
        let mut slot = self
            .trust_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some((
            trust,
            trusted.iter().map(|entry| entry.to_string()).collect(),
        ));
    }

    fn proxy_trust_override(&self) -> Option<(bool, Vec<String>)> {
        self.trust_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// 当前服务器是否启用代理信任；测试构建可被 `set_proxy_trust` 覆盖。
fn proxy_trust_enabled(server: &HttpServer) -> bool {
    #[cfg(test)]
    {
        if let Some((trust, _)) = server.proxy_trust_override() {
            return trust;
        }
    }
    server.effective_client_ip_policy().0
}

/// 解析请求的客户端 IP 与代理信任开关；未启用信任时不读取任何转发头。
fn request_client_ip(
    server: &HttpServer,
    peer: IpAddr,
    headers: &HashMap<String, String>,
) -> (IpAddr, bool) {
    // 测试注入路径：沿用历史默认头名，保持既有单测语义不变。
    #[cfg(test)]
    {
        if let Some((trust, trusted)) = server.proxy_trust_override() {
            let names = crate::settings::default_client_ip_headers();
            let trusted_refs: Vec<&str> = trusted.iter().map(|entry| entry.as_str()).collect();
            let pairs = if trust {
                forwarded_header_pairs(headers, &names)
            } else {
                Vec::new()
            };
            return (
                client_ip_with_names_inner(peer, &pairs, trust, &trusted_refs, &names),
                trust,
            );
        }
    }
    let (trust, header_names) = server.effective_client_ip_policy();
    if !trust {
        return (canonical_ip(peer), false);
    }
    let pairs = forwarded_header_pairs(headers, &header_names);
    (
        client_ip_with_names(peer, &pairs, trust, &header_names),
        true,
    )
}

/// 读到请求头后，按真实客户端 IP 补占/改绑每 IP 名额，并同步 `remote`。
///
/// 返回 `false` 表示真实客户端已超过每 IP 上限，调用方应关闭连接。
fn bind_client_conn(
    server: &HttpServer,
    peer: SocketAddr,
    headers: &HashMap<String, String>,
    guard: &mut ConnGuard,
    remote: &mut String,
) -> bool {
    let (client, trust_proxy) = request_client_ip(server, peer.ip(), headers);
    let peer_ip = canonical_ip(peer.ip());
    if !trust_proxy && client == peer_ip {
        return true;
    }
    if !guard.rebind(client, server.max_conns_per_ip()) {
        return false;
    }
    if client != peer_ip {
        *remote = client.to_string();
    }
    true
}

#[derive(Clone, Default)]
pub struct ServerRequestInfo {
    pub url_path: String,
    pub method: String,
    pub query: HashMap<String, String>,
    pub remote_addr: String,
}

/// 流式静态响应体：响应头按元数据先写，正文在 `write_response` 里从文件复制。
///
/// 只在 `static_fallback` 到 `write_response` 之间存在于线程局部；取走即清空，
/// 任何写失败路径都由 `File` 的 Drop 关闭句柄，不会泄漏到下一个请求。
struct StaticResponseFile {
    /// 文件句柄；HEAD 不打开文件，只用元数据里的长度（此时为 `None`）。
    file: Option<std::fs::File>,
    /// 单段/整文件发送时的起始偏移。
    offset: u64,
    /// 实际发送的字节数，同时作为 Content-Length。
    len: u64,
    /// 响应状态（200 / 206）。
    status: u16,
    /// 多段 Range 的逐段计划；`None` 表示单段或整文件。
    multipart: Option<StaticMultipart>,
}

/// 多段 Range 的 multipart 计划：段头预先生成，正文逐段从文件流式复制。
struct StaticMultipart {
    /// 每段的头（`--boundary` 行到空行），与 `ranges` 一一对应。
    part_heads: Vec<Vec<u8>>,
    /// (起始偏移, 长度)。
    ranges: Vec<(u64, u64)>,
    /// 结束边界行 `--boundary--\r\n`。
    tail: Vec<u8>,
}

thread_local! {
    static CURRENT_REQ: std::cell::RefCell<Option<ServerRequestInfo>> = const { std::cell::RefCell::new(None) };
    static REQ_HEADERS: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
    static REQ_SECURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CSRF_CURRENT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static RESP_HEADERS: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
    static RESP_COOKIES: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    static RESP_STATUS: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
    static RESP_BODY: std::cell::RefCell<Option<Vec<u8>>> = std::cell::RefCell::new(None);
    /// 静态文件流式正文；与 RESP_BODY 互斥，优先由 write_response 消费。
    static RESP_FILE: std::cell::RefCell<Option<StaticResponseFile>> = std::cell::RefCell::new(None);
}

/// 设置当前线程的请求上下文（处理请求前调用）。
pub fn set_request_info(info: ServerRequestInfo) {
    CURRENT_REQ.with(|c| *c.borrow_mut() = Some(info));
    REQ_HEADERS.with(|h| h.borrow_mut().clear());
    REQ_SECURE.with(|s| s.set(false));
    CSRF_CURRENT.with(|c| *c.borrow_mut() = None);
    RESP_HEADERS.with(|h| h.borrow_mut().clear());
    RESP_COOKIES.with(|c| c.borrow_mut().clear());
    RESP_STATUS.with(|s| s.set(0));
    RESP_BODY.with(|b| *b.borrow_mut() = None);
    STREAM_STARTED.with(|s| s.set(false));
    STREAM_FAILED.with(|s| s.set(false));
    STREAM_BUF.with(|b| b.borrow_mut().clear());
    // 上一个请求若在写响应前异常退出，未消费的文件句柄在这里兜底关闭。
    RESP_FILE.with(|f| *f.borrow_mut() = None);
}

/// 记录当前请求头（键统一小写）。必须在 set_request_info 之后调用。
pub fn set_request_headers(headers: &HashMap<String, String>) {
    REQ_HEADERS.with(|h| {
        let mut out = h.borrow_mut();
        out.clear();
        for (k, v) in headers {
            out.insert(k.to_ascii_lowercase(), v.clone());
        }
    });
}

/// 当前请求是否为 TLS 连接（用于 Secure Cookie 自动判定）。
pub fn set_request_secure(secure: bool) {
    REQ_SECURE.with(|s| s.set(secure));
}

/// 当前请求是否经 TLS。
pub fn request_is_secure() -> bool {
    REQ_SECURE.with(|s| s.get())
}

/// 读取当前请求头（名称不区分大小写）。
pub fn request_header(name: &str) -> Option<String> {
    let key = name.to_ascii_lowercase();
    REQ_HEADERS.with(|h| h.borrow().get(&key).cloned())
}

/// 读取当前请求的 Cookie 值（RFC 6265 的 name=value 对，名称区分大小写）。
pub fn request_cookie(name: &str) -> Option<String> {
    let raw = request_header("cookie")?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// 本次请求已生成的 CSRF 令牌（避免一次响应里生成多个不同令牌）。
pub fn cached_csrf() -> Option<String> {
    CSRF_CURRENT.with(|c| c.borrow().clone())
}

/// 缓存本次请求的 CSRF 令牌。
pub fn set_cached_csrf(token: &str) {
    CSRF_CURRENT.with(|c| *c.borrow_mut() = Some(token.to_string()));
}

/// 读取当前请求上下文。
pub fn request_info() -> Option<ServerRequestInfo> {
    CURRENT_REQ.with(|c| c.borrow().clone())
}

/// 记录一条响应头。名称/值里的 CR/LF 一律拒绝，避免响应头注入。
pub fn set_response_header(k: &str, v: &str) {
    let name = k.trim();
    if name.is_empty() || name.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
        return;
    }
    RESP_HEADERS.with(|h| h.borrow_mut().insert(name.to_string(), v.to_string()));
}

/// 取走已记录的响应头。
pub fn take_response_headers() -> HashMap<String, String> {
    RESP_HEADERS.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

/// 记录一条 Set-Cookie（同名覆盖；值由 `$设置cookie` 组装好）。
pub fn push_response_cookie(name: &str, line: String) {
    RESP_COOKIES.with(|c| {
        let mut v = c.borrow_mut();
        match v.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = line,
            None => v.push((name.to_string(), line)),
        }
    });
}

/// 取走已记录的 Set-Cookie 行。
pub fn take_response_cookies() -> Vec<String> {
    RESP_COOKIES.with(|c| {
        std::mem::take(&mut *c.borrow_mut())
            .into_iter()
            .map(|(_, line)| line)
            .collect()
    })
}

/// Cookie 名是否为合法的 RFC 6265 token。
pub fn valid_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_ascii_control() || c.is_whitespace() || "()<>@,;:\\\"/[]?={}".contains(c))
}

/// 组装并记录一条 Set-Cookie。默认安全属性由调用方传入：
/// HttpOnly、SameSite=Lax、HTTPS 下 Secure 由上层决定。
pub fn push_cookie(
    name: &str,
    value: &str,
    max_age: i64,
    path: &str,
    http_only: bool,
    same_site: &str,
    secure: bool,
) -> Result<(), String> {
    if !valid_cookie_name(name) {
        return Err(format!("Cookie 名称不合法：{}", name));
    }
    if value.chars().any(|c| c == ';' || c.is_ascii_control()) {
        return Err("Cookie 值不能包含分号、控制字符或换行（请先编码）".to_string());
    }
    if path.chars().any(|c| c == ';' || c.is_ascii_control()) {
        return Err("Cookie 路径不能包含分号、控制字符或换行".to_string());
    }
    let same = match same_site.trim() {
        "" | "lax" | "Lax" => "Lax",
        "strict" | "Strict" => "Strict",
        "none" | "None" => "None",
        other => return Err(format!("SameSite 只能是 Lax/Strict/None：{}", other)),
    };
    if same == "None" && !secure {
        return Err("SameSite=None 必须同时启用 Secure".to_string());
    }
    let mut line = format!("{}={}", name, value);
    if !path.is_empty() {
        line.push_str(&format!("; Path={}", path));
    }
    if http_only {
        line.push_str("; HttpOnly");
    }
    line.push_str(&format!("; SameSite={}", same));
    if max_age != 0 {
        line.push_str(&format!("; Max-Age={}", max_age));
    }
    if secure {
        line.push_str("; Secure");
    }
    push_response_cookie(name, line);
    Ok(())
}

/// 记录响应状态。
pub fn set_response_status(code: u16) {
    RESP_STATUS.with(|s| s.set(code));
}

/// 取走响应状态（0 表示未设置）。
pub fn take_response_status() -> u16 {
    RESP_STATUS.with(|s| s.replace(0))
}

/// 查看响应状态但不取走（0 表示未设置）。
pub fn peek_response_status() -> u16 {
    RESP_STATUS.with(|s| s.get())
}

/// 记录原始响应体（字节级）。供 $输出文件$ 等直出二进制内容。
pub fn set_response_body(body: Vec<u8>) {
    RESP_BODY.with(|b| *b.borrow_mut() = Some(body));
}

/// 取走已记录的原始响应体（None 表示未设置）。
pub fn take_response_body() -> Option<Vec<u8>> {
    RESP_BODY.with(|b| b.borrow_mut().take())
}

/// 流式响应输出端：HTTP/1.1 直接写 socket，HTTP/2 通过通道交给异步侧。
pub(crate) trait StreamSink {
    /// 写出响应头（第一片之前调用一次）。
    fn start(&mut self, status: u16, content_type: &str, extra: &[(String, String)]) -> std::io::Result<()>;
    /// 写出一段正文。
    fn chunk(&mut self, data: &[u8]) -> std::io::Result<()>;
    /// 结束正文。
    fn end(&mut self) -> std::io::Result<()>;
}

/// HTTP/1.1 直写端：`Transfer-Encoding: chunked`，每片立即 flush。
struct DirectSink<S: Write> {
    stream: *mut S,
    keep_alive: bool,
}

impl<S: Write> StreamSink for DirectSink<S> {
    fn start(
        &mut self,
        status: u16,
        content_type: &str,
        extra: &[(String, String)],
    ) -> std::io::Result<()> {
        // 安全约束：安装方在派发请求期间持有该连接的可变引用，派发同步执行，
        // 流式写入只发生在这段窗口内；作用域结束后不会再经由该指针写入。
        let stream = unsafe { &mut *self.stream };
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: {}\r\nX-Content-Type-Options: nosniff\r\n",
            status,
            reason(status),
            content_type,
            if self.keep_alive { "keep-alive" } else { "close" }
        );
        if self.keep_alive {
            head.push_str(&format!(
                "Keep-Alive: timeout={}\r\n",
                crate::settings::HTTP_KEEPALIVE_IDLE_MS / 1000
            ));
        }
        for (k, v) in extra {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())
    }

    fn chunk(&mut self, data: &[u8]) -> std::io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let stream = unsafe { &mut *self.stream };
        let mut buf = Vec::with_capacity(data.len() + 16);
        buf.extend_from_slice(format!("{:x}\r\n", data.len()).as_bytes());
        buf.extend_from_slice(data);
        buf.extend_from_slice(b"\r\n");
        stream.write_all(&buf)?;
        stream.flush()
    }

    fn end(&mut self) -> std::io::Result<()> {
        let stream = unsafe { &mut *self.stream };
        stream.write_all(b"0\r\n\r\n")?;
        stream.flush()
    }
}

thread_local! {
    /// 当前请求的流式输出端；只有 HTTP 服务循环在派发前安装。
    static STREAM_SINK: std::cell::RefCell<Option<Box<dyn StreamSink>>> = std::cell::RefCell::new(None);
    static STREAM_STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STREAM_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// 没有流式输出端（HTTP/2 兜底、HEAD、非 HTTP 环境）时暂存的片段。
    static STREAM_BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 流式响应作用域：安装输出端，结束时补最后一片与终止块。
pub(crate) struct StreamScope {
    installed: bool,
}

impl StreamScope {
    /// 安装流式输出端；必须在派发请求前调用，派发结束后由 [`StreamScope::finish`] 收尾。
    pub(crate) fn install(sink: Box<dyn StreamSink>) -> Self {
        STREAM_SINK.with(|s| *s.borrow_mut() = Some(sink));
        STREAM_STARTED.with(|s| s.set(false));
        STREAM_FAILED.with(|s| s.set(false));
        STREAM_BUF.with(|b| b.borrow_mut().clear());
        StreamScope { installed: true }
    }

    /// 收尾：已写过响应头就写终止块。
    ///
    /// 返回 true 表示流式响应已完成，调用方不要再写普通响应。流式模式下正文
    /// 全部由 `$输出片段$` 下发，词库普通输出不再补发，避免与片段重复。
    pub(crate) fn finish(&self) -> bool {
        finish_stream()
    }
}

impl Drop for StreamScope {
    fn drop(&mut self) {
        if self.installed {
            STREAM_SINK.with(|s| *s.borrow_mut() = None);
        }
    }
}

/// 结束流式响应：已开始则写终止块，返回是否走过流式路径。
fn finish_stream() -> bool {
    let started = STREAM_STARTED.with(|s| s.replace(false));
    if !started {
        return false;
    }
    // 流式响应不再走 write_response，静态文件计划在这里直接释放句柄。
    let _ = take_static_response_file();
    let failed = STREAM_FAILED.with(|f| f.replace(false));
    if !failed {
        let _ = STREAM_SINK.with(|s| match s.borrow_mut().as_mut() {
            Some(sink) => sink.end(),
            None => Ok(()),
        });
    }
    true
}

/// 当前请求是否已经进入流式输出（已写出响应头）。
pub(crate) fn stream_started() -> bool {
    STREAM_STARTED.with(|s| s.get())
}

/// 写出一段流式响应，供 `$输出片段$` 使用。
///
/// 有输出端时直接下发并返回 true；没有输出端（HTTP/2、HEAD、非 HTTP 环境）时
/// 暂存到线程局部，等响应组装阶段并入正文，返回 false。
pub fn write_stream_chunk(bytes: &[u8]) -> bool {
    if STREAM_SINK.with(|s| s.borrow().is_some()) {
        if STREAM_FAILED.with(|f| f.get()) {
            return true;
        }
        if !STREAM_STARTED.with(|s| s.get()) {
            let (status, content_type, extra) = stream_meta();
            let ok = STREAM_SINK.with(|s| match s.borrow_mut().as_mut() {
                Some(sink) => sink.start(status, &content_type, &extra).is_ok(),
                None => false,
            });
            if !ok {
                STREAM_FAILED.with(|f| f.set(true));
                return true;
            }
            STREAM_STARTED.with(|s| s.set(true));
        }
        let ok = STREAM_SINK.with(|s| match s.borrow_mut().as_mut() {
            Some(sink) => sink.chunk(bytes).is_ok(),
            None => false,
        });
        if !ok {
            STREAM_FAILED.with(|f| f.set(true));
        }
        return true;
    }
    if request_info().is_some() {
        STREAM_BUF.with(|b| b.borrow_mut().extend_from_slice(bytes));
    }
    false
}

/// 取走暂存的流式片段（无则空）。
pub(crate) fn take_stream_buffer() -> Vec<u8> {
    STREAM_BUF.with(|b| std::mem::take(&mut *b.borrow_mut()))
}

/// 组装流式响应头：状态、Content-Type、业务头、CORS 与 Cookie。
fn stream_meta() -> (u16, String, Vec<(String, String)>) {
    let status = match peek_response_status() {
        0 => 200,
        s => s,
    };
    let headers = RESP_HEADERS.with(|h| h.borrow().clone());
    let content_type = headers
        .get("Content-Type")
        .or_else(|| headers.get("content-type"))
        .cloned()
        .unwrap_or_else(|| "text/plain; charset=utf-8".to_string());
    let mut extra: Vec<(String, String)> = Vec::new();
    for (k, v) in &headers {
        let k = k.trim();
        if !valid_header_name(k)
            || k.eq_ignore_ascii_case("content-type")
            || k.eq_ignore_ascii_case("content-length")
            || k.eq_ignore_ascii_case("transfer-encoding")
            || k.eq_ignore_ascii_case("connection")
            || v.contains(['\r', '\n'])
        {
            continue;
        }
        extra.push((k.to_string(), v.trim().to_string()));
    }
    if cors_enabled() {
        if let Some(origin) = cors_allow_origin() {
            extra.push(("Access-Control-Allow-Origin".to_string(), origin.clone()));
            extra.push((
                "Access-Control-Allow-Headers".to_string(),
                "Authorization, Content-Type, X-CSRF-Token, X-Requested-With, X-WS-Token".to_string(),
            ));
            extra.push((
                "Access-Control-Allow-Methods".to_string(),
                "GET, POST, PUT, PATCH, DELETE, OPTIONS".to_string(),
            ));
            if origin != "*" {
                extra.push(("Vary".to_string(), "Origin".to_string()));
            }
        }
    }
    for cookie in take_response_cookies() {
        if cookie.contains(['\r', '\n', '\0']) {
            continue;
        }
        extra.push(("Set-Cookie".to_string(), cookie));
    }
    (status, content_type, extra)
}

static CORS_ENABLED: AtomicBool = AtomicBool::new(false);

/// 设置全局 CORS 开关（由控制面板按配置 / 服务器 设置跨域 调用）。
pub fn set_cors(enabled: bool) {
    CORS_ENABLED.store(enabled, Ordering::SeqCst);
}

/// 当前是否启用 CORS。
pub fn cors_enabled() -> bool {
    CORS_ENABLED.load(Ordering::SeqCst)
}

/// 计算本请求应回显的 `Access-Control-Allow-Origin`。
///
/// 白名单为空时沿用旧行为返回 `*`；配置白名单后只回显命中的来源，
/// 不命中则不发送任何 CORS 头（失败关闭）。
pub(crate) fn cors_allow_origin() -> Option<String> {
    cors_origin_for(request_header("origin").as_deref())
}

/// 按来源头计算应回显的 CORS 来源；HTTP/2 路径在异步线程上直接传请求头值。
pub(crate) fn cors_origin_for(origin: Option<&str>) -> Option<String> {
    let allow = crate::settings::list_of("CORS_ALLOW_ORIGINS", crate::settings::CORS_ALLOW_ORIGINS);
    if allow.is_empty() {
        return Some("*".to_string());
    }
    let origin = origin?.trim();
    if origin.is_empty() {
        return None;
    }
    allow
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(origin))
        .then(|| origin.to_string())
}

thread_local! {
    static REQ_BODY: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static REQ_FORM: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
}

/// 记录当前请求的原始请求体并解析出表单字段（处理请求前调用）。
pub fn set_request_body(body: Vec<u8>) {
    let mut form = parse_body_form(&body);
    // 流式 multipart 的正文不在 body 中，普通字段来自上传上下文。
    if let Some(fields) = crate::multipart::with_current(|u| u.fields().clone()) {
        form.extend(fields);
    }
    REQ_BODY.with(|b| *b.borrow_mut() = body);
    REQ_FORM.with(|f| *f.borrow_mut() = form);
}

/// 当前请求的原始请求体（无则空）。
pub fn request_body() -> Vec<u8> {
    REQ_BODY.with(|b| b.borrow().clone())
}

/// 当前请求解析出的表单字段（无则空表）。
pub fn request_form() -> HashMap<String, String> {
    REQ_FORM.with(|f| f.borrow().clone())
}

/// 取单个表单字段（供 $post key$ 使用）。
pub fn request_form_get(key: &str) -> Option<String> {
    REQ_FORM.with(|f| f.borrow().get(key).cloned())
}

/// 解析请求体为表单字段：application/json 取顶层标量字段，其余按 urlencoded 解析。
fn parse_body_form(body: &[u8]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if body.is_empty() {
        return m;
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(trimmed)
        {
            for (k, v) in o {
                let s = match v {
                    serde_json::Value::String(s) => s,
                    serde_json::Value::Null => continue,
                    other => other.to_string(),
                };
                m.insert(k, s);
            }
            return m;
        }
    }
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        m.insert(url_decode_body(k), url_decode_body(v));
    }
    m
}

/// urlencoded 解码（+ 视作空格，%xx 解码）。
fn url_decode_body(s: &str) -> String {
    percent_encoding::percent_decode_str(&s.replace('+', " "))
        .decode_utf8_lossy()
        .to_string()
}

enum WsOut {
    Data {
        opcode: u8,
        payload: Vec<u8>,
        rsv1: bool,
        cost: usize,
    },
    Close {
        code: u16,
        reason: String,
    },
    Shutdown,
}

struct WsWriterInner {
    pending: AtomicUsize,
    max_pending: usize,
    max_frame: usize,
    /// 是否协商了 permessage-deflate：协商后达到阈值的消息在入队前压缩。
    deflate: bool,
    closed: AtomicBool,
    cancel: Arc<AtomicBool>,
    /// 强制断开底层连接（明文 socket shutdown / TLS 底层 socket shutdown）。
    shutdown: Arc<dyn Fn() + Send + Sync>,
}

struct WsSenderSlot {
    tx: Weak<std::sync::mpsc::SyncSender<WsOut>>,
    inner: Weak<WsWriterInner>,
    /// 建立连接时的请求路径：`broadcast_ws_text` 按前缀筛选，避免把面板帧发给别的 WS 路由。
    scope: String,
}

static WS_SENDERS: OnceLock<Mutex<Vec<WsSenderSlot>>> = OnceLock::new();

fn ws_senders() -> &'static Mutex<Vec<WsSenderSlot>> {
    WS_SENDERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn register_ws_sender(
    tx: &Arc<std::sync::mpsc::SyncSender<WsOut>>,
    inner: &Arc<WsWriterInner>,
    scope: &str,
) {
    let mut list = ws_senders().lock().unwrap();
    list.retain(|slot| slot.tx.strong_count() > 0);
    list.push(WsSenderSlot {
        tx: Arc::downgrade(tx),
        inner: Arc::downgrade(inner),
        scope: scope.to_string(),
    });
}

/// 向请求路径匹配前缀的所有活动 WebSocket 连接广播一条文本帧（词库用 `$WS广播$` 调用）。
/// 返回成功入队的连接数；已关闭 / 队列满的连接直接跳过，不影响其它连接。
pub fn broadcast_ws_text(scope_prefix: &str, text: &str) -> usize {
    let targets: Vec<WsWriter> = {
        let mut list = ws_senders().lock().unwrap();
        list.retain(|slot| slot.tx.strong_count() > 0);
        list.iter()
            .filter_map(|slot| {
                if !slot.scope.starts_with(scope_prefix) {
                    return None;
                }
                let inner = slot.inner.upgrade()?;
                if inner.closed.load(Ordering::SeqCst) {
                    return None;
                }
                let tx = slot.tx.upgrade()?;
                Some(WsWriter { tx, inner })
            })
            .collect()
    };
    targets
        .iter()
        .filter(|w| w.send_text(text).is_ok())
        .count()
}

/// 关机时关闭所有活动 WebSocket：标记关闭、入队关闭帧；队列满则直接断开。
/// 返回成功入队关闭帧的连接数。
fn close_active_websockets(code: u16, reason: &str) -> usize {
    let slots: Vec<WsSenderSlot> = {
        let mut list = ws_senders().lock().unwrap();
        list.drain(..).collect()
    };
    let reason = if ws::close_payload(code, reason).is_ok() {
        reason
    } else {
        ""
    };
    let mut closed = 0usize;
    for slot in slots {
        let Some(inner) = slot.inner.upgrade() else {
            continue;
        };
        inner.closed.store(true, Ordering::SeqCst);
        inner.cancel.store(true, Ordering::SeqCst);
        let Some(tx) = slot.tx.upgrade() else {
            (inner.shutdown)();
            continue;
        };
        if tx
            .try_send(WsOut::Close {
                code,
                reason: reason.to_string(),
            })
            .is_ok()
        {
            closed += 1;
        } else {
            (inner.shutdown)();
        }
    }
    closed
}

/// WebSocket 写句柄：有界发送队列 + 独立写线程，慢客户端不会阻塞广播/心跳线程。
#[derive(Clone)]
pub struct WsWriter {
    tx: Arc<std::sync::mpsc::SyncSender<WsOut>>,
    inner: Arc<WsWriterInner>,
}

impl WsWriter {
    fn with_limits(
        stream: TcpStream,
        max_frame: usize,
        max_pending: usize,
        deflate: bool,
        scope: &str,
    ) -> std::io::Result<WsWriter> {
        let write_stream = stream.try_clone()?;
        let _ = write_stream.set_write_timeout(Some(Duration::from_secs(10)));
        let stop = stream.try_clone()?;
        let shutdown: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = stop.shutdown(std::net::Shutdown::Both);
        });
        Self::from_sink(
            Box::new(write_stream),
            shutdown,
            Arc::new(AtomicBool::new(false)),
            max_frame,
            max_pending,
            deflate,
            scope,
        )
    }

    /// 用任意写端（TLS 适配器）构造写句柄；`shutdown` 负责强制断开底层连接。
    pub(crate) fn from_sink(
        writer: Box<dyn Write + Send>,
        shutdown: Arc<dyn Fn() + Send + Sync>,
        cancel: Arc<AtomicBool>,
        max_frame: usize,
        max_pending: usize,
        deflate: bool,
        scope: &str,
    ) -> std::io::Result<WsWriter> {
        let (tx, rx) = std::sync::mpsc::sync_channel(256);
        let tx = Arc::new(tx);
        let inner = Arc::new(WsWriterInner {
            pending: AtomicUsize::new(0),
            max_pending: max_pending.max(max_frame),
            max_frame,
            deflate,
            closed: AtomicBool::new(false),
            cancel,
            shutdown,
        });
        let writer_inner = inner.clone();
        thread::Builder::new()
            .name("nebula-ws-writer".to_string())
            .spawn(move || ws_writer_loop(writer, rx, writer_inner))?;
        register_ws_sender(&tx, &inner, scope);
        Ok(WsWriter { tx, inner })
    }

    /// 与读循环共享的取消标记：置位后阻塞读在下一个轮询周期返回关闭。
    pub(crate) fn cancellation_token(&self) -> Arc<AtomicBool> {
        self.inner.cancel.clone()
    }

    /// 发送文本帧。
    pub fn send_text(&self, s: &str) -> std::io::Result<()> {
        self.frame(0x1, s.as_bytes())
    }

    /// 发送二进制帧。
    pub fn send_binary(&self, data: &[u8]) -> std::io::Result<()> {
        self.frame(0x2, data)
    }

    /// 发送 Pong 帧（payload 通常回显 Ping）。
    pub fn send_pong(&self, payload: &[u8]) -> std::io::Result<()> {
        self.frame(0xA, payload)
    }

    /// 发送 Ping 帧。
    pub fn send_ping(&self) -> std::io::Result<()> {
        self.frame(0x9, &[])
    }

    /// 发送关闭帧（1000 正常关闭）。
    pub fn send_close(&self) -> std::io::Result<()> {
        self.send_close_with(1000, "")
    }

    /// 发送带关闭码的关闭帧；写线程发完后关闭套接字。
    pub fn send_close_with(&self, code: u16, reason: &str) -> std::io::Result<()> {
        ws::close_payload(code, reason)?;
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "连接已关闭",
            ));
        }
        match self.tx.try_send(WsOut::Close {
            code,
            reason: reason.to_string(),
        }) {
            Ok(()) => {
                self.inner.closed.store(true, Ordering::SeqCst);
                Ok(())
            }
            Err(_) => {
                self.hard_shutdown();
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "发送队列已满",
                ))
            }
        }
    }

    /// 关闭底层连接（使读取线程在下一个轮询周期退出）。
    pub fn shutdown(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.cancel.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(WsOut::Shutdown);
        (self.inner.shutdown)();
    }

    /// 处理函数返回后调用：让写线程先清空队列，再发送关闭/退出，避免永久阻塞在 recv。
    pub fn finish(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.tx.try_send(WsOut::Shutdown).is_err() {
            self.inner.cancel.store(true, Ordering::SeqCst);
            (self.inner.shutdown)();
        }
    }

    fn hard_shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.cancel.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(WsOut::Shutdown);
        (self.inner.shutdown)();
    }

    fn frame(&self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let control = opcode >= 0x8;
        let limit = if control {
            ws::MAX_CONTROL_PAYLOAD
        } else {
            self.inner.max_frame
        };
        if payload.len() > limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                if control {
                    "控制帧载荷过大"
                } else {
                    "发送消息过大"
                },
            ));
        }
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "连接已关闭",
            ));
        }
        // 协商压缩后先压缩再计队列字节：队列/内存上限按压缩后大小统计。
        // 压缩后没有更小（近似不可压数据）或压缩失败时回退明文，避免线路上反而膨胀。
        let (wire, rsv1) = if !control
            && self.inner.deflate
            && payload.len() >= crate::settings::WS_DEFLATE_MIN_BYTES
        {
            match ws::deflate_payload(payload) {
                Some(compressed) if compressed.len() < payload.len() => (compressed, true),
                _ => (payload.to_vec(), false),
            }
        } else {
            (payload.to_vec(), false)
        };
        let cost = wire.len().saturating_add(32);
        let before = self.inner.pending.fetch_add(cost, Ordering::SeqCst);
        if before.saturating_add(cost) > self.inner.max_pending {
            self.inner.pending.fetch_sub(cost, Ordering::SeqCst);
            self.hard_shutdown();
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "发送队列已满",
            ));
        }
        match self.tx.try_send(WsOut::Data {
            opcode,
            payload: wire,
            rsv1,
            cost,
        }) {
            Ok(()) => Ok(()),
            Err(_) => {
                self.inner.pending.fetch_sub(cost, Ordering::SeqCst);
                self.hard_shutdown();
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "发送队列已满",
                ))
            }
        }
    }
}

fn ws_writer_loop(
    mut stream: Box<dyn Write + Send>,
    rx: std::sync::mpsc::Receiver<WsOut>,
    inner: Arc<WsWriterInner>,
) {
    while let Ok(out) = rx.recv() {
        match out {
            WsOut::Data {
                opcode,
                payload,
                rsv1,
                cost,
            } => {
                let ok = ws::write_frame_rsv1(&mut *stream, opcode, rsv1, &payload).is_ok();
                inner.pending.fetch_sub(cost, Ordering::SeqCst);
                if !ok {
                    break;
                }
            }
            WsOut::Close { code, reason } => {
                if let Ok(payload) = ws::close_payload(code, &reason) {
                    let _ = ws::write_frame(&mut *stream, 0x8, &payload);
                }
                break;
            }
            WsOut::Shutdown => break,
        }
    }
    inner.closed.store(true, Ordering::SeqCst);
    inner.cancel.store(true, Ordering::SeqCst);
    (inner.shutdown)();
}

thread_local! {
    static WS_WRITER: std::cell::RefCell<Option<WsWriter>> = const { std::cell::RefCell::new(None) };
}

/// 当前线程正在处理的 WS 连接的写句柄（由 HTTP 服务端在调用 WS 处理函数前安装， 处理函数据此把句柄登记进广播表 / 注入词库）。
pub fn current_ws_writer() -> Option<WsWriter> {
    WS_WRITER.with(|w| w.borrow().clone())
}

/// 连接处理结束时回收写线程：只入队 Shutdown，写线程清空队列后关闭套接字。
fn finish_current_ws_writer() {
    WS_WRITER.with(|w| {
        if let Some(writer) = w.borrow_mut().take() {
            writer.finish();
        }
    });
}

static ROUTES: OnceLock<Arc<RouteRegistry>> = OnceLock::new();

/// 进程级全局 HTTP 路由表：引擎内置的 创建服务器 与各库注册的路由必须落在同一张表上。
pub fn routes() -> Arc<RouteRegistry> {
    ROUTES
        .get_or_init(|| Arc::new(RouteRegistry::default()))
        .clone()
}

static SERVERS: OnceLock<Mutex<HashMap<String, Weak<HttpServer>>>> = OnceLock::new();

fn servers() -> &'static Mutex<HashMap<String, Weak<HttpServer>>> {
    SERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 解析请求体上限：纯字节数，或带 `KB`/`MB` 后缀（如 `512KB`、`2MB`）。
pub fn parse_body_limit(raw: &str) -> Option<usize> {
    let text = raw.trim().to_ascii_lowercase();
    if text.is_empty() {
        return None;
    }
    let (number, multiplier) = if let Some(v) = text.strip_suffix("mb") {
        (v.trim(), 1024usize * 1024)
    } else if let Some(v) = text.strip_suffix('m') {
        (v.trim(), 1024usize * 1024)
    } else if let Some(v) = text.strip_suffix("kb") {
        (v.trim(), 1024usize)
    } else if let Some(v) = text.strip_suffix('k') {
        (v.trim(), 1024usize)
    } else {
        (text.as_str(), 1usize)
    };
    let value = number.parse::<usize>().ok()?;
    let bytes = value.checked_mul(multiplier)?;
    if bytes == 0 || bytes > MAX_CONFIGURED_BODY_BYTES {
        return None;
    }
    Some(bytes)
}

fn default_body_limit() -> usize {
    let v = crate::settings::HTTP_MAX_BODY_BYTES;
    if v == 0 || v > MAX_CONFIGURED_BODY_BYTES {
        DEFAULT_MAX_BODY_BYTES
    } else {
        v
    }
}

/// 地址归一化：裸端口 / :端口 默认只绑定回环；需要对外监听时必须显式写 0.0.0.0。
pub fn normalize_addr(addr: &str) -> String {
    let a = addr.trim();
    if a.is_empty() {
        return "127.0.0.1:8080".to_string();
    }
    if let Some(port) = a.strip_prefix(':') {
        return format!("127.0.0.1:{}", port);
    }
    if a.chars().all(|c| c.is_ascii_digit()) {
        return format!("127.0.0.1:{}", a);
    }
    a.to_string()
}

/// 创建一个服务器实例并登记（不监听；需再调用 start）。
pub fn create(addr: &str, routes: Arc<RouteRegistry>) -> Arc<HttpServer> {
    STARTED.get_or_init(Instant::now);
    let addr = normalize_addr(addr);
    let s = Arc::new(HttpServer {
        addr: addr.clone(),
        routes,
        router_dic: Mutex::new(None),
        router_compiled: Mutex::new(None),
        route_handler: Mutex::new(None),
        vars: Mutex::new(HashMap::new()),
        running: AtomicBool::new(false),
        max_body: AtomicUsize::new(default_body_limit()),
        max_conns_per_ip: AtomicUsize::new(default_max_conns_per_ip()),
        limits: Mutex::new(ServerLimits::default()),
        tls: Mutex::new(None),
        proxy_protocol: Mutex::new(None),
        #[cfg(test)]
        trust_override: Mutex::new(None),
    });
    let mut table = servers().lock().unwrap();
    if table.len() >= 64 {
        table.retain(|_, weak| weak.strong_count() > 0);
    }
    table.insert(addr.to_string(), Arc::downgrade(&s));
    drop(table);
    s
}

/// 站点根目录（网站根目录）：运行时应用目录下的 public/。
pub fn public_root() -> std::path::PathBuf {
    crate::layout::app_dir_path().join("public")
}

/// 按地址取服务器实例。
pub fn get(addr: &str) -> Option<Arc<HttpServer>> {
    servers()
        .lock()
        .unwrap()
        .get(addr)
        .and_then(Weak::upgrade)
}

/// 已登记的全部服务器（对象已丢弃的条目不再返回）。
pub fn all() -> Vec<Arc<HttpServer>> {
    servers()
        .lock()
        .unwrap()
        .values()
        .filter_map(Weak::upgrade)
        .collect()
}

/// 等待在飞连接归零；返回是否在超时前完成。
fn wait_for_drain(timeout: Duration) -> bool {
    let Some(deadline) = Instant::now().checked_add(timeout) else {
        return false;
    };
    loop {
        if ACTIVE_CONNS.load(Ordering::SeqCst) == 0 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// 停止全部监听并等待在飞连接结束（`终止服务器 <延迟毫秒>` 与进程退出共用）。
///
/// 从请求线程内调用时立即返回 `true`，drain 放到后台线程，避免等待当前请求自身
/// 造成死锁；从启动/信号线程调用时阻塞到连接归零或超时。
pub fn shutdown_and_drain(timeout: Duration) -> bool {
    set_ready(false);
    for server in all() {
        if server.is_running() {
            server.close();
        }
    }
    // 长连接不结束，drain 只能等到超时。先统一发 1001 并置位读取消标记，读循环在
    // 下个轮询周期退出；不等待对端回关闭帧，避免恶意/失联客户端拖住停机。
    let _ = close_active_websockets(1001, "server shutting down");
    if request_info().is_some() {
        thread::spawn(move || {
            let _ = wait_for_drain(timeout);
        });
        true
    } else {
        wait_for_drain(timeout)
    }
}

struct ParsedHttp {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    /// 流式 multipart 的解析结果；正文没有进入 `body`。
    uploads: Option<crate::multipart::Uploads>,
    /// 客户端是否希望复用连接（HTTP/1.1 默认复用，HTTP/1.0 需显式 keep-alive）。
    keep_alive: bool,
    /// 本次请求是否精确停在字节边界，可安全复用连接（chunked 解码会预读，故不可复用）。
    reusable: bool,
}

/// 一次读取的结果：客户端直接关闭、请求过大、请求格式错误、服务端错误或完整请求。
enum ReadHttp {
    Empty,
    /// 请求头在绝对截止时间内没有收完（Slowloris）。
    HeaderTimeout,
    TooLarge,
    BadRequest,
    InternalError,
    Request(ParsedHttp),
}

/// 按服务器实例的运行期上限与普通请求体上限，计算一次 multipart 请求的限制。
fn multipart_limits(srv: &ServerLimits, max_body: usize) -> crate::multipart::Limits {
    crate::multipart::Limits::from_parts(
        srv.multipart_max_bytes,
        srv.stream_body_bytes,
        max_body,
        srv.multipart_max_file_bytes as u64,
        srv.multipart_max_files,
        srv.multipart_max_field_bytes as u64,
    )
}

/// 从任意字节流读取一个 HTTP/1.1 请求（头部 + 正文）。
/// TLS 流与明文 TcpStream 共用，避免两套解析逻辑出现安全差异。
///
/// 支持 Content-Length 定长正文和 Transfer-Encoding: chunked；分块正文按块增量解码，
/// 累计超过上限立即返回 413；分块 + multipart 时把增量解码器直接交给流式解析器，
/// 正文不进入内存。
///
/// 正文总字节上限的统一策略：普通请求（定长与 chunked）只受 `max_body` 约束；
/// 流式 multipart 受 `min(HTTP_MAX_STREAM_BODY_BYTES, MULTIPART_MAX_BYTES)`
/// 约束（`MULTIPART_MAX_BYTES == 0` 时回退到 `max_body`），见
/// [`crate::multipart::resolve_max_total`]。multipart 的 Content-Length 超过该
/// 上限时在读取正文之前直接 413；chunked 则在累计超限的块边界 413，并停止读取、
/// 丢弃已落盘的临时文件。
///
/// 重复且不一致的 Content-Length、非数字长度、不支持的 Transfer-Encoding、
/// 同时出现 Content-Length 与 Transfer-Encoding（请求走私），以及提前断开的正文
/// 都返回 400。
fn read_http_pending<S: Read>(
    stream: &mut S,
    pending: &mut Vec<u8>,
    max_body: usize,
    header_timeout: Duration,
    srv_limits: &ServerLimits,
) -> std::io::Result<ReadHttp> {
    // 长连接：上一次请求多读到的字节在这里继续使用，保证流水线请求不丢失。
    let mut buf: Vec<u8> = std::mem::take(pending);
    let mut tmp = [0u8; 4096];
    let mut scanned = 0usize;
    // 请求头阶段用绝对截止时间，而不是「每次读超时就从头计时」：
    // 慢速客户端持续发 1 字节也无法把连接无限续期。
    let header_started = Instant::now();
    let header_end = loop {
        // 先看缓冲区里是否已经有完整请求头（长连接上次多读的流水线字节），避免无谓阻塞。
        if let Some(end) = find_subslice(&buf, b"\r\n\r\n").map(|p| p + 4) {
            if has_bare_lf(&buf[..end], scanned) {
                return Ok(ReadHttp::BadRequest);
            }
            break end;
        }
        if header_started.elapsed() > header_timeout {
            return Ok(ReadHttp::HeaderTimeout);
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(ReadHttp::Empty);
        }
        buf.extend_from_slice(&tmp[..n]);
        // 头部区域只允许 CRLF；裸 LF 会让不同实现的边界判定产生分歧。
        // 已经收全头部时只检查到头部结束，避免把正文里的 LF 当成格式错误。
        let found = find_subslice(&buf, b"\r\n\r\n").map(|p| p + 4);
        let header_limit = found.unwrap_or(buf.len());
        if has_bare_lf(&buf[..header_limit], scanned) {
            return Ok(ReadHttp::BadRequest);
        }
        scanned = buf.len();
        if let Some(end) = found {
            break end;
        }
        if header_started.elapsed() > header_timeout {
            return Ok(ReadHttp::HeaderTimeout);
        }
        if buf.len() > (1 << 20) {
            return Ok(ReadHttp::TooLarge);
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    // 请求行必须严格是「方法 SP 目标 SP 版本」，多空格/缺版本一律 400。
    let mut rl = req_line.split(' ');
    let method = rl.next().unwrap_or("").to_string();
    let target = rl.next().unwrap_or("").to_string();
    let version = rl.next().unwrap_or("");
    if method.is_empty()
        || target.is_empty()
        || rl.next().is_some()
        || !valid_header_name(&method)
        || !matches!(version, "HTTP/1.1" | "HTTP/1.0")
    {
        return Ok(ReadHttp::BadRequest);
    }
    // 源服务器不接受 absolute-form；否则前置代理与源站会解析出不同的路径。
    let target_head = target.get(..8).unwrap_or(&target).to_ascii_lowercase();
    if target_head.starts_with("http://") || target_head.starts_with("https://") {
        return Ok(ReadHttp::BadRequest);
    }

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut content_length: Option<usize> = None;
    let mut transfer_encodings: Vec<String> = Vec::new();
    let mut framing_bad = false;
    for l in lines {
        if l.is_empty() {
            continue;
        }
        // obs-fold（续行）已废弃，且在代理链里无法安全地重建原值。
        if l.starts_with(' ') || l.starts_with('\t') {
            return Ok(ReadHttp::BadRequest);
        }
        let Some((raw_name, raw_value)) = l.split_once(':') else {
            return Ok(ReadHttp::BadRequest);
        };
        let name = raw_name.trim();
        if name.is_empty() || name.len() > 1024 || !valid_header_name(name) {
            return Ok(ReadHttp::BadRequest);
        }
        let k = name.to_ascii_lowercase();
        let v = raw_value.trim().to_string();
        // 重复的 Authorization / Host 会让边缘设备与源站看到不同身份，直接拒绝。
        if let Some(prev) = headers.get(&k) {
            if (k == "authorization" || k == "host") && prev != &v {
                framing_bad = true;
            }
        }
        if k == "content-length" {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                framing_bad = true;
            } else {
                match v.parse::<usize>() {
                    Ok(n) => match content_length {
                        Some(old) if old != n => framing_bad = true,
                        Some(_) => {}
                        None => content_length = Some(n),
                    },
                    // 纯数字但超出 usize：一定大于上限，按 413 处理。
                    Err(_) => return Ok(ReadHttp::TooLarge),
                }
            }
        } else if k == "transfer-encoding" {
            transfer_encodings.push(v.clone());
        }
        headers.insert(k, v);
    }
    if framing_bad {
        return Ok(ReadHttp::BadRequest);
    }
    // RFC 9112：HTTP/1.1 必须携带 Host，缺失时按 400 处理。
    if version == "HTTP/1.1" && !headers.contains_key("host") {
        return Ok(ReadHttp::BadRequest);
    }

    // 只接受恰好一个 chunked 或一个 identity。重复、未知编码、chunked 与 identity
    // 混用都无法安全确定正文边界，统一按 400 拒绝。
    let mut chunked = false;
    let mut identity = false;
    let mut te_bad = false;
    for value in &transfer_encodings {
        for raw in value.split(',') {
            match raw.trim().to_ascii_lowercase().as_str() {
                "chunked" if !chunked => chunked = true,
                "identity" if !identity => identity = true,
                _ => te_bad = true,
            }
        }
    }
    if te_bad
        || (chunked && identity)
        || (!transfer_encodings.is_empty() && content_length.is_some())
    {
        return Ok(ReadHttp::BadRequest);
    }

    // 本次请求在 buf 中实际消耗到的位置；用于把多读到的流水线字节留给下一次请求。
    let mut consumed = header_end;
    // chunked 解码器会预读，无法可靠还原边界，因此分块请求不参与长连接复用。
    let mut reusable = true;
    let mut uploads: Option<crate::multipart::Uploads> = None;
    let body = if chunked {
        reusable = false;
        let prefix = &buf[header_end..];
        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        // 分块 + 流式 multipart：把增量解码器直接交给 multipart 解析器，正文边解码
        // 边落盘，不先聚合成 Vec。开关关闭时仍走下面的整体缓冲路径。
        if crate::settings::MULTIPART_STREAM
            && crate::multipart::is_multipart_form_data(content_type)
        {
            let Some(boundary) = crate::multipart::boundary_from_content_type(content_type) else {
                return Ok(ReadHttp::BadRequest);
            };
            // chunked 没有 Content-Length，正文总字节上限由 multipart 专用上限与流式
            // 总上限取较小者（普通请求体上限只约束非 multipart 正文）。解析器不需要
            // 长度提示（等价于传 None），这里也不伪造 Content-Length，否则会提前截断
            // 或把下一个请求读进正文。
            let limits = multipart_limits(srv_limits, max_body);
            let mut reader =
                chunked::ChunkedReader::new(prefix, &mut *stream, limits.max_total as usize);
            match crate::multipart::parse_stream(&mut reader, &boundary, &limits) {
                Ok(parsed) => {
                    // 解析器停在结束 boundary；把剩余的块尾与 trailer 也读掉，既校验
                    // framing，也保证字节流精确停在请求边界。
                    match reader.drain() {
                        Ok(()) => {
                            debug_assert!(reader.is_done(), "chunked 解码器没有停在请求边界");
                            uploads = Some(parsed);
                            Vec::new()
                        }
                        Err(ChunkError::Io(e)) => return Err(e),
                        Err(ChunkError::TooLarge) => return Ok(ReadHttp::TooLarge),
                        Err(ChunkError::Malformed) => return Ok(ReadHttp::BadRequest),
                    }
                }
                Err(crate::multipart::MultipartError::TooLarge { .. }) => {
                    return Ok(ReadHttp::TooLarge)
                }
                Err(crate::multipart::MultipartError::BadRequest(_)) => {
                    return Ok(ReadHttp::BadRequest)
                }
                Err(crate::multipart::MultipartError::Io(_)) => {
                    // 解析器把分块解码器的 io::Error 包装成 Io；结构化原因还在解码器
                    // 里，按它还原 413/400，其余（连接中断等）按 500 处理。
                    match reader.error() {
                        Some(ChunkError::TooLarge) => return Ok(ReadHttp::TooLarge),
                        Some(ChunkError::Malformed) => return Ok(ReadHttp::BadRequest),
                        _ => return Ok(ReadHttp::InternalError),
                    }
                }
            }
        } else {
            match chunked::decode(prefix, stream, max_body) {
                Ok(body) => body,
                Err(ChunkError::Io(e)) => return Err(e),
                Err(ChunkError::TooLarge) => return Ok(ReadHttp::TooLarge),
                Err(ChunkError::Malformed) => return Ok(ReadHttp::BadRequest),
            }
        }
    } else {
        let content_length = content_length.unwrap_or(0);
        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        // 流式 multipart：正文不进入内存，直接解析到临时文件；定长正文按
        // Content-Length 截断，避免把流水线里的下一个请求读进正文。
        if crate::settings::MULTIPART_STREAM
            && crate::multipart::is_multipart_form_data(content_type)
        {
            let Some(boundary) = crate::multipart::boundary_from_content_type(content_type) else {
                return Ok(ReadHttp::BadRequest);
            };
            // 已知长度：超过 multipart 总上限（含流式总上限）时在读正文之前拒绝，
            // 不创建临时目录，也不消耗连接上的正文。
            let limits = multipart_limits(srv_limits, max_body);
            if content_length as u64 > limits.max_total {
                return Ok(ReadHttp::TooLarge);
            }
            let prefix = &buf[header_end..];
            let mut reader = std::io::Cursor::new(prefix)
                .chain(stream)
                .take(content_length as u64);
            match crate::multipart::parse_stream(&mut reader, &boundary, &limits) {
                Ok(parsed) => {
                    uploads = Some(parsed);
                    consumed = header_end.saturating_add(content_length);
                    Vec::new()
                }
                Err(crate::multipart::MultipartError::TooLarge { .. }) => {
                    return Ok(ReadHttp::TooLarge)
                }
                Err(crate::multipart::MultipartError::BadRequest(_)) => {
                    return Ok(ReadHttp::BadRequest)
                }
                Err(crate::multipart::MultipartError::Io(_)) => return Ok(ReadHttp::InternalError),
            }
        } else {
            if content_length > max_body {
                return Ok(ReadHttp::TooLarge);
            }
            let Some(body_end) = header_end.checked_add(content_length) else {
                return Ok(ReadHttp::TooLarge);
            };
            while buf.len() < body_end {
                let n = stream.read(&mut tmp)?;
                if n == 0 {
                    return Ok(ReadHttp::BadRequest);
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            // 只取 Content-Length 指定的字节；多读到的流水线字节留给下一次请求。
            consumed = body_end;
            buf[header_end..body_end].to_vec()
        }
    };
    // 把超出本次请求的字节保留给下一个请求；chunked 无法确定边界，直接丢弃并关闭。
    if reusable {
        let cut = consumed.min(buf.len());
        *pending = buf.split_off(cut);
    } else {
        pending.clear();
    }
    let keep_alive = connection_keep_alive(version, &headers);
    Ok(ReadHttp::Request(ParsedHttp {
        method,
        target,
        headers,
        body,
        uploads,
        keep_alive,
        reusable,
    }))
}

/// HTTP/1.1 默认复用连接；HTTP/1.0 只有显式 `Connection: keep-alive` 才复用。
fn connection_keep_alive(version: &str, headers: &HashMap<String, String>) -> bool {
    let tokens = headers
        .get("connection")
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_default();
    let has = |token: &str| tokens.split(',').any(|t| t.trim() == token);
    if version == "HTTP/1.0" {
        has("keep-alive")
    } else {
        !has("close")
    }
}

/// 测试用简化入口：单次读取，忽略流水线残留。
#[cfg(test)]
fn read_http<S: Read>(stream: &mut S, max_body: usize) -> std::io::Result<ReadHttp> {
    let mut pending = Vec::new();
    read_http_pending(
        stream,
        &mut pending,
        max_body,
        Duration::from_millis(crate::settings::HTTP_HEADER_TIMEOUT_MS),
        &ServerLimits::default(),
    )
}

fn write_error<S: Write>(stream: &mut S, status: u16, text: &str) -> std::io::Result<()> {
    let mut resp = HttpResponse::text(text);
    resp.status = status;
    write_response(stream, &resp, &HashMap::new(), false)
}

fn write_too_large<S: Write>(stream: &mut S) -> std::io::Result<()> {
    write_error(stream, 413, "Payload Too Large")
}

fn write_bad_request<S: Write>(stream: &mut S) -> std::io::Result<()> {
    write_error(stream, 400, "Bad Request")
}

fn write_request_timeout<S: Write>(stream: &mut S) -> std::io::Result<()> {
    write_error(stream, 408, "Request Timeout")
}

/// 超限响应写出后短暂丢弃剩余输入，避免 Windows 在未读数据上直接 RST 导致客户端收不到状态码。
fn drain_briefly(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut buf = [0u8; 8192];
    let mut drained = 0usize;
    while drained < 256 * 1024 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(_) => break,
        }
    }
}

/// 把流式上传结果挂到当前线程；Drop 时恢复安装前的上下文并清理本次临时目录。
struct UploadsScope {
    previous: Option<crate::multipart::Uploads>,
}

impl Drop for UploadsScope {
    fn drop(&mut self) {
        // 返回值是本次上传，在这里析构并删除临时目录；previous 恢复为当前上下文。
        let _ = crate::multipart::set_current(self.previous.take());
    }
}

fn install_uploads(uploads: Option<crate::multipart::Uploads>) -> UploadsScope {
    UploadsScope {
        previous: crate::multipart::set_current(uploads),
    }
}

fn handle_conn(
    mut stream: TcpStream,
    server: Arc<HttpServer>,
    mut guard: ConnGuard,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(CONN_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONN_TIMEOUT));
    let peer = stream.peer_addr().ok();
    // 明文 HTTP/2：客户端直接以 h2c 前导开头，转交异步 h2 服务端。
    // 默认只接受回环来源的 h2c，避免公网明文端口绕过连接数模型或造成代理协议混淆。
    if crate::settings::bool_of("HTTP2_ENABLED", crate::settings::HTTP2_ENABLED)
        && h2serve::looks_like_h2c(&stream)
    {
        let loopback = peer.map(|a| a.ip().is_loopback()).unwrap_or(false);
        if crate::settings::bool_of(
            "HTTP2_PRIOR_KNOWLEDGE_ANY",
            crate::settings::HTTP2_PRIOR_KNOWLEDGE_ANY,
        ) || loopback
        {
            return h2serve::serve_plain(stream, server, peer, guard);
        }
        let _ = write_bad_request(&mut stream);
        let _ = stream.flush();
        return Ok(());
    }
    let mut remote = peer.map(|a| a.to_string()).unwrap_or_default();
    let mut pending: Vec<u8> = Vec::new();
    let limits = server.limits();
    let max_requests = limits.keepalive_max_requests;
    let mut served = 0usize;
    loop {
        // 长连接等待下一请求时使用更短的读超时，空闲连接不会长期占用名额。
        if served > 0 && limits.keepalive_idle_ms > 0 {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(limits.keepalive_idle_ms)));
        }
        let parsed = match read_http_pending(
            &mut stream,
            &mut pending,
            server.max_body(),
            Duration::from_millis(limits.header_timeout_ms),
            &limits,
        )? {
            ReadHttp::Empty => return Ok(()),
            ReadHttp::HeaderTimeout => {
                let r = write_request_timeout(&mut stream);
                let _ = stream.flush();
                return r;
            }
            ReadHttp::TooLarge => {
                let r = write_too_large(&mut stream);
                let _ = stream.flush();
                drain_briefly(&mut stream);
                return r;
            }
            ReadHttp::BadRequest => {
                let r = write_bad_request(&mut stream);
                let _ = stream.flush();
                drain_briefly(&mut stream);
                return r;
            }
            ReadHttp::InternalError => {
                return write_error(&mut stream, 500, "Internal Server Error")
            }
            ReadHttp::Request(p) => p,
        };
        // 首请求收完头后归还半开配额，并把每 IP 名额改绑到真实客户端 IP。
        if served == 0 {
            guard.mark_headers_done();
            if let Some(peer) = peer {
                if !bind_client_conn(&server, peer, &parsed.headers, &mut guard, &mut remote) {
                    return Ok(());
                }
            }
        }
        let keep_alive = parsed.keep_alive
            && parsed.reusable
            && max_requests > 0
            && served + 1 < max_requests
            && server.is_running();
        let (path, query) = split_target(&parsed.target);

        if parsed.method.eq_ignore_ascii_case("OPTIONS") && cors_enabled() {
            let mut hs = HashMap::new();
            let allowed = server.routes.allowed_methods(&path);
            if !allowed.is_empty() && allowed[0] != "*" {
                hs.insert("Allow".to_string(), allowed.join(", "));
            }
            write_response(
                &mut stream,
                &HttpResponse {
                    status: 204,
                    content_type: "text/plain; charset=utf-8".to_string(),
                    body: Vec::new(),
                },
                &hs,
                keep_alive,
            )?;
            stream.flush()?;
            served += 1;
            if !keep_alive {
                return Ok(());
            }
            continue;
        }

        if ws::is_upgrade(&parsed.headers) {
            let plan = match prepare_ws(&server, &parsed, &path, query.clone(), &remote) {
                Ok(plan) => plan,
                Err((resp, hs)) => {
                    write_response(&mut stream, &resp, &hs, false)?;
                    stream.flush()?;
                    return Ok(());
                }
            };
            let writer = match stream
                .try_clone()
                .map_err(|_| ())
                .and_then(|s| {
                    WsWriter::with_limits(
                        s,
                        limits.ws_max_message,
                        limits.ws_max_queue,
                        plan.deflate,
                        &path,
                    )
                    .map_err(|_| ())
                })
            {
                Ok(w) => w,
                Err(_) => {
                    write_response(
                        &mut stream,
                        &HttpResponse::not_found(),
                        &HashMap::new(),
                        false,
                    )?;
                    return Ok(());
                }
            };
            let cancel = writer.cancellation_token();
            WS_WRITER.with(|w| *w.borrow_mut() = Some(writer));
            let conn = match ws::WsConn::accept_with_cancel(
                stream,
                &plan.key,
                plan.selected.as_deref(),
                limits.ws_max_message,
                limits.ws_idle_ms,
                cancel,
                plan.deflate,
            ) {
                Ok(conn) => conn,
                Err(e) => {
                    finish_current_ws_writer();
                    return Err(e);
                }
            };
            (plan.handler)(conn, &plan.req);
            finish_current_ws_writer();
            return Ok(());
        }

        let req = build_request(
            &parsed.method,
            &path,
            query,
            parsed.headers,
            parsed.body,
            &remote,
        );
        let _uploads = install_uploads(parsed.uploads);
        let head_only = req.method.eq_ignore_ascii_case("HEAD");
        let scope = if head_only {
            None
        } else {
            Some(StreamScope::install(Box::new(DirectSink {
                stream: &mut stream as *mut TcpStream,
                keep_alive,
            })))
        };
        let (resp, hs) = dispatch_request(&server, &req, false);
        let streamed = match &scope {
            Some(s) => s.finish(),
            None => false,
        };
        drop(scope);
        if !streamed {
            write_response(&mut stream, &resp, &hs, keep_alive)?;
        }
        stream.flush()?;
        served += 1;
        if !keep_alive {
            return Ok(());
        }
    }
}

/// WebSocket 升级前的校验结果：握手参数、构建好的请求与路由处理函数。
struct WsPlan {
    key: String,
    selected: Option<String>,
    deflate: bool,
    req: HttpRequest,
    handler: crate::http_types::WsHandler,
}

/// 校验 Origin / 版本 / 密钥 / 子协议并解析路由；失败时返回应回写的响应。
fn prepare_ws(
    server: &Arc<HttpServer>,
    parsed: &ParsedHttp,
    path: &str,
    query: HashMap<String, String>,
    remote: &str,
) -> Result<WsPlan, (HttpResponse, HashMap<String, String>)> {
    let reject =
        |status: u16, body: &[u8]| -> Result<WsPlan, (HttpResponse, HashMap<String, String>)> {
            let mut resp = HttpResponse::not_found();
            resp.status = status;
            resp.body = body.to_vec();
            Err((resp, HashMap::new()))
        };
    if !ws_origin_allowed(&parsed.headers) {
        // 与未注册路由统一返回 404，避免用状态码差异枚举 WS 路由。
        return Err((HttpResponse::not_found(), HashMap::new()));
    }
    let key = parsed
        .headers
        .get("sec-websocket-key")
        .cloned()
        .unwrap_or_default();
    if !ws::valid_sec_key(&key) {
        return reject(400, b"Invalid WebSocket key");
    }
    let version_ok = parsed
        .headers
        .get("sec-websocket-version")
        .map(|v| v.trim() == "13")
        .unwrap_or(false);
    if !version_ok {
        return reject(400, b"Unsupported WebSocket version");
    }
    // 启动期：WS 端点同样在 `[广播函数]服务器启动` 里注册，先等它出现再判未命中，
    // 否则面板刚打开时首个握手会拿到 404。
    wait_startup_route(|| server.routes.find_ws_route(path).is_some());
    let Some(route) = server.routes.find_ws_route(path) else {
        return Err((HttpResponse::not_found(), HashMap::new()));
    };
    let offered = parsed
        .headers
        .get("sec-websocket-protocol")
        .map(|v| ws::parse_protocols(v))
        .unwrap_or_default();
    let selected = if route.protocols.is_empty() {
        None
    } else if let Some(p) = ws::select_protocol(&offered, &route.protocols) {
        Some(p)
    } else if offered.is_empty() {
        None
    } else {
        return reject(400, b"Unsupported WebSocket subprotocol");
    };
    // 压缩协商：总开关、路由开关、客户端提议三者同时满足才启用；
    // 不认识的扩展或无法满足的参数（如 server_max_window_bits）按 RFC 7692 安全忽略。
    let deflate = crate::settings::WS_DEFLATE
        && route.allow_deflate
        && parsed
            .headers
            .get("sec-websocket-extensions")
            .map(|v| ws::accepts_deflate(v))
            .unwrap_or(false);
    let mut headers = parsed.headers.clone();
    if let Some(p) = &selected {
        headers.insert("sec-websocket-protocol".to_string(), p.clone());
    }
    let mut req = build_request(
        &parsed.method,
        path,
        query.clone(),
        headers,
        Vec::new(),
        remote,
    );
    req.params = route.params;
    set_request_info(ServerRequestInfo {
        url_path: path.to_string(),
        method: parsed.method.clone(),
        query,
        remote_addr: req.remote_addr.clone(),
    });
    set_request_headers(&req.headers);
    Ok(WsPlan {
        key,
        selected,
        deflate,
        req,
        handler: route.handler,
    })
}

/// TLS 连接入口：复用同一套请求解析与路由，WebSocket 升级走拆分后的 TLS 读写端。
fn handle_tls_conn(
    mut stream: h2serve::SyncTlsStream,
    server: Arc<HttpServer>,
    peer: Option<SocketAddr>,
    mut guard: ConnGuard,
) -> std::io::Result<()> {
    let mut remote = peer.map(|a| a.to_string()).unwrap_or_default();
    let mut pending: Vec<u8> = Vec::new();
    let limits = server.limits();
    let max_requests = limits.keepalive_max_requests;
    let mut served = 0usize;
    loop {
        let parsed = match read_http_pending(
            &mut stream,
            &mut pending,
            server.max_body(),
            Duration::from_millis(limits.header_timeout_ms),
            &limits,
        )? {
            ReadHttp::Empty => return Ok(()),
            ReadHttp::HeaderTimeout => {
                write_request_timeout(&mut stream)?;
                stream.flush()?;
                return Ok(());
            }
            ReadHttp::TooLarge => {
                write_too_large(&mut stream)?;
                stream.flush()?;
                return Ok(());
            }
            ReadHttp::BadRequest => {
                write_bad_request(&mut stream)?;
                stream.flush()?;
                return Ok(());
            }
            ReadHttp::InternalError => {
                write_error(&mut stream, 500, "Internal Server Error")?;
                stream.flush()?;
                return Ok(());
            }
            ReadHttp::Request(p) => p,
        };
        // 首请求收完头后归还半开配额并改绑真实客户端 IP。
        if served == 0 {
            guard.mark_headers_done();
            if let Some(peer) = peer {
                if !bind_client_conn(&server, peer, &parsed.headers, &mut guard, &mut remote) {
                    return Ok(());
                }
            }
        }
        let keep_alive = parsed.keep_alive
            && parsed.reusable
            && max_requests > 0
            && served + 1 < max_requests
            && server.is_running();
        let (path, query) = split_target(&parsed.target);

        if ws::is_upgrade(&parsed.headers) {
            let plan = match prepare_ws(&server, &parsed, &path, query.clone(), &remote) {
                Ok(plan) => plan,
                Err((resp, hs)) => {
                    write_response(&mut stream, &resp, &hs, false)?;
                    stream.flush()?;
                    return Ok(());
                }
            };
            let (tls, raw) = stream.into_parts();
            let cancel = Arc::new(AtomicBool::new(false));
            let (reader, sink, shutdown) = wss::split(tls, raw, cancel.clone());
            let writer = match WsWriter::from_sink(
                Box::new(sink.clone()),
                shutdown,
                cancel.clone(),
                limits.ws_max_message,
                limits.ws_max_queue,
                plan.deflate,
                &path,
            ) {
                Ok(w) => w,
                Err(_) => return Ok(()),
            };
            WS_WRITER.with(|w| *w.borrow_mut() = Some(writer));
            let conn = match ws::WsConn::accept_split(
                Box::new(sink),
                Box::new(reader),
                &plan.key,
                plan.selected.as_deref(),
                limits.ws_max_message,
                limits.ws_idle_ms,
                cancel,
                plan.deflate,
            ) {
                Ok(conn) => conn,
                Err(_) => {
                    finish_current_ws_writer();
                    return Ok(());
                }
            };
            (plan.handler)(conn, &plan.req);
            finish_current_ws_writer();
            return Ok(());
        }

        if parsed.method.eq_ignore_ascii_case("OPTIONS") && cors_enabled() {
            write_response(
                &mut stream,
                &HttpResponse {
                    status: 204,
                    content_type: "text/plain; charset=utf-8".to_string(),
                    body: Vec::new(),
                },
                &HashMap::new(),
                keep_alive,
            )?;
            stream.flush()?;
            served += 1;
            if !keep_alive {
                return Ok(());
            }
            continue;
        }

        let req = build_request(
            &parsed.method,
            &path,
            query,
            parsed.headers,
            parsed.body,
            &remote,
        );
        let _uploads = install_uploads(parsed.uploads);
        let head_only = req.method.eq_ignore_ascii_case("HEAD");
        let scope = if head_only {
            None
        } else {
            Some(StreamScope::install(Box::new(DirectSink {
                stream: &mut stream as *mut h2serve::SyncTlsStream,
                keep_alive,
            })))
        };
        let (resp, hs) = dispatch_request(&server, &req, true);
        let streamed = match &scope {
            Some(s) => s.finish(),
            None => false,
        };
        drop(scope);
        if !streamed {
            write_response(&mut stream, &resp, &hs, keep_alive)?;
        }
        stream.flush()?;
        served += 1;
        if !keep_alive {
            return Ok(());
        }
    }
}

/// 启动期轮询间隔。
const STARTUP_ROUTE_POLL: Duration = Duration::from_millis(20);

/// 内置运维端点：它们不进路由表，启动期不能跟着等，否则健康检查会被启动拖住。
fn is_ops_path(path: &str) -> bool {
    matches!(path, "/healthz" | "/readyz" | "/metrics")
}

/// 启动期路由等待：启动窗口内轮询，直到目标路由出现（正常分发）、
/// 启动全部结束（确实没注册，按 404 处理）或整个启动窗口到期为止。
///
/// 服务器在启动词库 `main` 里就监听，而路由要等各库 `[广播函数]服务器启动`
/// 编译完词库才注册；词库编译慢时先打开的 WebUI 会全部拿到 404，这里把这几秒等掉。
///
/// 等待上限必须按**全局**启动时刻计算：启动广播允许常驻处理器，它们不返回时
/// `startup_pending()` 会一直为真，逐个请求重新计时会让未注册路径每次卡满 10 秒。
fn wait_startup_route(ready: impl Fn() -> bool) {
    if ready() {
        return;
    }
    let Some(deadline) = crate::broadcast::startup_wait_deadline() else {
        return;
    };
    while Instant::now() < deadline && crate::broadcast::startup_pending() {
        thread::sleep(STARTUP_ROUTE_POLL);
        if ready() {
            return;
        }
    }
}

/// 路由/网页词库/静态回退 + 词库设置的响应状态、头与原始正文。
fn dispatch_request(
    server: &Arc<HttpServer>,
    req: &HttpRequest,
    secure: bool,
) -> (HttpResponse, HashMap<String, String>) {
    REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
    let out = dispatch_inner(server, req, secure);
    count_response(out.0.status);
    out
}

fn dispatch_inner(
    server: &Arc<HttpServer>,
    req: &HttpRequest,
    secure: bool,
) -> (HttpResponse, HashMap<String, String>) {
    // 请求级能力作用域：模板渲染、健康检查与静态回退都继承进入请求时的策略。
    let _request_scope = crate::capability::capture_scope().enter();
    set_request_info(ServerRequestInfo {
        url_path: req.path.clone(),
        method: req.method.clone(),
        query: req.query.clone(),
        remote_addr: req.remote_addr.clone(),
    });
    set_request_headers(&req.headers);
    set_request_secure(secure);
    set_request_body(req.body.clone());

    if let Some(resp) = crate::session::csrf_guard(req) {
        return (resp, HashMap::new());
    }

    let mut req = req.clone();
    // 启动期：库还在 `[广播函数]服务器启动` 里编译词库、注册路由，先等目标路由出现再分发，
    // 否则词库编译慢时先打开的 WebUI 会被判成 404（页面、静态资源与 WS 握手同理）。
    if !is_ops_path(&req.path) {
        wait_startup_route(|| server.routes.find_with_params(&req.method, &req.path).is_some());
    }
    let mut extra: HashMap<String, String> = HashMap::new();

    let resp = match server.routes.find_with_params(&req.method, &req.path) {
        Some((h, params)) => {
            req.params = params;
            h(&req)
        }
        None => {
            // 未命中时才扫描整张表生成 Allow：命中路径每请求只拿一次路由读锁。
            let allowed = server.routes.allowed_methods(&req.path);
            if req.method.eq_ignore_ascii_case("OPTIONS")
                && !allowed.is_empty()
                && allowed[0] != "*"
            {
                extra.insert("Allow".to_string(), allowed.join(", "));
                HttpResponse {
                    status: 204,
                    content_type: "text/plain; charset=utf-8".to_string(),
                    body: Vec::new(),
                }
            } else if !allowed.is_empty()
                && allowed[0] != "*"
                && !allowed.iter().any(|m| m.eq_ignore_ascii_case(&req.method))
            {
                extra.insert("Allow".to_string(), allowed.join(", "));
                let mut r = HttpResponse::text("method not allowed");
                r.status = 405;
                r
            } else {
                health_endpoint(&req, server)
                    .or_else(|| {
                        server
                            .route_handler()
                            .map(|h| crate::webdic::serve_with_route_func(&h, &req.path, &req))
                            // 路由函数没有输出、也没有显式设置状态时视为未命中；
                            // 已开始流式输出时正文可以为空，同样算命中。
                            .filter(|r| {
                                !(r.body.is_empty()
                                    && r.status == 200
                                    && peek_response_status() == 0
                                    && !stream_started())
                            })
                    })
                    .or_else(|| {
                        let routed = crate::webdic::serve_with_router(
                            server.router_dic().as_deref(),
                            server.router_compiled().as_deref(),
                            &req.path,
                            &req,
                        );
                        // 路由词库没有输出、也没有显式设置状态时视为未命中：
                        // 回落到静态资源 / 404，避免把“不存在”伪装成 200 空体。
                        routed.filter(|r| {
                            !(r.body.is_empty()
                                && r.status == 200
                                && peek_response_status() == 0
                                && !stream_started())
                        })
                    })
                    .or_else(|| static_fallback(&req.path))
                    .unwrap_or_else(HttpResponse::not_found)
            }
        }
    };

    let mut resp = resp;
    let st = take_response_status();
    if st != 0 {
        resp.status = st;
    }
    let mut hs = take_response_headers();
    if let Some(ct) = hs.get("Content-Type").or_else(|| hs.get("content-type")) {
        resp.content_type = ct.clone();
    }
    if let Some(body) = take_response_body() {
        resp.body = body;
    }
    // 没有流式输出端时，$输出片段$ 暂存的片段并到正文最前面（先于词库的正常输出）。
    if !STREAM_STARTED.with(|s| s.get()) {
        let buffered = take_stream_buffer();
        if !buffered.is_empty() {
            let mut body = buffered;
            body.extend_from_slice(&resp.body);
            resp.body = body;
        }
    } else {
        let _ = take_stream_buffer();
    }
    for (k, v) in extra {
        hs.insert(k, v);
    }
    (resp, hs)
}

fn build_request(
    method: &str,
    path: &str,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    remote: &str,
) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        params: HashMap::new(),
        query,
        headers,
        body,
        remote_addr: remote.to_string(),
    }
}

/// 静态回退：站点根目录 public/<path>，/ 映射为 index.wn。
///
/// 先取元数据（不读正文），按 Accept-Encoding 选择同目录的 `<path>.br` /
/// `<path>.gz` 预压缩文件（只读，不现场压缩）；ETag / Last-Modified / Range
/// 都针对实际发送的字节计算，并处理 If-None-Match / If-Modified-Since /
/// If-Range 与单段/多段 Range。正文通过线程局部的 [`StaticResponseFile`] 交给
/// `write_response` 流式复制，不把整个文件读进内存。
fn static_fallback(path: &str) -> Option<HttpResponse> {
    let rel = if path == "/" {
        "index.wn"
    } else {
        path.trim_start_matches('/')
    };
    let base = public_root().to_string_lossy().to_string();
    serve_static(&base, rel, None)
}

/// 直出任意文件（供 `$输出静态` 使用，复用静态回退的协商与流式发送）。
///
/// 返回 false 表示文件不存在或无法作为静态资源提供，调用方按 404 处理。
pub(crate) fn serve_static_file(path: &std::path::Path, cache_control: Option<&str>) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    let base = parent.to_string_lossy();
    let rel = name.to_string_lossy();
    match serve_static(&base, &rel, cache_control) {
        Some(resp) => {
            set_response_status(resp.status);
            set_response_header("Content-Type", &resp.content_type);
            true
        }
        None => false,
    }
}

/// 静态资源核心：按 Accept-Encoding 选择同目录预压缩副本，处理条件请求与 Range，
/// 正文通过线程局部交给 `write_response` 流式发送。
fn serve_static(base: &str, rel: &str, cache_control: Option<&str>) -> Option<HttpResponse> {
    let accept_encoding = request_header("accept-encoding");
    let (meta, encoding) = crate::util::serve_static_meta(base, rel, accept_encoding.as_deref())?;
    let len = meta.len;
    let mime = meta.mime.to_string();
    let etag = meta.etag(encoding);
    let modified_secs = meta
        .modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    // If-None-Match 优先；只要请求带了该头，就按 RFC 7232 忽略 If-Modified-Since。
    let not_modified = match request_header("if-none-match") {
        Some(inm) => etag_matches(&inm, &etag),
        None => match (request_header("if-modified-since"), modified_secs) {
            (Some(ims), Some(modified)) => parse_http_date_secs(&ims)
                .map(|since| modified <= since)
                .unwrap_or(false),
            _ => false,
        },
    };
    if not_modified {
        // 304 只需元数据：不打开文件，也不产生正文。
        set_static_headers(&etag, meta.modified, cache_control);
        set_static_content_coding(encoding);
        return Some(HttpResponse {
            status: 304,
            content_type: mime,
            body: Vec::new(),
        });
    }
    let range_allowed = match request_header("if-range") {
        Some(value) => {
            let value = value.trim();
            if value.starts_with("W/") {
                false
            } else if value.starts_with('"') {
                etag_matches(value, &etag)
            } else {
                parse_http_date_secs(value)
                    .map(|secs| modified_secs == Some(secs))
                    .unwrap_or(false)
            }
        }
        None => true,
    };
    let mut selected_ranges: Option<Vec<(u64, u64)>> = None;
    if range_allowed {
        if let Some(raw) = request_header("range") {
            match parse_byte_ranges(&raw, len) {
                Some(Ok(ranges)) => selected_ranges = Some(ranges),
                Some(Err(())) => {
                    // 416 没有响应体，不发送 Content-Encoding；ETag 仍对应所选表示。
                    set_static_headers(&etag, meta.modified, cache_control);
                    set_response_header("Content-Range", &format!("bytes */{len}"));
                    return Some(HttpResponse {
                        status: 416,
                        content_type: mime,
                        body: Vec::new(),
                    });
                }
                None => {}
            }
        }
    }
    // 多段 Range 只对 identity 表示启用：multipart 正文本身没有再编码，整体再发
    // Content-Encoding 会让客户端按压缩格式解码 multipart 边界。预压缩表示遇到
    // 多段请求时忽略 Range 返回 200（单段 Range 仍按压缩后的实际字节切片）。
    if selected_ranges
        .as_ref()
        .map(|r| r.len() > 1)
        .unwrap_or(false)
        && encoding.is_some()
    {
        selected_ranges = None;
    }
    // 只有 200/206 需要文件句柄；HEAD 不打开文件，长度由元数据决定。
    let head_only = request_info()
        .map(|i| i.method.eq_ignore_ascii_case("HEAD"))
        .unwrap_or(false);
    let file = if head_only {
        None
    } else {
        Some(crate::util::open_static(&meta.path).ok()?)
    };
    set_static_headers(&etag, meta.modified, cache_control);
    set_static_content_coding(encoding);
    match selected_ranges {
        Some(ranges) if ranges.len() > 1 => {
            let plan = build_static_multipart(&mime, len, &ranges);
            let total = static_multipart_len(&plan);
            set_static_response_file(StaticResponseFile {
                file,
                offset: 0,
                len: total,
                status: 206,
                multipart: Some(plan),
            });
            Some(HttpResponse {
                status: 206,
                content_type: format!("multipart/byteranges; boundary={STATIC_RANGE_BOUNDARY}"),
                body: Vec::new(),
            })
        }
        Some(ranges) => {
            let (start, end) = ranges[0];
            set_response_header("Content-Range", &format!("bytes {start}-{end}/{len}"));
            set_static_response_file(StaticResponseFile {
                file,
                offset: start,
                len: end - start + 1,
                status: 206,
                multipart: None,
            });
            Some(HttpResponse {
                status: 206,
                content_type: mime,
                body: Vec::new(),
            })
        }
        None => {
            set_static_response_file(StaticResponseFile {
                file,
                offset: 0,
                len,
                status: 200,
                multipart: None,
            });
            Some(HttpResponse {
                status: 200,
                content_type: mime,
                body: Vec::new(),
            })
        }
    }
}

/// 多段 Range 的固定 boundary。
///
/// 固定值让响应可预测、便于测试与抓包比对；multipart 的边界只需不与段内容冲突，
/// 每个段头都带长度/范围，客户端按 boundary 解析即可。
const STATIC_RANGE_BOUNDARY: &str = "NEBULA-STATIC-BYTERANGES-7f3c9a1d";

/// 单次请求允许的最大 Range 段数；超过则忽略 Range 返回完整 200。
const MAX_STATIC_RANGES: usize = 8;

/// 生成多段 Range 的 multipart 计划（只拼段头，正文仍留在文件里）。
fn build_static_multipart(mime: &str, file_len: u64, ranges: &[(u64, u64)]) -> StaticMultipart {
    let mut part_heads = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        part_heads.push(
            format!(
                "--{STATIC_RANGE_BOUNDARY}\r\nContent-Type: {mime}\r\nContent-Range: bytes {start}-{end}/{file_len}\r\n\r\n"
            )
            .into_bytes(),
        );
    }
    let tail = format!("--{STATIC_RANGE_BOUNDARY}--\r\n").into_bytes();
    StaticMultipart {
        part_heads,
        ranges: ranges.iter().map(|&(s, e)| (s, e - s + 1)).collect(),
        tail,
    }
}

/// 多段响应的 Content-Length：每段（头 + 字节 + CRLF）+ 结束边界。
fn static_multipart_len(plan: &StaticMultipart) -> u64 {
    plan.part_heads
        .iter()
        .zip(plan.ranges.iter())
        .fold(0u64, |acc, (head, &(_, len))| {
            acc.saturating_add(head.len() as u64)
                .saturating_add(len)
                .saturating_add(2)
        })
        .saturating_add(plan.tail.len() as u64)
}

fn set_static_response_file(file: StaticResponseFile) {
    RESP_FILE.with(|f| *f.borrow_mut() = Some(file));
}

fn take_static_response_file() -> Option<StaticResponseFile> {
    RESP_FILE.with(|f| f.borrow_mut().take())
}

/// 写入静态资源公共缓存/条件响应头。
///
/// Vary 无条件发送：同一 URL 至少有 identity / br / gzip 多种表示，304 也必须带，
/// 否则中间缓存可能把压缩字节复用给未协商的客户端。
fn set_static_headers(
    etag: &str,
    modified: Option<std::time::SystemTime>,
    cache_control: Option<&str>,
) {
    set_response_header("ETag", etag);
    set_response_header("Accept-Ranges", "bytes");
    set_response_header(
        "Cache-Control",
        cache_control.unwrap_or("public, max-age=0, must-revalidate"),
    );
    set_response_header("Vary", "Accept-Encoding");
    if let Some(t) = modified {
        let dt: chrono::DateTime<chrono::Utc> = t.into();
        set_response_header(
            "Last-Modified",
            &dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        );
    }
}

/// 发送 Content-Encoding；identity 不写该头。
fn set_static_content_coding(encoding: Option<crate::util::StaticEncoding>) {
    if let Some(enc) = encoding {
        set_response_header("Content-Encoding", enc.content_coding());
    }
}

fn etag_matches(header: &str, etag: &str) -> bool {
    header.split(',').any(|part| {
        let part = part.trim();
        part == "*" || part == etag || part.strip_prefix("W/").map(|p| p == etag).unwrap_or(false)
    })
}

/// 解析 HTTP-date（只接受 IMF-fixdate：`Sun, 06 Nov 1994 08:49:37 GMT`），返回 Unix 秒。
fn parse_http_date_secs(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let base = raw.strip_suffix(" GMT")?;
    let naive = chrono::NaiveDateTime::parse_from_str(base, "%a, %d %b %Y %H:%M:%S").ok()?;
    Some(chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc).timestamp())
}

/// 解析 Range 头，最多 8 段。
///
/// 返回值：
/// - `None`：忽略 Range 按完整 200 返回。包括不是 `bytes=` 单位、语法无法识别、
///   超过 [`MAX_STATIC_RANGES`] 段，以及所有段总字节数超过文件长度 2 倍
///   （防止重复/重叠段把小请求放大成大响应）。
/// - `Some(Err(()))`：语法合法但不可满足（起点 >= 文件长度、后缀长度为 0、
///   结束早于开始、文件为空），按 416 处理。
/// - `Some(Ok(ranges))`：按请求顺序返回 `(start, end)` 闭区间。
///
/// 段之间允许乱序、重叠或重复：不合并、也不因此返回 416，由上面的 2 倍总长
/// 上限兜底放大风险。单段请求也走这里，再由调用方走流式单段路径。
fn parse_byte_ranges(raw: &str, len: u64) -> Option<Result<Vec<(u64, u64)>, ()>> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("bytes=")?;
    let mut ranges = Vec::new();
    for part in rest.split(',') {
        let part = part.trim();
        if part.is_empty() {
            // 语法错误按 RFC 9110 忽略整个 Range 头。
            return None;
        }
        if ranges.len() >= MAX_STATIC_RANGES {
            return None;
        }
        match parse_single_range(part, len)? {
            Ok(range) => ranges.push(range),
            Err(()) => return Some(Err(())),
        }
    }
    if ranges.is_empty() {
        return None;
    }
    let total = ranges.iter().fold(0u64, |acc, &(start, end)| {
        acc.saturating_add(end - start + 1)
    });
    if total > len.saturating_mul(2) {
        return None;
    }
    Some(Ok(ranges))
}

/// 解析单个 `start-end` / `start-` / `-suffix` 段。
///
/// `None` 表示语法无法识别（忽略整个 Range 头）；`Some(Err(()))` 表示语法合法
/// 但越界/不可满足（416）。
fn parse_single_range(spec: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    if len == 0 {
        return Some(Err(()));
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let (start, end) = if a.is_empty() {
        let suffix: u64 = b.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        (len.saturating_sub(suffix), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        if start >= len {
            return Some(Err(()));
        }
        let end = if b.is_empty() {
            len - 1
        } else {
            b.parse::<u64>().ok()?.min(len - 1)
        };
        (start, end)
    };
    if end < start {
        return Some(Err(()));
    }
    Some(Ok((start, end)))
}

fn split_target(target: &str) -> (String, HashMap<String, String>) {
    let mut query = HashMap::new();
    let (path, q) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    if let Some(q) = q {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let k = percent_encoding::percent_decode_str(k)
                    .decode_utf8_lossy()
                    .to_string();
                let v = percent_encoding::percent_decode_str(v)
                    .decode_utf8_lossy()
                    .to_string();
                query.insert(k, v);
            }
        }
    }
    (normalize_target_path(path), query)
}

/// URL 路径规范化：先 percent-decode，再消掉 . / .. / 重复斜杠。
/// 路由、静态回退与 输出文件 都必须拿到这个规范路径，否则 ..%2f 可穿越根目录。
fn normalize_target_path(path: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    let decoded = decoded.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// WebSocket 握手来源校验：浏览器带 Origin 时必须与 Host 同源，
/// 防止任意网页跨站打开本地/内网 WS（CSWSH）。
///
/// 缺失 Origin 时按 `WS_REQUIRE_TOKEN_WITHOUT_ORIGIN` 决定是否要求令牌；
/// 失败统一回 404，避免用 403/404/101 的差异枚举已注册的 WS 路由。
fn ws_origin_allowed(headers: &HashMap<String, String>) -> bool {
    let Some(origin) = headers.get("origin") else {
        return ws_no_origin_token_ok(headers);
    };
    if origin.eq_ignore_ascii_case("null") {
        return false;
    }
    let Some(host) = headers.get("host") else {
        return false;
    };
    let authority = origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(origin.as_str())
        .split('/')
        .next()
        .unwrap_or("");
    !authority.is_empty() && authority.eq_ignore_ascii_case(host)
}

/// 缺失 Origin 的握手校验：默认放行非浏览器客户端；打开开关后要求令牌。
fn ws_no_origin_token_ok(headers: &HashMap<String, String>) -> bool {
    if !crate::settings::bool_of(
        "WS_REQUIRE_TOKEN_WITHOUT_ORIGIN",
        crate::settings::WS_REQUIRE_TOKEN_WITHOUT_ORIGIN,
    ) {
        return true;
    }
    let given = headers
        .get("x-ws-token")
        .map(|v| v.trim().to_string())
        .or_else(|| {
            headers.get("authorization").and_then(|v| {
                let v = v.trim();
                v.strip_prefix("Bearer ")
                    .or_else(|| v.strip_prefix("bearer "))
                    .map(|t| t.trim().to_string())
            })
        });
    match crate::settings::text_of("WS_HANDSHAKE_TOKEN", crate::settings::WS_HANDSHAKE_TOKEN) {
        Some(expected) => given
            .map(|g| ct_eq_bytes(expected.as_bytes(), g.as_bytes()))
            .unwrap_or(false),
        None => given.map(|g| !g.is_empty()).unwrap_or(false),
    }
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn write_response<S: Write>(
    stream: &mut S,
    resp: &HttpResponse,
    extra: &HashMap<String, String>,
    keep_alive: bool,
) -> std::io::Result<()> {
    // 静态资源走流式发送时，正文长度/状态由线程局部的文件计划决定；这里先取走，
    // 保证任何返回路径（包括写失败）都不会把句柄留给下一个请求。
    let static_body = take_static_response_file();
    let status = static_body
        .as_ref()
        .map(|f| f.status)
        .unwrap_or(resp.status);
    // content_type 可能来自网页词库的 输出头部 / 宿主直接构造的响应，
    // 不能假设它已经过 set_response_header 的过滤；这里统一兜底。
    let content_type =
        if resp.content_type.is_empty() || resp.content_type.contains(['\r', '\n', '\0']) {
            "application/octet-stream"
        } else {
            resp.content_type.as_str()
        };
    // HEAD 与 GET 共用路由与响应，按 HTTP 语义只发头、不发正文；
    // Content-Length 仍按 GET 的正文长度计算。
    let head_only = request_info()
        .map(|i| i.method.eq_ignore_ascii_case("HEAD"))
        .unwrap_or(false);
    // 动态正文按 Accept-Encoding 协商 gzip：静态文件已有预压缩表示，不在这里处理。
    let (vary_encoding, gzip_body) = if static_body.is_none() {
        dynamic_gzip(content_type, &resp.body, extra)
    } else {
        (false, None)
    };
    let body: &[u8] = gzip_body.as_deref().unwrap_or(&resp.body);
    let content_length = static_body
        .as_ref()
        .map(|f| f.len)
        .unwrap_or(body.len() as u64);
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: {}\r\nX-Content-Type-Options: nosniff\r\n",
        status,
        reason(status),
        content_type,
        content_length,
        if keep_alive { "keep-alive" } else { "close" }
    );
    if gzip_body.is_some() {
        head.push_str("Content-Encoding: gzip\r\n");
    }
    if vary_encoding {
        head.push_str("Vary: Accept-Encoding\r\n");
    }
    if keep_alive {
        head.push_str(&format!(
            "Keep-Alive: timeout={}\r\n",
            crate::settings::HTTP_KEEPALIVE_IDLE_MS / 1000
        ));
    }
    for (k, v) in extra {
        let k = k.trim();
        // 连接管理/长度/类型由本函数统一写，业务头只做透传补充。
        if !valid_header_name(k)
            || k.eq_ignore_ascii_case("content-type")
            || k.eq_ignore_ascii_case("content-length")
            || k.eq_ignore_ascii_case("transfer-encoding")
            || k.eq_ignore_ascii_case("connection")
            || v.contains(['\r', '\n'])
        {
            continue;
        }
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v.trim());
        head.push_str("\r\n");
    }
    if cors_enabled() {
        if let Some(origin) = cors_allow_origin() {
            head.push_str("Access-Control-Allow-Origin: ");
            head.push_str(&origin);
            head.push_str("\r\n");
            head.push_str("Access-Control-Allow-Headers: Authorization, Content-Type, X-CSRF-Token, X-Requested-With, X-WS-Token\r\n");
            head.push_str("Access-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS\r\n");
            if origin != "*" {
                head.push_str("Vary: Origin\r\n");
            }
        }
    }
    for cookie in take_response_cookies() {
        if cookie.contains(['\r', '\n', '\0']) {
            continue;
        }
        head.push_str("Set-Cookie: ");
        head.push_str(&cookie);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if static_body.is_some() {
        // 静态正文来自文件，无法与头部合并到一次写出；NODELAY 已保证不再等 ACK。
        stream.write_all(head.as_bytes())?;
        if !head_only {
            if let Some(sf) = static_body {
                write_static_body(stream, sf)?;
            }
        }
        return Ok(());
    }
    if head_only {
        stream.write_all(head.as_bytes())?;
        return Ok(());
    }
    // 小响应把头部与正文合并成一次写出，避免两个小包各占一个 TCP 段。
    if head.len() + body.len() <= 64 * 1024 {
        let mut buf = head.into_bytes();
        buf.extend_from_slice(body);
        return stream.write_all(&buf);
    }
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}

/// 动态响应 gzip：返回「是否随 Accept-Encoding 变化」与压缩结果。
///
/// 只压缩文本类且超过阈值的正文；业务显式设置 Content-Encoding 或客户端不接受时跳过。
fn dynamic_gzip(
    content_type: &str,
    body: &[u8],
    extra: &HashMap<String, String>,
) -> (bool, Option<Vec<u8>>) {
    if body.is_empty()
        || extra
            .keys()
            .any(|k| k.eq_ignore_ascii_case("content-encoding"))
        || !compressible_type(content_type)
    {
        return (false, None);
    }
    let min = crate::settings::usize_of("HTTP_GZIP_MIN_BYTES", crate::settings::HTTP_GZIP_MIN_BYTES);
    if body.len() < min {
        return (false, None);
    }
    if !crate::settings::bool_of("HTTP_GZIP", crate::settings::HTTP_GZIP) {
        return (true, None);
    }
    let Some(accept) = request_header("accept-encoding") else {
        return (true, None);
    };
    if !accepts_gzip(&accept) {
        return (true, None);
    }
    let mut enc = flate2::write::GzEncoder::new(
        Vec::with_capacity(body.len() / 2),
        flate2::Compression::fast(),
    );
    if enc.write_all(body).is_err() {
        return (true, None);
    }
    match enc.finish() {
        // 压缩后反而变大（极短正文）时退回原始正文。
        Ok(out) if out.len() < body.len() => (true, Some(out)),
        _ => (true, None),
    }
}

/// 可压缩的响应类型：文本 / JSON / JS / XML / SVG。
fn compressible_type(content_type: &str) -> bool {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // 事件流不能被整段缓冲压缩，流式路径也不经过这里，显式排除更稳妥。
    !ct.starts_with("text/event-stream")
        && (ct.starts_with("text/")
            || ct.contains("json")
            || ct.contains("javascript")
            || ct.contains("xml")
            || ct.contains("svg"))
}

/// 解析 Accept-Encoding 是否接受 gzip（显式 `gzip` / `x-gzip` 优先于 `*`）。
fn accepts_gzip(value: &str) -> bool {
    let mut wildcard = None;
    for part in value.split(',') {
        let mut segs = part.trim().split(';');
        let token = segs.next().unwrap_or("").trim().to_ascii_lowercase();
        let q = segs
            .find_map(|p| {
                let (k, v) = p.trim().split_once('=')?;
                if k.trim().eq_ignore_ascii_case("q") {
                    v.trim().parse::<f32>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(1.0);
        match token.as_str() {
            "gzip" | "x-gzip" => return q > 0.0,
            "*" => wildcard = Some(q > 0.0),
            _ => {}
        }
    }
    wildcard.unwrap_or(false)
}

/// 把线程局部里的静态文件计划写进响应体。
///
/// 单段：seek 到 offset 后精确复制 len 字节；多段：逐段写预生成的段头，seek 到
/// 段起点复制段长，再写 CRLF，最后写结束边界。复制少于预期说明文件在发送期间
/// 被截断，返回错误让调用方关闭连接，避免客户端拿到与 Content-Length 不符的正文。
fn write_static_body<S: Write>(stream: &mut S, sf: StaticResponseFile) -> std::io::Result<()> {
    let StaticResponseFile {
        file,
        offset,
        len,
        multipart,
        ..
    } = sf;
    let Some(mut file) = file else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "静态响应缺少文件句柄",
        ));
    };
    match multipart {
        Some(plan) => {
            for (head, &(start, part_len)) in plan.part_heads.iter().zip(plan.ranges.iter()) {
                stream.write_all(head)?;
                file.seek(SeekFrom::Start(start))?;
                let copied = std::io::copy(&mut (&mut file).take(part_len), &mut *stream)?;
                if copied != part_len {
                    return Err(static_truncated());
                }
                stream.write_all(b"\r\n")?;
            }
            stream.write_all(&plan.tail)?;
        }
        None => {
            if offset != 0 {
                file.seek(SeekFrom::Start(offset))?;
            }
            let copied = std::io::copy(&mut (&mut file).take(len), &mut *stream)?;
            if copied != len {
                return Err(static_truncated());
            }
        }
    }
    Ok(())
}

/// 文件在发送期间变短（被截断/替换）时的错误。
fn static_truncated() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "静态文件在发送过程中被截断",
    )
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 从 `from` 起检查是否出现没有前置 CR 的 LF（多字节边界向前多看一个字节）。
fn has_bare_lf(buf: &[u8], from: usize) -> bool {
    let start = from.saturating_sub(1);
    buf[start..]
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b'\n' && (start + i == 0 || buf[start + i - 1] != b'\r'))
}

#[cfg(test)]
mod target_tests {
    use super::*;

    #[test]
    fn target_path_is_normalized_after_decoding() {
        assert_eq!(normalize_target_path("/a/../b"), "/b");
        assert_eq!(
            normalize_target_path("/..%2f..%2fetc/passwd"),
            "/etc/passwd"
        );
        assert_eq!(normalize_target_path("/a/./b//c"), "/a/b/c");
        assert_eq!(normalize_target_path("/a/%2e%2e/b"), "/b");
        assert_eq!(normalize_target_path("/a%5c..%5cb"), "/b");
        assert_eq!(normalize_target_path("/"), "/");
    }

    #[test]
    fn gzip_only_for_accepted_text_responses() {
        use flate2::read::GzDecoder;
        let mut h = HashMap::new();
        h.insert("accept-encoding".to_string(), "br, gzip;q=0.8".to_string());
        set_request_headers(&h);
        let text = vec![b'a'; 4096];
        let (vary, gz) = dynamic_gzip("text/plain; charset=utf-8", &text, &HashMap::new());
        assert!(vary, "可压缩类型应声明 Vary");
        let gz = gz.expect("客户端接受 gzip 时应压缩");
        let mut out = Vec::new();
        GzDecoder::new(&gz[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, text);

        // 二进制类型、短正文、显式拒绝都不压缩。
        let (vary, gz) = dynamic_gzip("image/png", &text, &HashMap::new());
        assert!(!vary && gz.is_none());
        let (_, gz) = dynamic_gzip("text/plain", b"tiny", &HashMap::new());
        assert!(gz.is_none());
        h.insert("accept-encoding".to_string(), "gzip;q=0".to_string());
        set_request_headers(&h);
        let (vary, gz) = dynamic_gzip("text/plain", &text, &HashMap::new());
        assert!(vary && gz.is_none(), "q=0 表示明确拒绝");
        assert!(accepts_gzip("*"));
        assert!(!accepts_gzip("identity"));
    }

    #[test]
    fn websocket_origin_must_match_host() {
        let mut h = HashMap::new();
        h.insert("host".to_string(), "127.0.0.1:8080".to_string());
        assert!(ws_origin_allowed(&h), "无 Origin 的本地客户端应放行");
        h.insert("origin".to_string(), "http://127.0.0.1:8080".to_string());
        assert!(ws_origin_allowed(&h), "同源 Origin 应放行");
        h.insert("origin".to_string(), "http://evil.example".to_string());
        assert!(!ws_origin_allowed(&h), "跨站 Origin 必须拒绝");
        h.insert("origin".to_string(), "null".to_string());
        assert!(!ws_origin_allowed(&h), "null Origin 必须拒绝");
    }

    #[test]
    fn ws_writer_thread_exits_after_finish() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = thread::spawn(move || TcpStream::connect(addr).unwrap());
        let (server, _) = listener.accept().unwrap();
        let writer = WsWriter::with_limits(server, 1024, 64 * 1024, false, "/test").unwrap();
        let weak = Arc::downgrade(&writer.inner);
        writer.finish();
        drop(writer);

        let mut client = client.join().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut buf = [0u8; 1];
        assert_eq!(client.read(&mut buf).unwrap_or(0), 0, "写线程应关闭套接字");

        for _ in 0..200 {
            if weak.upgrade().is_none() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("写线程未在 finish 后退出（句柄泄漏）");
    }

    #[test]
    fn range_parser_handles_common_forms() {
        assert_eq!(parse_byte_ranges("bytes=0-4", 10), Some(Ok(vec![(0, 4)])));
        assert_eq!(parse_byte_ranges("bytes=5-", 10), Some(Ok(vec![(5, 9)])));
        assert_eq!(parse_byte_ranges("bytes=-3", 10), Some(Ok(vec![(7, 9)])));
        assert_eq!(parse_byte_ranges("bytes=0-99", 10), Some(Ok(vec![(0, 9)])));
        assert_eq!(parse_byte_ranges("bytes=10-", 10), Some(Err(())));
        assert_eq!(parse_byte_ranges("bytes=5-2", 10), Some(Err(())));
        assert_eq!(
            parse_byte_ranges("bytes=0-1,3-4", 10),
            Some(Ok(vec![(0, 1), (3, 4)]))
        );
        assert_eq!(parse_byte_ranges("bytes=0-0", 0), Some(Err(())));
        assert_eq!(parse_byte_ranges("items=0-1", 10), None);
        // 超过 8 段：忽略 Range，回退完整 200。
        assert_eq!(
            parse_byte_ranges("bytes=0-0,1-1,2-2,3-3,4-4,5-5,6-6,7-7,8-8", 10),
            None
        );
        // 总长超过文件长度 2 倍：忽略 Range；恰好 2 倍仍允许。
        assert_eq!(parse_byte_ranges("bytes=0-9,0-9,0-9", 10), None);
        assert_eq!(
            parse_byte_ranges("bytes=0-9,0-9", 10),
            Some(Ok(vec![(0, 9), (0, 9)]))
        );
        // 语法无法识别时忽略整个头，而不是 416。
        assert_eq!(parse_byte_ranges("bytes=abc", 10), None);
        // 多段中只要有一段越界就整体 416。
        assert_eq!(parse_byte_ranges("bytes=0-1,20-", 10), Some(Err(())));
    }

    #[test]
    fn health_endpoints_expose_status_and_metrics() {
        let req = |method: &str, path: &str, remote: &str| HttpRequest {
            method: method.to_string(),
            path: path.to_string(),
            params: HashMap::new(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: Vec::new(),
            remote_addr: remote.to_string(),
        };

        let server = create("127.0.0.1:1", Arc::new(RouteRegistry::default()));
        let resp = health_endpoint(&req("GET", "/healthz", "127.0.0.1:1"), &server).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"ok\n");

        set_ready(false);
        let resp = health_endpoint(&req("GET", "/readyz", "127.0.0.1:1"), &server).unwrap();
        assert_eq!(resp.status, 503);
        assert_eq!(resp.body, b"not ready\n");
        set_ready(true);

        let resp = health_endpoint(&req("GET", "/metrics", "203.0.113.9:1"), &server).unwrap();
        assert_eq!(resp.status, 403);
        let resp = health_endpoint(&req("GET", "/metrics", "[::1]:1"), &server).unwrap();
        assert_eq!(resp.status, 200);
        let text = String::from_utf8_lossy(&resp.body);
        assert!(text.contains("nebula_http_requests_total"));
        assert!(text.contains("nebula_http_active_connections"));
        assert!(text.contains("nebula_build_info{version="));

        let resp = health_endpoint(&req("POST", "/healthz", "127.0.0.1:1"), &server).unwrap();
        assert_eq!(resp.status, 405);
        assert!(health_endpoint(&req("GET", "/nope", "127.0.0.1:1"), &server).is_none());
    }

    #[test]
    fn per_ip_connection_slots_are_bounded_and_released() {
        let ip: IpAddr = "127.0.0.99".parse().unwrap();
        assert_eq!(
            canonical_ip("::ffff:127.0.0.99".parse().unwrap()),
            ip,
            "IPv4-mapped IPv6 应归一为 IPv4"
        );
        let first = reserve_conn(Some(ip), 1).expect("第一个连接应被接受");
        assert!(reserve_conn(Some(ip), 1).is_none(), "超过每 IP 上限应拒绝");
        drop(first);
        let second = reserve_conn(Some(ip), 1).expect("释放后应可再次连接");
        drop(second);

        let mut counts = HashMap::new();
        assert!(reserve_ip_slot(&mut counts, ip, 2));
        assert!(reserve_ip_slot(&mut counts, ip, 2));
        assert!(!reserve_ip_slot(&mut counts, ip, 2));
        release_ip_slot(&mut counts, ip);
        assert!(reserve_ip_slot(&mut counts, ip, 2));
        release_ip_slot(&mut counts, ip);
        release_ip_slot(&mut counts, ip);
        assert!(counts.is_empty());
    }

    #[test]
    fn per_ip_limit_parser_rejects_out_of_range() {
        assert_eq!(parse_max_conns_per_ip("64"), Some(64));
        assert_eq!(parse_max_conns_per_ip("0"), Some(0));
        assert_eq!(
            parse_max_conns_per_ip("4096"),
            Some(MAX_CONFIGURED_CONNS_PER_IP)
        );
        assert_eq!(parse_max_conns_per_ip("4097"), None);
        assert_eq!(parse_max_conns_per_ip("-1"), None);
        assert_eq!(parse_max_conns_per_ip(""), None);
    }

    #[test]
    fn server_limits_can_be_read_and_overridden_by_name() {
        let mut limits = ServerLimits::default();
        assert_eq!(
            limits.get("最大连接数").unwrap(),
            crate::settings::HTTP_MAX_CONNS.to_string()
        );
        limits.set("WS消息上限", "8MB").unwrap();
        assert_eq!(limits.ws_max_message, 8 * 1024 * 1024);
        assert_eq!(limits.get("WS消息上限").unwrap(), (8 * 1024 * 1024).to_string());
        // 0 对 WS 消息上限非法；对超时类合法，表示不限制。
        assert!(limits.set("WS消息上限", "0").is_err());
        limits.set("HTTP2空闲超时", "0").unwrap();
        assert_eq!(limits.h2_idle_timeout_ms, 0);
        assert!(limits.set("不存在的上限", "1").is_err());
        assert!(limits.get("不存在的上限").is_none());
    }

    #[test]
    fn parse_body_limit_accepts_units_and_rejects_unsafe_values() {
        assert_eq!(parse_body_limit("1048576"), Some(1024 * 1024));
        assert_eq!(parse_body_limit("512KB"), Some(512 * 1024));
        assert_eq!(parse_body_limit("2mb"), Some(2 * 1024 * 1024));
        assert_eq!(parse_body_limit("1024k"), Some(1024 * 1024));
        assert_eq!(parse_body_limit("64MB"), Some(MAX_CONFIGURED_BODY_BYTES));
        assert_eq!(parse_body_limit("65MB"), None);
        assert_eq!(parse_body_limit("0"), None);
        assert_eq!(parse_body_limit("1.5MB"), None);
        assert_eq!(parse_body_limit(""), None);
    }

    #[test]
    fn read_http_enforces_limit_and_rejects_bad_framing() {
        fn parse(raw: &[u8], max_body: usize) -> ReadHttp {
            let mut cursor = std::io::Cursor::new(raw.to_vec());
            read_http(&mut cursor, max_body).unwrap()
        }

        let exact = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloEXTRA";
        match parse(exact, 5) {
            ReadHttp::Request(p) => assert_eq!(p.body, b"hello"),
            _ => panic!("定长正文应被接受，且只取 Content-Length 字节"),
        }
        assert!(matches!(parse(exact, 4), ReadHttp::TooLarge));

        let short = b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhe";
        assert!(matches!(parse(short, 5), ReadHttp::BadRequest));

        let bad_len = b"POST / HTTP/1.1\r\nContent-Length: 5x\r\n\r\nhello";
        assert!(matches!(parse(bad_len, 5), ReadHttp::BadRequest));

        let chunked = b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\n0\r\nX-Check: 1\r\n\r\n";
        match parse(chunked, 5) {
            ReadHttp::Request(p) => assert_eq!(p.body, b"hello"),
            _ => panic!("分块正文应被接受"),
        }
        assert!(matches!(parse(chunked, 4), ReadHttp::TooLarge));

        let chunked_bad =
            b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloX\r\n0\r\n\r\n";
        assert!(matches!(parse(chunked_bad, 1024), ReadHttp::BadRequest));

        let cl_te =
            b"POST / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert!(matches!(parse(cl_te, 1024), ReadHttp::BadRequest));

        let duplicate_te = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert!(matches!(parse(duplicate_te, 1024), ReadHttp::BadRequest));

        let unknown_te = b"POST / HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n";
        assert!(matches!(parse(unknown_te, 1024), ReadHttp::BadRequest));

        let mixed = b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!";
        assert!(matches!(parse(mixed, 1024), ReadHttp::BadRequest));

        let same = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello";
        assert!(matches!(parse(same, 5), ReadHttp::Request(_)));

        let huge =
            b"POST / HTTP/1.1\r\nContent-Length: 99999999999999999999999999999999999999\r\n\r\n";
        assert!(matches!(parse(huge, 1024), ReadHttp::TooLarge));

        let no_body = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
        match parse(no_body, 1) {
            ReadHttp::Request(p) => assert!(p.body.is_empty()),
            _ => panic!("无正文的 GET 应正常解析"),
        }
    }

    #[test]
    fn multipart_content_length_is_rejected_before_reading_the_body() {
        let limit = crate::multipart::Limits::from_settings(1024 * 1024).max_total;
        // 只有头部、没有正文：仍然必须提前 413，而不是读正文或报 400。
        let raw = format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
            limit + 1
        );
        let mut cursor = std::io::Cursor::new(raw.into_bytes());
        assert!(matches!(
            read_http(&mut cursor, 1024 * 1024).unwrap(),
            ReadHttp::TooLarge
        ));
    }

    #[test]
    fn multipart_is_not_limited_by_the_ordinary_body_limit() {
        let body = b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--B--\r\n";

        // 定长：Content-Length 远超服务器普通上限，但 multipart 仍应按专用上限解析。
        let mut raw = Vec::new();
        raw.extend_from_slice(
            format!(
                "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        );
        raw.extend_from_slice(body);
        let mut cursor = std::io::Cursor::new(raw);
        match read_http(&mut cursor, 8).unwrap() {
            ReadHttp::Request(p) => {
                let uploads = p.uploads.expect("multipart 应走流式解析");
                assert_eq!(uploads.field("a"), Some("hello"));
            }
            _ => panic!("定长 multipart 不应受服务器普通正文上限约束"),
        }

        // 分块：同样的正文走 chunked，上限由流式总上限与 MULTIPART_MAX_BYTES 决定。
        let mut raw = Vec::new();
        raw.extend_from_slice(b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nContent-Type: multipart/form-data; boundary=B\r\n\r\n");
        raw.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
        raw.extend_from_slice(body);
        raw.extend_from_slice(b"\r\n0\r\n\r\n");
        let mut cursor = std::io::Cursor::new(raw);
        match read_http(&mut cursor, 8).unwrap() {
            ReadHttp::Request(p) => {
                let uploads = p.uploads.expect("multipart 应走流式解析");
                assert_eq!(uploads.field("a"), Some("hello"));
                assert_eq!(p.body.len(), 0, "流式解析不应把正文留在内存里");
            }
            _ => panic!("分块 multipart 不应受服务器普通正文上限约束"),
        }
    }

    #[test]
    fn etag_matching_accepts_lists_and_weak_tags() {
        let meta = crate::util::StaticMeta {
            path: std::path::PathBuf::new(),
            len: 5,
            modified: None,
            mime: "text/plain",
            etag_base: "5-0".to_string(),
        };
        let etag = meta.etag(None);
        assert!(etag_matches("*", &etag));
        assert!(etag_matches(&format!("\"other\", {etag}"), &etag));
        assert!(etag_matches(&format!("W/{}", etag), &etag));
        assert!(!etag_matches("\"other\"", &etag));

        // 同一字节的 identity / br / gzip 表示必须得到不同 ETag。
        let br = meta.etag(Some(crate::util::StaticEncoding::Br));
        let gzip = meta.etag(Some(crate::util::StaticEncoding::Gzip));
        assert_ne!(br, etag);
        assert_ne!(gzip, etag);
        assert_ne!(br, gzip);
        assert!(br.ends_with("-br\""));
        assert!(gzip.ends_with("-gzip\""));
    }

    #[test]
    fn status_reasons_cover_routing_and_cache_responses() {
        assert_eq!(reason(405), "Method Not Allowed");
        assert_eq!(reason(304), "Not Modified");
        assert_eq!(reason(206), "Partial Content");
        assert_eq!(reason(416), "Range Not Satisfiable");
        assert_eq!(reason(503), "Service Unavailable");
        assert_eq!(reason(599), "Unknown");
    }

    #[test]
    fn static_file_direct_output_negotiates_encoding_and_cache() {
        let dir = std::env::temp_dir().join(format!("nebula_out_static_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.js");
        std::fs::write(&file, b"console.log(1)").unwrap();
        std::fs::write(dir.join("app.js.br"), b"BR").unwrap();
        std::fs::write(dir.join("app.js.gz"), b"GZ").unwrap();

        let mut headers = HashMap::new();
        headers.insert("accept-encoding".to_string(), "br, gzip".to_string());
        set_request_headers(&headers);
        assert!(serve_static_file(&file, Some("public, max-age=31536000")));
        let out = take_response_headers();
        assert_eq!(take_response_status(), 200);
        assert_eq!(out.get("Content-Encoding").map(String::as_str), Some("br"));
        assert_eq!(
            out.get("Cache-Control").map(String::as_str),
            Some("public, max-age=31536000")
        );
        assert_eq!(out.get("Vary").map(String::as_str), Some("Accept-Encoding"));
        let etag = out.get("ETag").cloned().expect("应返回 ETag");
        drop(take_static_response_file().expect("200 应准备文件句柄"));

        headers.insert("if-none-match".to_string(), etag);
        set_request_headers(&headers);
        assert!(serve_static_file(&file, Some("no-cache")));
        assert_eq!(take_response_status(), 304);
        assert!(
            take_static_response_file().is_none(),
            "304 不应打开文件句柄"
        );
        let out = take_response_headers();
        assert_eq!(
            out.get("Cache-Control").map(String::as_str),
            Some("no-cache")
        );

        assert!(!serve_static_file(&dir.join("missing.js"), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn header_pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    fn ip_addr(text: &str) -> IpAddr {
        text.parse().expect("测试用 IP 应合法")
    }

    /// 真实 TCP + handle_conn：模拟信任代理时 accept 阶段只占全局名额。
    fn spawn_accepted(
        listener: &Arc<TcpListener>,
        server: &Arc<HttpServer>,
        per_ip: usize,
    ) -> thread::JoinHandle<()> {
        let listener = listener.clone();
        let server = server.clone();
        thread::spawn(move || {
            let (stream, peer) = listener.accept().expect("应接受连接");
            let guard =
                reserve_conn(Some(canonical_ip(peer.ip())), per_ip).expect("全局名额应可用");
            let _ = handle_conn(stream, server, guard);
        })
    }

    /// 通过真实 TCP 发一次请求，返回原始响应文本。
    fn serve_one(
        addr: SocketAddr,
        listener: &Arc<TcpListener>,
        server: &Arc<HttpServer>,
        request: &str,
    ) -> String {
        let handle = spawn_accepted(listener, server, 0);
        let mut client = TcpStream::connect(addr).expect("连接失败");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        client.read_to_string(&mut out).unwrap_or_default();
        handle.join().unwrap();
        out
    }

    #[test]
    fn keepalive_serves_two_requests_on_one_connection() {
        fn read_one(client: &mut TcpStream) -> String {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                let n = client.read(&mut tmp).expect("读取响应失败");
                assert!(n > 0, "长连接不应在第二个请求前关闭");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..p]).to_string();
                    let len = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if buf.len() >= p + 4 + len {
                        return String::from_utf8_lossy(&buf).to_string();
                    }
                }
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = create(&addr.to_string(), Arc::new(RouteRegistry::default()));
        server.running.store(true, Ordering::SeqCst);
        let listener = Arc::new(listener);
        let handle = spawn_accepted(&listener, &server, 0);
        let mut client = TcpStream::connect(addr).expect("连接失败");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        client
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        let first = read_one(&mut client);
        assert!(first.starts_with("HTTP/1.1 200"), "{first}");
        assert!(
            first.to_ascii_lowercase().contains("connection: keep-alive"),
            "HTTP/1.1 默认应复用连接：{first}"
        );

        client
            .write_all(b"GET /readyz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .unwrap();
        let second = read_one(&mut client);
        assert!(second.starts_with("HTTP/1.1 200"), "{second}");
        assert!(second.contains("ready"), "{second}");
        assert!(
            second.to_ascii_lowercase().contains("connection: close"),
            "Connection: close 应关闭连接：{second}"
        );
        handle.join().unwrap();
    }

    #[test]
    fn client_ip_respects_custom_platform_header_names() {
        // 模拟 cloudflare 反代：peer 是受信回环代理，真实客户端在 CF-Connecting-IP 里。
        let proxy = ip_addr("127.0.0.1");
        let client = ip_addr("198.51.100.7");
        let headers = header_pairs(&[("CF-Connecting-IP", "198.51.100.7")]);

        let cf_names: Vec<String> = ["cf-connecting-ip", "x-forwarded-for"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            client_ip_with_names_inner(proxy, &headers, true, &[], &cf_names),
            client,
            "平台头表包含 CF-Connecting-IP 时应取到真实 IP"
        );

        // 历史默认头表不含该头，取不到就退回 peer，证明头名表确实生效。
        let default_names = crate::settings::default_client_ip_headers();
        assert_eq!(
            client_ip_with_names_inner(proxy, &headers, true, &[], &default_names),
            proxy,
            "默认头表读不到 CF-Connecting-IP，应回退到对端地址"
        );

        // 优先级：CF 头在 XFF 之前；两个头都在时取 CF 的值。
        let both = header_pairs(&[
            ("CF-Connecting-IP", "198.51.100.7"),
            ("X-Forwarded-For", "198.51.100.9"),
        ]);
        assert_eq!(
            client_ip_with_names_inner(proxy, &both, true, &[], &cf_names),
            client,
            "CF 头优先级应高于 XFF"
        );
    }

    #[test]
    fn proxy_protocol_is_per_server_instance() {
        let routes = Arc::new(RouteRegistry::default());
        let nginx_srv = create("127.0.0.1:18091", routes.clone());
        let cf_srv = create("127.0.0.1:18092", routes.clone());
        let plain_srv = create("127.0.0.1:18093", routes);

        nginx_srv.set_proxy_protocol("nginx");
        cf_srv.set_proxy_protocol("cloudflare");

        // 各实例读到各自的头表，互不影响。
        assert!(nginx_srv.effective_client_ip_policy().0);
        assert_eq!(
            nginx_srv.effective_client_ip_policy().1,
            vec!["x-forwarded-for", "x-real-ip"]
        );
        assert_eq!(
            cf_srv.effective_client_ip_policy().1,
            vec!["cf-connecting-ip", "x-forwarded-for"]
        );
        // 未设置的实例走全局回退（默认 TRUST_PROXY=false，不采信）。
        let (trust, names) = plain_srv.effective_client_ip_policy();
        assert!(!trust, "未设代理协议的实例应沿用全局默认（不采信）");
        assert_eq!(names, crate::settings::default_client_ip_headers());

        // getter 返回设置原文；清空后回退。
        assert_eq!(nginx_srv.proxy_protocol(), "nginx");
        nginx_srv.set_proxy_protocol("");
        assert_eq!(nginx_srv.proxy_protocol(), "");
        assert!(!nginx_srv.effective_client_ip_policy().0);

        // 直连：设了但完全不采信。
        cf_srv.set_proxy_protocol("直连");
        assert!(!cf_srv.effective_client_ip_policy().0);
        assert_eq!(cf_srv.proxy_protocol(), "直连");

        nginx_srv.close();
        cf_srv.close();
        plain_srv.close();
    }

    #[test]
    fn client_ip_ignores_forwarded_headers_without_trust() {
        let peer = ip_addr("203.0.113.10");
        let headers = header_pairs(&[
            ("X-Forwarded-For", "198.51.100.7"),
            ("X-Real-IP", "198.51.100.8"),
        ]);
        assert_eq!(
            client_ip_with(peer, &headers, false, &["127.0.0.0/8"]),
            peer,
            "未开启 TRUST_PROXY 时不得读取转发头"
        );
        assert_eq!(
            client_ip_with(ip_addr("127.0.0.1"), &headers, false, &[]),
            ip_addr("127.0.0.1"),
            "默认配置下回环代理也不采信"
        );
    }

    #[test]
    fn client_ip_reads_xff_from_trusted_loopback_proxy() {
        let headers = header_pairs(&[("x-forwarded-for", "198.51.100.7")]);
        let client = ip_addr("198.51.100.7");
        assert_eq!(
            client_ip_with(ip_addr("127.0.0.1"), &headers, true, &[]),
            client
        );
        assert_eq!(
            client_ip_with(ip_addr("127.0.0.2"), &headers, true, &[]),
            client
        );
        assert_eq!(client_ip_with(ip_addr("::1"), &headers, true, &[]), client);
        assert_eq!(
            client_ip_with(ip_addr("::ffff:127.0.0.1"), &headers, true, &[]),
            client,
            "IPv4-mapped 对端也应视为受信回环代理"
        );
    }

    #[test]
    fn client_ip_chain_skips_trusted_proxies_from_the_right() {
        let trusted = ["127.0.0.0/8", "10.0.0.0/8"];
        let proxy = ip_addr("127.0.0.1");
        let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9, 10.1.2.3, 127.0.0.1")]);
        assert_eq!(
            client_ip_with(proxy, &headers, true, &trusted),
            ip_addr("203.0.113.9"),
            "应从右往左跳过受信代理，取第一个非受信地址"
        );
        let only_proxies = header_pairs(&[("x-forwarded-for", "10.1.2.3, 127.0.0.1")]);
        assert_eq!(
            client_ip_with(proxy, &only_proxies, true, &trusted),
            proxy,
            "整条链都是受信代理时回退到对端地址"
        );
    }

    #[test]
    fn client_ip_rejects_forged_address_from_untrusted_peer() {
        let peer = ip_addr("198.51.100.5");
        let headers = header_pairs(&[("x-forwarded-for", "10.0.0.1")]);
        assert_eq!(
            client_ip_with(peer, &headers, true, &["127.0.0.0/8"]),
            peer,
            "非受信来源伪造私网地址不得生效"
        );
        assert_eq!(
            client_ip_with(peer, &headers, true, &["::ffff:10.0.0.0/104"]),
            peer,
            "IPv4-mapped 网段也不能扩大受信范围"
        );
    }

    #[test]
    fn client_ip_ignores_malformed_forwarded_entries() {
        let proxy = ip_addr("127.0.0.1");
        for bad in [
            "",
            " ",
            "not-an-ip",
            "300.1.1.1",
            "1.2.3.4:8080",
            "[::1]",
            "1.2.3.4/8",
        ] {
            let headers = header_pairs(&[("x-forwarded-for", bad)]);
            assert_eq!(
                client_ip_with(proxy, &headers, true, &[]),
                proxy,
                "畸形转发地址 {bad:?} 应回退到 peer"
            );
        }
        let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9, bad, 127.0.0.1")]);
        assert_eq!(
            client_ip_with(proxy, &headers, true, &[]),
            ip_addr("203.0.113.9"),
            "链中畸形项应被跳过，不打断更左侧的有效地址"
        );
    }

    #[test]
    fn client_ip_uses_x_real_ip_only_when_xff_has_no_client() {
        let proxy = ip_addr("127.0.0.1");
        let real = header_pairs(&[("x-real-ip", "198.51.100.8")]);
        assert_eq!(
            client_ip_with(proxy, &real, true, &[]),
            ip_addr("198.51.100.8")
        );
        let both = header_pairs(&[
            ("x-forwarded-for", "10.1.2.3, 127.0.0.1"),
            ("x-real-ip", "198.51.100.8"),
        ]);
        assert_eq!(
            client_ip_with(proxy, &both, true, &["127.0.0.0/8", "10.0.0.0/8"]),
            ip_addr("198.51.100.8"),
            "XFF 只剩受信代理时才回退到 X-Real-IP"
        );
        let proxy_only = header_pairs(&[("x-real-ip", "127.0.0.1")]);
        assert_eq!(
            client_ip_with(proxy, &proxy_only, true, &[]),
            proxy,
            "X-Real-IP 本身是受信代理地址时不采信"
        );
    }

    #[test]
    fn client_ip_trusted_proxies_support_cidr() {
        let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9")]);
        let client = ip_addr("203.0.113.9");
        assert_eq!(
            client_ip_with(ip_addr("10.5.6.7"), &headers, true, &["10.0.0.0/8"]),
            client
        );
        assert_eq!(
            client_ip_with(ip_addr("11.5.6.7"), &headers, true, &["10.0.0.0/8"]),
            ip_addr("11.5.6.7"),
            "网段外的来源不受信"
        );
        let trusted6 = ["2001:db8::/32"];
        assert_eq!(
            client_ip_with(ip_addr("2001:db8:1::5"), &headers, true, &trusted6),
            client
        );
        assert_eq!(
            client_ip_with(ip_addr("2001:db9::5"), &headers, true, &trusted6),
            ip_addr("2001:db9::5")
        );
        assert_eq!(
            client_ip_with(ip_addr("10.5.6.7"), &headers, true, &["10.5.6.7"]),
            client,
            "精确地址也应可配"
        );
        assert_eq!(
            client_ip_with(ip_addr("10.5.6.7"), &headers, true, &["10.1.2.3/8"]),
            client,
            "主机位非 0 的网段按网络地址归一"
        );
        assert_eq!(
            client_ip_with(
                ip_addr("::ffff:10.5.6.7"),
                &headers,
                true,
                &["::ffff:10.0.0.0/104"]
            ),
            client,
            "IPv4-mapped 网段应归一为 IPv4 前缀"
        );
    }

    #[test]
    fn client_ip_rejects_malformed_trusted_proxy_entries() {
        let headers = header_pairs(&[("x-forwarded-for", "203.0.113.9")]);
        let peer = ip_addr("10.5.6.7");
        for bad in [
            "10.0.0.0/33",
            "10.0.0.0/",
            "10.0.0.0/abc",
            "10.0.0.0/8/9",
            "10.0.0.0/ 8",
            "not-an-ip/8",
            "",
        ] {
            assert_eq!(
                client_ip_with(peer, &headers, true, &[bad]),
                peer,
                "畸形可信代理配置 {bad:?} 不应受信"
            );
        }
    }

    #[test]
    fn client_ip_normalizes_ipv4_mapped_addresses() {
        let headers = header_pairs(&[("x-forwarded-for", "::ffff:198.51.100.7")]);
        assert_eq!(
            client_ip_with(ip_addr("::ffff:127.0.0.1"), &headers, true, &[]),
            ip_addr("198.51.100.7")
        );
        let trusted = header_pairs(&[("x-forwarded-for", "127.0.0.1")]);
        assert_eq!(
            client_ip_with(ip_addr("::ffff:127.0.0.1"), &trusted, true, &[]),
            ip_addr("127.0.0.1"),
            "归一后与普通回环共享信任判断"
        );
    }

    #[test]
    fn client_ip_bounds_forwarded_headers() {
        let proxy = ip_addr("127.0.0.1");
        let long = format!("{}, 203.0.113.77", "1".repeat(MAX_FORWARDED_ENTRY_LEN + 16));
        let headers = header_pairs(&[("x-forwarded-for", &long)]);
        assert_eq!(
            client_ip_with(proxy, &headers, true, &[]),
            ip_addr("203.0.113.77"),
            "超长单项应被忽略而不是解析失败"
        );

        let mut chain = vec!["203.0.113.77".to_string()];
        chain.extend((0..MAX_FORWARDED_HOPS + 8).map(|_| "10.0.0.1".to_string()));
        let headers = header_pairs(&[("x-forwarded-for", &chain.join(", "))]);
        let trusted = ["127.0.0.0/8", "10.0.0.0/8"];
        assert_eq!(
            client_ip_with(proxy, &headers, true, &trusted),
            proxy,
            "超过 32 项时只解析最右侧 32 项"
        );
    }

    #[test]
    fn per_ip_slots_rebind_to_forwarded_client_ip() {
        let proxy = ip_addr("127.0.0.1");
        // 用独立的测试网段，避免与并行测试的同一真实 IP 名额冲突。
        let client_a = ip_addr("198.18.0.1");
        let client_b = ip_addr("198.18.0.2");

        let mut first = reserve_conn(Some(proxy), 0).expect("全局名额应可用");
        assert!(first.rebind(client_a, 1), "应改绑到真实客户端 A");
        assert!(
            reserve_conn(Some(client_a), 1).is_none(),
            "同一真实 IP 的第二个连接应受限"
        );

        let mut second = reserve_conn(Some(proxy), 0).expect("全局名额应可用");
        assert!(second.rebind(client_b, 1), "不同真实 IP 应可改绑");
        assert!(
            reserve_conn(Some(client_b), 1).is_none(),
            "客户端 B 也应受限"
        );

        drop(first);
        let mut third = reserve_conn(Some(proxy), 0).expect("全局名额应可用");
        assert!(third.rebind(client_a, 1), "客户端 A 释放后应可再次连接");
        drop(third);
        drop(second);

        let probe = reserve_conn(Some(proxy), 1).expect("代理地址本身不应残留名额");
        drop(probe);
    }

    #[test]
    fn metrics_loopback_check_uses_forwarded_client_ip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = create(&addr.to_string(), Arc::new(RouteRegistry::default()));
        server.set_proxy_trust(true, &["127.0.0.0/8"]);
        let listener = Arc::new(listener);

        let public = "GET /metrics HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 203.0.113.9\r\nConnection: close\r\n\r\n";
        let out = serve_one(addr, &listener, &server, public);
        assert!(
            out.starts_with("HTTP/1.1 403"),
            "公网客户端经代理访问 /metrics 应 403：{out}"
        );

        let loopback = "GET /metrics HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 127.0.0.7\r\nConnection: close\r\n\r\n";
        let out = serve_one(addr, &listener, &server, loopback);
        assert!(
            out.starts_with("HTTP/1.1 200"),
            "回环客户端经代理访问 /metrics 应 200：{out}"
        );
        assert!(out.contains("nebula_http_requests_total"));

        // 关闭代理信任后，同一颗伪造头必须被忽略：此时携带转发头本身视为可疑来源，
        // 不能因为对端地址是回环就放行 /metrics。
        server.set_proxy_trust(false, &[]);
        let out = serve_one(addr, &listener, &server, public);
        assert!(
            out.starts_with("HTTP/1.1 403"),
            "未开启 TRUST_PROXY 时不得凭伪造 XFF 访问 /metrics：{out}"
        );
    }

    #[test]
    fn per_ip_limit_counts_forwarded_client_ip_on_real_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes = Arc::new(RouteRegistry::default());
        routes.register(
            "GET",
            "/hold",
            Arc::new(|_req: &HttpRequest| {
                thread::sleep(Duration::from_millis(1500));
                HttpResponse::text("ok")
            }),
        );
        let server = create(&addr.to_string(), routes);
        server.set_max_conns_per_ip(1).unwrap();
        server.set_proxy_trust(true, &["127.0.0.0/8"]);
        let listener = Arc::new(listener);
        let request = |xff: &str| {
            format!(
                "GET /hold HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: {xff}\r\nConnection: close\r\n\r\n"
            )
        };

        let mut first = TcpStream::connect(addr).unwrap();
        first.write_all(request("203.0.113.1").as_bytes()).unwrap();
        let h1 = spawn_accepted(&listener, &server, 0);
        thread::sleep(Duration::from_millis(300));

        // 同一真实客户端 IP 的第二个连接：应先占满名额而被直接关闭。
        let mut second = TcpStream::connect(addr).unwrap();
        second.write_all(request("203.0.113.1").as_bytes()).unwrap();
        let h2 = spawn_accepted(&listener, &server, 0);
        second
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut buf = [0u8; 1];
        let n = second
            .read(&mut buf)
            .expect("超限连接应被直接关闭，而不是超时");
        assert_eq!(n, 0, "同一真实客户端 IP 不应收到响应");
        h2.join().unwrap();

        // 不同真实客户端 IP 不受同一条上限影响（若仍按代理地址计数则会被拒绝）。
        let mut third = TcpStream::connect(addr).unwrap();
        third.write_all(request("203.0.113.2").as_bytes()).unwrap();
        let h3 = spawn_accepted(&listener, &server, 0);
        third
            .set_read_timeout(Some(Duration::from_secs(6)))
            .unwrap();
        let mut out = String::new();
        third.read_to_string(&mut out).unwrap();
        assert!(
            out.starts_with("HTTP/1.1 200"),
            "不同真实客户端 IP 不应受同一上限限制：{out}"
        );

        first
            .set_read_timeout(Some(Duration::from_secs(6)))
            .unwrap();
        let mut first_out = String::new();
        first.read_to_string(&mut first_out).unwrap();
        assert!(
            first_out.starts_with("HTTP/1.1 200"),
            "第一个连接应正常响应：{first_out}"
        );
        h1.join().unwrap();
        h3.join().unwrap();
    }
}
