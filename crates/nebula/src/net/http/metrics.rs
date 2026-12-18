use super::*;

pub(super) static ACTIVE_CONNS: AtomicUsize = AtomicUsize::new(0);

pub(super) static CONNS_BY_IP: OnceLock<Mutex<HashMap<IpAddr, usize>>> = OnceLock::new();

pub(super) static HALF_OPEN_BY_IP: OnceLock<Mutex<HashMap<IpAddr, usize>>> = OnceLock::new();

pub(super) static REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);

pub(super) static RESPONSES_2XX: AtomicU64 = AtomicU64::new(0);

pub(super) static RESPONSES_3XX: AtomicU64 = AtomicU64::new(0);

pub(super) static RESPONSES_4XX: AtomicU64 = AtomicU64::new(0);

pub(super) static RESPONSES_5XX: AtomicU64 = AtomicU64::new(0);

pub(super) static READY: AtomicBool = AtomicBool::new(true);

pub(super) static STARTED: OnceLock<Instant> = OnceLock::new();

/// 设置就绪状态：`/readyz` 返回 200（就绪）或 503（未就绪）。
pub fn set_ready(ready: bool) {
    READY.store(ready, Ordering::SeqCst);
}

/// 当前就绪状态。
pub fn is_ready() -> bool {
    READY.load(Ordering::SeqCst)
}

pub(super) fn count_response(status: u16) {
    let counter = match status {
        200..=299 => &RESPONSES_2XX,
        300..=399 => &RESPONSES_3XX,
        400..=499 => &RESPONSES_4XX,
        _ => &RESPONSES_5XX,
    };
    counter.fetch_add(1, Ordering::Relaxed);
}

pub(super) fn uptime_seconds() -> u64 {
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

pub(super) fn metrics_public() -> bool {
    crate::host::settings::bool_of("METRICS_PUBLIC", crate::host::settings::METRICS_PUBLIC)
}

pub(super) fn remote_is_loopback(remote: &str) -> bool {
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
pub(super) fn health_endpoint(req: &HttpRequest, server: &HttpServer) -> Option<HttpResponse> {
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
pub(super) fn metrics_allowed(req: &HttpRequest, server: &HttpServer) -> bool {
    if let Some(expected) =
        crate::host::settings::text_of("METRICS_TOKEN", crate::host::settings::METRICS_TOKEN)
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
pub(super) fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 把 IPv4-mapped IPv6 归一成 IPv4，避免同一来源用两种写法绕过每 IP 上限。
pub(super) fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}
