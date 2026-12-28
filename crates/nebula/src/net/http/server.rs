use super::*;

/// 默认监听地址（`$创建服务器` 未传地址时使用），由宿主通过 [set_default_listen] 下发。
pub(super) static DEFAULT_LISTEN: Mutex<Option<String>> = Mutex::new(None);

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

/// 单个服务器实例的协议上限。字段未显式覆盖时实时读取全局变量（settings.rs），
/// 运行期可用 `服务器.设置上限 名称 值` 覆盖；只影响本实例之后建立的连接/请求。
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
            max_conns: crate::host::settings::http_max_conns(),
            max_half_open_per_ip: crate::host::settings::http_max_half_open_per_ip(),
            header_timeout_ms: crate::host::settings::http_header_timeout_ms(),
            keepalive_max_requests: crate::host::settings::http_keepalive_max_requests(),
            keepalive_idle_ms: crate::host::settings::http_keepalive_idle_ms(),
            stream_body_bytes: crate::host::settings::http_max_stream_body_bytes(),
            ws_max_message: crate::host::settings::ws_max_message_bytes(),
            ws_max_queue: crate::host::settings::ws_max_queue_bytes(),
            ws_idle_ms: crate::host::settings::ws_idle_timeout_ms(),
            h2_max_streams: crate::host::settings::http2_max_streams(),
            h2_max_header_list: crate::host::settings::http2_max_header_list_bytes(),
            h2_body_timeout_ms: crate::host::settings::http2_body_timeout_ms(),
            h2_idle_timeout_ms: crate::host::settings::http2_idle_timeout_ms(),
            multipart_max_bytes: crate::host::settings::multipart_max_bytes(),
            multipart_max_file_bytes: crate::host::settings::multipart_max_file_bytes(),
            multipart_max_files: crate::host::settings::multipart_max_files(),
            multipart_max_field_bytes: crate::host::settings::multipart_max_field_bytes(),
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

pub(super) fn limit_int(name: &str, raw: &str, min: u64, max: u64) -> Result<u64, String> {
    let v = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("{name}：{} 不是整数", raw.trim()))?;
    if v < min || v > max {
        return Err(format!("{name}：需要 {min} 到 {max}"));
    }
    Ok(v)
}

pub(super) fn limit_size(name: &str, raw: &str, min: usize, max: usize) -> Result<usize, String> {
    let v = crate::security::limits::parse_size(raw)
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
                    limit_size(name, raw, 0, crate::net::http::multipart::MAX_CONFIGURED_STREAM_BODY_BYTES as usize)?
            }
            "WS消息上限" => {
                self.ws_max_message = limit_size(name, raw, 1024, crate::net::ws::MAX_CONFIGURED_MESSAGE_BYTES)?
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
                    limit_size(name, raw, 0, crate::net::http::multipart::MAX_CONFIGURED_STREAM_BODY_BYTES as usize)?
            }
            "multipart文件上限" => {
                self.multipart_max_file_bytes =
                    limit_size(name, raw, 0, crate::net::http::multipart::MAX_CONFIGURED_STREAM_BODY_BYTES as usize)?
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
    pub dic: Arc<crate::runtime::core::model::BuildValue>,
    pub scope: crate::runtime::core::value::DicVal,
    pub func: Arc<crate::runtime::core::model::FuncBox>,
    /// 保持注册时作用域根的强引用：父帧只存弱引用，注册所在函数退出后根帧会被释放。
    pub scope_root: Arc<crate::runtime::core::value::Val>,
}

pub struct HttpServer {
    pub(super) addr: String,
    pub(super) routes: Arc<RouteRegistry>,
    pub(super) router_dic: Mutex<Option<String>>,
    pub(super) router_compiled: Mutex<Option<Vec<u8>>>,
    pub(super) route_handler: Mutex<Option<RouteHandler>>,
    pub(super) vars: Mutex<HashMap<String, String>>,
    pub(super) running: AtomicBool,
    /// 本实例显式覆盖的请求体上限；0 表示实时跟随全局变量 `HTTP_MAX_BODY_BYTES`。
    pub(super) max_body_override: AtomicUsize,
    /// 本实例显式覆盖的每 IP 连接上限；`usize::MAX` 表示实时跟随全局变量。
    pub(super) max_conns_per_ip_override: AtomicUsize,
    /// 本实例显式覆盖的协议上限（名称 → 原始值）；未覆盖项实时读取全局变量。
    pub(super) limit_overrides: Mutex<HashMap<String, String>>,
    pub(super) tls: Mutex<Option<Arc<crate::net::http::tls::TlsState>>>,
    /// 本实例的代理协议覆盖值。None 表示沿用全局默认：全局变量「代理协议」，未设置时回退 `TRUST_PROXY`。
    pub(super) proxy_protocol: Mutex<Option<ProxyProtocol>>,
    /// 测试钩子：settings 里的代理信任是编译期常量，单测用它模拟开启。
    #[cfg(test)]
    pub(super) trust_override: Mutex<Option<(bool, Vec<String>)>>,
}

/// 一台服务器的代理协议策略：是否采信转发头 + 按优先级读取的头名。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProxyProtocol {
    pub(super) raw: String,
    pub(super) trust: bool,
    pub(super) header_names: Vec<String>,
}

