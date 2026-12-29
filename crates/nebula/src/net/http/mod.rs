//! HTTP/WebSocket 服务端：类型、解析、连接处理、TLS、会话、上传与分块解码。

use std::collections::HashMap;

use std::io::{Read, Seek, SeekFrom, Write};

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use std::sync::{Arc, Mutex, OnceLock, Weak};

use std::thread;

use std::time::{Duration, Instant};

use self::chunked::ChunkError;

use crate::net::http::types::{HttpRequest, HttpResponse, RouteRegistry};

use crate::net::ws;

/// HTTP/2 服务端实现（TLS ALPN `h2` 与明文 h2c）；作为子模块以复用本模块的请求管线。
pub(crate) mod h2;

/// WebSocket over TLS：拆分的同步读写适配器。
mod wss;

pub(crate) mod chunked;
pub mod multipart;
pub mod session;
pub mod tls;
pub mod types;
pub use types as http_types;

/// 请求体默认上限：1MB。取自 crate::host::settings::HTTP_MAX_BODY_BYTES，可用服务器对象方法覆盖。
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

/// 单请求体配置上限：64MB。再大的上传应走流式/对象存储，不在内存中一次性读取。
pub const MAX_CONFIGURED_BODY_BYTES: usize = 64 * 1024 * 1024;

const CONN_TIMEOUT: Duration = Duration::from_secs(30);

/// 单个来源 IP 默认同时连接上限；0 表示不限制。
pub const DEFAULT_MAX_CONNS_PER_IP: usize = 64;

/// 单个来源 IP 连接上限的可配置最大值。
pub const MAX_CONFIGURED_CONNS_PER_IP: usize = 4096;

fn conns_by_ip() -> &'static Mutex<HashMap<IpAddr, usize>> {
    CONNS_BY_IP.get_or_init(|| Mutex::new(HashMap::new()))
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

thread_local! {
    static CURRENT_REQ: std::cell::RefCell<Option<ServerRequestInfo>> = const { std::cell::RefCell::new(None) };
    static REQ_HEADERS: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
    static REQ_SECURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CSRF_CURRENT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static RESP_HEADERS: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
    static RESP_COOKIES: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    static RESP_STATUS: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
    static RESP_BODY: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
    /// 静态文件流式正文；与 RESP_BODY 互斥，优先由 write_response 消费。
    static RESP_FILE: std::cell::RefCell<Option<StaticResponseFile>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// 当前请求的流式输出端；只有 HTTP 服务循环在派发前安装。
    static STREAM_SINK: std::cell::RefCell<Option<Box<dyn StreamSink>>> = std::cell::RefCell::new(None);
    static STREAM_STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STREAM_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// 没有流式输出端（HTTP/2 兜底、HEAD、非 HTTP 环境）时暂存的片段。
    static STREAM_BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    static REQ_BODY: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static REQ_FORM: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
}

thread_local! {
    static WS_WRITER: std::cell::RefCell<Option<WsWriter>> = const { std::cell::RefCell::new(None) };
}

