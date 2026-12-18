use super::*;

pub(super) enum WsOut {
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

pub(super) struct WsWriterInner {
    pub(super) pending: AtomicUsize,
    pub(super) max_pending: usize,
    pub(super) max_frame: usize,
    /// 是否协商了 permessage-deflate：协商后达到阈值的消息在入队前压缩。
    pub(super) deflate: bool,
    pub(super) closed: AtomicBool,
    pub(super) cancel: Arc<AtomicBool>,
    /// 强制断开底层连接（明文 socket shutdown / TLS 底层 socket shutdown）。
    pub(super) shutdown: Arc<dyn Fn() + Send + Sync>,
}

pub(super) struct WsSenderSlot {
    pub(super) tx: Weak<std::sync::mpsc::SyncSender<WsOut>>,
    pub(super) inner: Weak<WsWriterInner>,
    /// 建立连接时的请求路径：`broadcast_ws_text` 按前缀筛选，避免把面板帧发给别的 WS 路由。
    pub(super) scope: String,
}

pub(super) static WS_SENDERS: OnceLock<Mutex<Vec<WsSenderSlot>>> = OnceLock::new();

pub(super) fn ws_senders() -> &'static Mutex<Vec<WsSenderSlot>> {
    WS_SENDERS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(super) fn register_ws_sender(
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
pub(super) fn close_active_websockets(code: u16, reason: &str) -> usize {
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
    pub(super) tx: Arc<std::sync::mpsc::SyncSender<WsOut>>,
    pub(super) inner: Arc<WsWriterInner>,
}

impl WsWriter {
    pub(super) fn with_limits(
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

    pub(super) fn hard_shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.cancel.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(WsOut::Shutdown);
        (self.inner.shutdown)();
    }

    pub(super) fn frame(&self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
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
            && payload.len() >= crate::host::settings::WS_DEFLATE_MIN_BYTES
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

pub(super) fn ws_writer_loop(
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

/// 当前线程正在处理的 WS 连接的写句柄（由 HTTP 服务端在调用 WS 处理函数前安装， 处理函数据此把句柄登记进广播表 / 注入词库）。
pub fn current_ws_writer() -> Option<WsWriter> {
    WS_WRITER.with(|w| w.borrow().clone())
}

/// 连接处理结束时回收写线程：只入队 Shutdown，写线程清空队列后关闭套接字。
pub(super) fn finish_current_ws_writer() {
    WS_WRITER.with(|w| {
        if let Some(writer) = w.borrow_mut().take() {
            writer.finish();
        }
    });
}

/// WebSocket 握手来源校验：浏览器带 Origin 时必须与 Host 同源，
/// 防止任意网页跨站打开本地/内网 WS（CSWSH）。
///
/// 缺失 Origin 时按 `WS_REQUIRE_TOKEN_WITHOUT_ORIGIN` 决定是否要求令牌；
/// 失败统一回 404，避免用 403/404/101 的差异枚举已注册的 WS 路由。
pub(super) fn ws_origin_allowed(headers: &HashMap<String, String>) -> bool {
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
pub(super) fn ws_no_origin_token_ok(headers: &HashMap<String, String>) -> bool {
    if !crate::host::settings::bool_of(
        "WS_REQUIRE_TOKEN_WITHOUT_ORIGIN",
        crate::host::settings::WS_REQUIRE_TOKEN_WITHOUT_ORIGIN,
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
    match crate::host::settings::text_of("WS_HANDSHAKE_TOKEN", crate::host::settings::WS_HANDSHAKE_TOKEN) {
        Some(expected) => given
            .map(|g| ct_eq_bytes(expected.as_bytes(), g.as_bytes()))
            .unwrap_or(false),
        None => given.map(|g| !g.is_empty()).unwrap_or(false),
    }
}