impl ProxyProtocol {
    pub(super) fn from_raw(raw: &str) -> Self {
        let (trust, header_names) = crate::host::settings::parse_client_ip_platform(raw);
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
            None => crate::host::settings::global_proxy_protocol().unwrap_or_default(),
        }
    }

    /// 本服务器实际生效的客户端 IP 策略。
    pub(super) fn effective_client_ip_policy(&self) -> (bool, Vec<String>) {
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

    /// 当前请求体上限（字节）；未覆盖时实时读取全局变量。
    pub fn max_body(&self) -> usize {
        let v = self.max_body_override.load(Ordering::Relaxed);
        if v != 0 {
            v
        } else {
            default_body_limit()
        }
    }

    /// 设置请求体上限（字节）；只影响之后读取的请求。
    pub fn set_max_body(&self, bytes: usize) -> Result<(), String> {
        if bytes == 0 || bytes > MAX_CONFIGURED_BODY_BYTES {
            return Err(format!(
                "请求体上限需要 1 到 {} 字节（可写 512KB、1MB）",
                MAX_CONFIGURED_BODY_BYTES
            ));
        }
        self.max_body_override.store(bytes, Ordering::Relaxed);
        Ok(())
    }

    /// 当前每 IP 同时连接上限；0 表示不限制；未覆盖时实时读取全局变量。
    pub fn max_conns_per_ip(&self) -> usize {
        let v = self.max_conns_per_ip_override.load(Ordering::Relaxed);
        if v != usize::MAX {
            v
        } else {
            default_max_conns_per_ip()
        }
    }

    /// 设置每 IP 同时连接上限；只影响之后接受的连接，0 表示不限制。
    pub fn set_max_conns_per_ip(&self, limit: usize) -> Result<(), String> {
        if limit > MAX_CONFIGURED_CONNS_PER_IP {
            return Err(format!(
                "每 IP 连接上限需要 0 到 {}（0 表示不限制）",
                MAX_CONFIGURED_CONNS_PER_IP
            ));
        }
        self.max_conns_per_ip_override
            .store(limit, Ordering::Relaxed);
        Ok(())
    }

    /// 当前生效的协议上限：未显式覆盖的字段实时读取全局变量。
    pub fn limits(&self) -> ServerLimits {
        let mut limits = ServerLimits::default();
        let overrides = self
            .limit_overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (name, raw) in overrides.iter() {
            let _ = limits.set(name, raw);
        }
        limits
    }

    /// 读取某一项协议上限；名称无效返回 None。
    pub fn limit(&self, name: &str) -> Option<String> {
        self.limits().get(name)
    }

    /// 设置某一项协议上限；只影响之后建立的连接/请求。
    pub fn set_limit(&self, name: &str, raw: &str) -> Result<(), String> {
        // 先用默认快照校验名称和取值范围，避免把非法覆盖值存进来。
        ServerLimits::default().set(name, raw)?;
        self.limit_overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(name.to_string(), raw.to_string());
        Ok(())
    }

    /// 本服务器的 TLS 配置状态；普通服务器返回 None。
    pub fn tls_state(&self) -> Option<Arc<crate::net::http::tls::TlsState>> {
        self.tls.lock().ok().and_then(|t| t.clone())
    }

    /// 启用（或复用）本服务器的 TLS 状态；之后 `启动` 会走 TLS 握手。
    pub fn enable_tls(&self) -> Arc<crate::net::http::tls::TlsState> {
        let mut tls = self
            .tls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(state) = tls.as_ref() {
            return state.clone();
        }
        let state = Arc::new(crate::net::http::tls::TlsState::new());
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
    pub fn start_tls(self: &Arc<Self>, tls: Arc<crate::net::http::tls::TlsState>) -> Result<(), String> {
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
                    let handshake = h2::runtime().block_on(async move {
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
                    if crate::host::settings::http2_enabled()
                        && alpn.as_deref() == Some(b"h2")
                    {
                        let _ = h2::serve_tls(tls_stream, me2, remote_addr, guard);
                        return;
                    }
                    let stream = h2::SyncTlsStream::new(tls_stream, raw);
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
    pub(super) fn set_proxy_trust(&self, trust: bool, trusted: &[&str]) {
        let mut slot = self
            .trust_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some((
            trust,
            trusted.iter().map(|entry| entry.to_string()).collect(),
        ));
    }

    pub(super) fn proxy_trust_override(&self) -> Option<(bool, Vec<String>)> {
        self.trust_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

pub(super) static ROUTES: OnceLock<Arc<RouteRegistry>> = OnceLock::new();

/// 进程级全局 HTTP 路由表：引擎内置的 创建服务器 与各库注册的路由必须落在同一张表上。
pub fn routes() -> Arc<RouteRegistry> {
    ROUTES
        .get_or_init(|| Arc::new(RouteRegistry::default()))
        .clone()
}

pub(super) static SERVERS: OnceLock<Mutex<HashMap<String, Weak<HttpServer>>>> = OnceLock::new();

pub(super) fn servers() -> &'static Mutex<HashMap<String, Weak<HttpServer>>> {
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

pub(super) fn default_body_limit() -> usize {
    let v = crate::host::settings::http_max_body_bytes();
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
        max_body_override: AtomicUsize::new(0),
        max_conns_per_ip_override: AtomicUsize::new(usize::MAX),
        limit_overrides: Mutex::new(HashMap::new()),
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
    crate::base::paths::app_dir_path().join("public")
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
pub(super) fn wait_for_drain(timeout: Duration) -> bool {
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

/// 启动期轮询间隔。
pub(super) const STARTUP_ROUTE_POLL: Duration = Duration::from_millis(20);

/// 内置运维端点：它们不进路由表，启动期不能跟着等，否则健康检查会被启动拖住。
pub(super) fn is_ops_path(path: &str) -> bool {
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
pub(super) fn wait_startup_route(ready: impl Fn() -> bool) {
    if ready() {
        return;
    }
    let Some(deadline) = crate::runtime::state::broadcast::startup_wait_deadline() else {
        return;
    };
    while Instant::now() < deadline && crate::runtime::state::broadcast::startup_pending() {
        thread::sleep(STARTUP_ROUTE_POLL);
        if ready() {
            return;
        }
    }
}