mod metrics;
mod client_ip;
mod conn;
mod server;
mod request;
pub mod static_files;
mod response;
mod ws_bridge;
#[allow(unused_imports)]
use metrics::ACTIVE_CONNS;
#[allow(unused_imports)]
use metrics::CONNS_BY_IP;
#[allow(unused_imports)]
use metrics::HALF_OPEN_BY_IP;
#[allow(unused_imports)]
use metrics::REQUESTS_TOTAL;
#[allow(unused_imports)]
use metrics::RESPONSES_2XX;
#[allow(unused_imports)]
use metrics::RESPONSES_3XX;
#[allow(unused_imports)]
use metrics::RESPONSES_4XX;
#[allow(unused_imports)]
use metrics::RESPONSES_5XX;
#[allow(unused_imports)]
use metrics::READY;
#[allow(unused_imports)]
use metrics::STARTED;
pub use metrics::set_ready;
pub use metrics::is_ready;
#[allow(unused_imports)]
use metrics::count_response;
#[allow(unused_imports)]
use metrics::uptime_seconds;
pub use metrics::metrics_text;
#[allow(unused_imports)]
use metrics::metrics_public;
#[allow(unused_imports)]
use metrics::remote_is_loopback;
#[allow(unused_imports)]
use metrics::health_endpoint;
#[allow(unused_imports)]
use metrics::metrics_allowed;
#[allow(unused_imports)]
use metrics::ct_eq_bytes;
#[allow(unused_imports)]
use metrics::canonical_ip;
#[allow(unused_imports)]
use client_ip::MAX_FORWARDED_ENTRY_LEN;
#[allow(unused_imports)]
use client_ip::MAX_FORWARDED_HOPS;
#[allow(unused_imports)]
use client_ip::TrustedNet;
#[allow(unused_imports)]
use client_ip::ip_bits;
#[allow(unused_imports)]
use client_ip::mask_ip;
#[allow(unused_imports)]
use client_ip::trusted_nets;
#[allow(unused_imports)]
use client_ip::is_trusted_proxy;
#[allow(unused_imports)]
use client_ip::parse_forwarded_ip;
#[allow(unused_imports)]
use client_ip::forwarded_header_values;
#[allow(unused_imports)]
use client_ip::forwarded_client;
#[allow(unused_imports)]
use client_ip::client_ip_policy_refs;
#[cfg(test)]
pub(crate) use client_ip::client_ip_with;
#[allow(unused_imports)]
use client_ip::client_ip_with_names;
#[allow(unused_imports)]
use client_ip::client_ip_with_names_inner;
#[allow(unused_imports)]
use client_ip::forwarded_header_pairs;
#[allow(unused_imports)]
use client_ip::proxy_trust_enabled;
#[allow(unused_imports)]
use client_ip::request_client_ip;
#[allow(unused_imports)]
use conn::ConnGuard;
#[allow(unused_imports)]
use conn::ReserveError;
#[allow(unused_imports)]
use conn::try_reserve_conn;
#[allow(unused_imports)]
#[cfg(test)]
use conn::reserve_conn;
#[allow(unused_imports)]
use conn::half_open_by_ip;
#[allow(unused_imports)]
#[cfg(test)]
use conn::parse_max_conns_per_ip;
#[allow(unused_imports)]
use conn::default_max_conns_per_ip;
#[allow(unused_imports)]
use conn::bind_client_conn;
#[allow(unused_imports)]
use conn::handle_conn;
#[allow(unused_imports)]
use conn::WsPlan;
#[allow(unused_imports)]
use conn::prepare_ws;
#[allow(unused_imports)]
use conn::handle_tls_conn;
#[allow(unused_imports)]
use conn::dispatch_request;
#[allow(unused_imports)]
use conn::dispatch_inner;
#[allow(unused_imports)]
use conn::build_request;
#[allow(unused_imports)]
use server::DEFAULT_LISTEN;
pub use server::set_default_listen;
pub use server::default_listen_addr;
pub use server::ServerLimits;
pub use server::LIMIT_NAMES;
#[allow(unused_imports)]
use server::limit_int;
#[allow(unused_imports)]
use server::limit_size;
pub use server::RouteHandler;
pub use server::HttpServer;
#[allow(unused_imports)]
use server::ProxyProtocol;
#[allow(unused_imports)]
use server::ROUTES;
pub use server::routes;
#[allow(unused_imports)]
use server::SERVERS;
#[allow(unused_imports)]
use server::servers;
pub use server::parse_body_limit;
#[allow(unused_imports)]
use server::default_body_limit;
pub use server::normalize_addr;
pub use server::create;
pub use server::public_root;
pub use server::get;
pub use server::all;
#[allow(unused_imports)]
use server::wait_for_drain;
pub use server::shutdown_and_drain;
#[allow(unused_imports)]
use server::STARTUP_ROUTE_POLL;
#[allow(unused_imports)]
use server::is_ops_path;
#[allow(unused_imports)]
use server::wait_startup_route;
pub use request::ServerRequestInfo;
pub use request::set_request_info;
pub use request::set_request_headers;
pub use request::set_request_secure;
pub use request::request_is_secure;
pub use request::request_header;
pub use request::request_cookie;
pub use request::cached_csrf;
pub use request::set_cached_csrf;
pub use request::request_info;
pub use request::set_response_header;
pub use request::take_response_headers;
pub use request::push_response_cookie;
pub use request::take_response_cookies;
pub use request::valid_cookie_name;
pub use request::push_cookie;
pub use request::set_response_status;
pub use request::take_response_status;
pub use request::peek_response_status;
pub use request::set_response_body;
pub use request::take_response_body;
#[allow(unused_imports)]
use request::CORS_ENABLED;
pub use request::set_cors;
pub use request::cors_enabled;
pub(crate) use request::cors_allow_origin;
pub(crate) use request::cors_origin_for;
pub use request::set_request_body;
pub use request::request_body;
pub use request::request_form;
pub use request::request_form_get;
#[allow(unused_imports)]
use request::parse_body_form;
#[allow(unused_imports)]
use request::url_decode_body;
#[allow(unused_imports)]
use request::ParsedHttp;
#[allow(unused_imports)]
use request::ReadHttp;
#[allow(unused_imports)]
use request::multipart_limits;
#[allow(unused_imports)]
use request::read_http_pending;
#[allow(unused_imports)]
use request::connection_keep_alive;
#[allow(unused_imports)]
#[cfg(test)]
use request::read_http;
#[allow(unused_imports)]
use request::write_error;
#[allow(unused_imports)]
use request::write_too_large;
#[allow(unused_imports)]
use request::write_bad_request;
#[allow(unused_imports)]
use request::write_request_timeout;
#[allow(unused_imports)]
use request::drain_briefly;
#[allow(unused_imports)]
use request::UploadsScope;
#[allow(unused_imports)]
use request::install_uploads;
#[allow(unused_imports)]
use static_files::StaticResponseFile;
#[allow(unused_imports)]
use static_files::StaticMultipart;
#[allow(unused_imports)]
use static_files::static_fallback;
pub(crate) use static_files::serve_static_file;
#[allow(unused_imports)]
use static_files::serve_static;
#[allow(unused_imports)]
use static_files::STATIC_RANGE_BOUNDARY;
#[allow(unused_imports)]
use static_files::MAX_STATIC_RANGES;
#[allow(unused_imports)]
use static_files::build_static_multipart;
#[allow(unused_imports)]
use static_files::static_multipart_len;
#[allow(unused_imports)]
use static_files::set_static_response_file;
#[allow(unused_imports)]
use static_files::take_static_response_file;
#[allow(unused_imports)]
use static_files::set_static_headers;
#[allow(unused_imports)]
use static_files::set_static_content_coding;
#[allow(unused_imports)]
use static_files::etag_matches;
#[allow(unused_imports)]
use static_files::parse_http_date_secs;
#[allow(unused_imports)]
use static_files::parse_byte_ranges;
#[allow(unused_imports)]
use static_files::parse_single_range;
#[allow(unused_imports)]
use static_files::split_target;
#[allow(unused_imports)]
use static_files::normalize_target_path;
pub(crate) use response::StreamSink;
#[allow(unused_imports)]
use response::DirectSink;
pub(crate) use response::StreamScope;
#[allow(unused_imports)]
use response::finish_stream;
pub(crate) use response::stream_started;
pub use response::write_stream_chunk;
pub(crate) use response::take_stream_buffer;
#[allow(unused_imports)]
use response::stream_meta;
#[allow(unused_imports)]
use response::valid_header_name;
#[allow(unused_imports)]
use response::write_response;
#[allow(unused_imports)]
use response::dynamic_gzip;
#[allow(unused_imports)]
use response::compressible_type;
#[allow(unused_imports)]
use response::accepts_gzip;
#[allow(unused_imports)]
use response::write_static_body;
#[allow(unused_imports)]
use response::static_truncated;
#[allow(unused_imports)]
use response::reason;
#[allow(unused_imports)]
use response::find_subslice;
#[allow(unused_imports)]
use response::has_bare_lf;
#[allow(unused_imports)]
use ws_bridge::WsOut;
#[allow(unused_imports)]
use ws_bridge::WsWriterInner;
#[allow(unused_imports)]
use ws_bridge::WsSenderSlot;
#[allow(unused_imports)]
use ws_bridge::WS_SENDERS;
#[allow(unused_imports)]
use ws_bridge::ws_senders;
#[allow(unused_imports)]
use ws_bridge::register_ws_sender;
pub use ws_bridge::broadcast_ws_text;
#[allow(unused_imports)]
use ws_bridge::close_active_websockets;
pub use ws_bridge::WsWriter;
#[allow(unused_imports)]
use ws_bridge::ws_writer_loop;
pub use ws_bridge::current_ws_writer;
#[allow(unused_imports)]
use ws_bridge::finish_current_ws_writer;
#[allow(unused_imports)]
use ws_bridge::ws_origin_allowed;
#[allow(unused_imports)]
use ws_bridge::ws_no_origin_token_ok;
#[cfg(test)]
mod target_tests;
