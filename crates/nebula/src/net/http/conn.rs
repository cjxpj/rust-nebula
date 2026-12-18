use super::*;

/// 连接计数守卫：线程退出（含提前 return）时归还全局、每 IP 与半开名额。
pub(super) struct ConnGuard {
    pub(super) ip: Option<IpAddr>,
    pub(super) counted_per_ip: bool,
    /// 仍处于「请求头未收完」阶段时计入半开配额；收完头后立即归还。
    pub(super) half_open_ip: Option<IpAddr>,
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
    pub(super) fn mark_headers_done(&mut self) {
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
    pub(super) fn rebind(&mut self, new_ip: IpAddr, per_ip: usize) -> bool {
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
pub(super) enum ReserveError {
    /// 全局连接数达到上限。
    Global,
    /// 该 IP 已建立连接过多或半开连接过多。
    PerIp,
}

/// 预留一个连接名额；全局或每 IP 达到上限时返回错误原因。
pub(super) fn try_reserve_conn(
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
pub(super) fn reserve_conn(ip: Option<IpAddr>, per_ip: usize) -> Option<ConnGuard> {
    try_reserve_conn(
        ip,
        per_ip,
        crate::host::settings::HTTP_MAX_CONNS,
        crate::host::settings::HTTP_MAX_HALF_OPEN_PER_IP,
    )
    .ok()
}

pub(super) fn half_open_by_ip() -> &'static Mutex<HashMap<IpAddr, usize>> {
    HALF_OPEN_BY_IP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 解析每 IP 连接上限；非法或越界返回 `None`。
#[cfg(test)]
pub(super) fn parse_max_conns_per_ip(raw: &str) -> Option<usize> {
    let value = raw.trim().parse::<usize>().ok()?;
    (value <= MAX_CONFIGURED_CONNS_PER_IP).then_some(value)
}

pub(super) fn default_max_conns_per_ip() -> usize {
    let v = crate::host::settings::HTTP_MAX_CONNS_PER_IP;
    if v <= MAX_CONFIGURED_CONNS_PER_IP {
        v
    } else {
        DEFAULT_MAX_CONNS_PER_IP
    }
}

/// 读到请求头后，按真实客户端 IP 补占/改绑每 IP 名额，并同步 `remote`。
///
/// 返回 `false` 表示真实客户端已超过每 IP 上限，调用方应关闭连接。
pub(super) fn bind_client_conn(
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

pub(super) fn handle_conn(
    mut stream: TcpStream,
    server: Arc<HttpServer>,
    mut guard: ConnGuard,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(CONN_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONN_TIMEOUT));
    let peer = stream.peer_addr().ok();
    // 明文 HTTP/2：客户端直接以 h2c 前导开头，转交异步 h2 服务端。
    // 默认只接受回环来源的 h2c，避免公网明文端口绕过连接数模型或造成代理协议混淆。
    if crate::host::settings::bool_of("HTTP2_ENABLED", crate::host::settings::HTTP2_ENABLED)
        && h2::looks_like_h2c(&stream)
    {
        let loopback = peer.map(|a| a.ip().is_loopback()).unwrap_or(false);
        if crate::host::settings::bool_of(
            "HTTP2_PRIOR_KNOWLEDGE_ANY",
            crate::host::settings::HTTP2_PRIOR_KNOWLEDGE_ANY,
        ) || loopback
        {
            return h2::serve_plain(stream, server, peer, guard);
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
pub(super) struct WsPlan {
    pub(super) key: String,
    pub(super) selected: Option<String>,
    pub(super) deflate: bool,
    pub(super) req: HttpRequest,
    pub(super) handler: crate::net::http::types::WsHandler,
}

/// 校验 Origin / 版本 / 密钥 / 子协议并解析路由；失败时返回应回写的响应。
pub(super) fn prepare_ws(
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
    let deflate = crate::host::settings::WS_DEFLATE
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
pub(super) fn handle_tls_conn(
    mut stream: h2::SyncTlsStream,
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
                stream: &mut stream as *mut h2::SyncTlsStream,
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

/// 路由/网页词库/静态回退 + 词库设置的响应状态、头与原始正文。
pub(super) fn dispatch_request(
    server: &Arc<HttpServer>,
    req: &HttpRequest,
    secure: bool,
) -> (HttpResponse, HashMap<String, String>) {
    REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
    let out = dispatch_inner(server, req, secure);
    count_response(out.0.status);
    out
}

pub(super) fn dispatch_inner(
    server: &Arc<HttpServer>,
    req: &HttpRequest,
    secure: bool,
) -> (HttpResponse, HashMap<String, String>) {
    // 请求级能力作用域：模板渲染、健康检查与静态回退都继承进入请求时的策略。
    let _request_scope = crate::security::capability::capture_scope().enter();
    set_request_info(ServerRequestInfo {
        url_path: req.path.clone(),
        method: req.method.clone(),
        query: req.query.clone(),
        remote_addr: req.remote_addr.clone(),
    });
    set_request_headers(&req.headers);
    set_request_secure(secure);
    set_request_body(req.body.clone());

    if let Some(resp) = crate::net::http::session::csrf_guard(req) {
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
                            .map(|h| crate::net::webdic::serve_with_route_func(&h, &req.path, &req))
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
                        let routed = crate::net::webdic::serve_with_router(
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

pub(super) fn build_request(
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
