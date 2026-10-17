//! FTP 服务端。
//!
//! 手写的**最小可用 FTP 服务端**（`std::net` + 线程，零额外依赖），并为控制面板提供
//! `get_ftp`/`save_ftp` 两个 OPUI type：
//!   - 命令：`USER/PASS/SYST/FEAT/PWD/CWD/CDUP/TYPE/PASV/PORT/LIST/NLST/SIZE/MDTM/`
//!     `RETR/STOR/DELE/MKD/RMD/RNFR/RNTO/QUIT/NOOP/AUTH/PBSZ/PROT/OPTS/HELP`；
//!   - 根目录锁定在数据目录（`crate::common::app_dir()`），按路径段归一化，拒绝 `..` 越权；
//!   - 被动模式（PASV）在配置的端口范围内挑选可用端口，主动模式（PORT）主动连接客户端；
//!   - **显式 FTPS**：`AUTH TLS` 升级控制连接，`PBSZ 0` + `PROT P` 令数据连接走 TLS；
//!     自签名证书由 `rcgen` 生成、`rustls` 承载；
//!   - 配置读写 `private/system/config.yaml` 的 `[FTP]` 段（键名：启用/端口/用户名/
//!     密码/调试/TLS/PASV端口起始/PASV端口结束）。
//!
//!   - 不做开机自动启动；本模块
//!     仅由 `save_ftp` 触发启停，`get_ftp` 额外回传运行状态与监听端口。

use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::{Datelike, Local, TimeZone};
use once_cell::sync::Lazy;
use serde_json::{json, Map, Value};

use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

use crate::common::{app_dir, b, err, i, ok, reg, s};

// ===================== 常量 =====================

/// 控制连接空闲超时。
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// PASV 数据连接 Accept 超时。
const DATA_TIMEOUT: Duration = Duration::from_secs(30);
/// 控制连接写入超时。
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// 配置默认值。
const DEFAULT_PORT: i64 = 21;
const DEFAULT_PASV_START: i64 = 32000;
const DEFAULT_PASV_END: i64 = 32005;

// ===================== 注册 =====================

/// 注册 FTP 相关 OPUI type（`get_ftp`/`save_ftp`）。
pub fn register(ctx: &PluginContext) {
    reg(ctx, &["get_ftp", "save_ftp"], handle_api);
}

fn handle_api(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_ftp" => get_ftp(req),
        "save_ftp" => save_ftp(req),
        other => err(format!("未知的 FTP 类型: {other}")),
    }
}

// ===================== 配置结构 =====================

/// FTP 配置。
#[derive(Clone)]
struct FtpConfig {
    open: bool,
    port: u16,
    username: String,
    password: String,
    debug: bool,
    tls: bool,
    pasv_start: u16,
    pasv_end: u16,
}

/// 运行中的 FTP 服务句柄（`stop` 用于协作式停止）。
struct FtpHandle {
    stop: Arc<AtomicBool>,
    config: FtpConfig,
}

/// 进程级单例：当前运行中的 FTP 服务。
static SERVER: Lazy<Mutex<Option<Arc<FtpHandle>>>> = Lazy::new(|| Mutex::new(None));

// ===================== OPUI API =====================

/// `get_ftp`：回读 `[FTP]` 配置，并附带运行状态与监听端口。
fn get_ftp(_req: &ApiRequest) -> ApiResponse {
    let cfg = load_ftp_config();
    let (running, listen_port) = current_status();
    ok(json!({
        "open": cfg.open,
        "port": cfg.port,
        "username": cfg.username,
        "password": cfg.password,
        "debug": cfg.debug,
        "tls": cfg.tls,
        "pasv_port_start": cfg.pasv_start,
        "pasv_port_end": cfg.pasv_end,
        "running": running,
        "listen_port": listen_port,
    }))
}

/// `save_ftp`：校验并写入 `[FTP]` 配置，然后按「启用」启停服务端。
fn save_ftp(req: &ApiRequest) -> ApiResponse {
    let open = b(req, "open");
    let raw_port = i(req, "port");
    let port = if raw_port <= 0 {
        DEFAULT_PORT
    } else {
        raw_port
    };
    if port > 65535 {
        return err("端口必须在 1-65535 之间");
    }
    let username = s(req, "username");
    let password = s(req, "password");
    let debug = b(req, "debug");
    let tls = b(req, "tls");
    let pasv_start = {
        let v = i(req, "pasv_port_start");
        if v <= 0 {
            DEFAULT_PASV_START
        } else {
            v
        }
    };
    let pasv_end = {
        let v = i(req, "pasv_port_end");
        if v <= 0 {
            DEFAULT_PASV_END
        } else {
            v
        }
    };
    if pasv_start < 1 || pasv_start > 65535 || pasv_end < 1 || pasv_end > 65535 {
        return err("数据端口范围必须在 1-65535 之间");
    }
    if pasv_start > pasv_end {
        return err("起始端口不能大于结束端口");
    }

    let cfg = FtpConfig {
        open,
        port: port as u16,
        username,
        password,
        debug,
        tls,
        pasv_start: pasv_start as u16,
        pasv_end: pasv_end as u16,
    };

    if let Err(e) = write_ftp_config(&cfg) {
        return err(format!("保存 FTP 配置失败: {e}"));
    }

    if open {
        match start_ftp(&cfg) {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        }
    } else {
        stop_ftp();
        ok(json!({}))
    }
}

// ===================== 服务端生命周期 =====================

/// 启动 FTP 服务端（先停旧服务；端口占用返回明确错误）。幂等。
fn start_ftp(cfg: &FtpConfig) -> Result<(), String> {
    stop_ftp();

    let listener = TcpListener::bind(("0.0.0.0", cfg.port))
        .map_err(|e| format!("FTP 监听失败：端口 {} 可能已被占用（{e}）", cfg.port))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("FTP 监听初始化失败: {e}"))?;

    if cfg.tls {
        // 显式 FTPS：控制连接支持 `AUTH TLS`（自签名证书由 rcgen 生成），数据连接支持 `PROT P`。
        nebula_engine::log_plugin(
            "opui-server",
            &format!(
                "FTPS 已启用显式 TLS（AUTH TLS / PROT P，自签名证书），端口 {}",
                cfg.port
            ),
        );
    }
    nebula_engine::log_plugin(
        "opui-server",
        &format!(
            "FTP 服务已启动，端口: {}, PASV 端口范围: {}-{}",
            cfg.port, cfg.pasv_start, cfg.pasv_end
        ),
    );

    let handle = Arc::new(FtpHandle {
        stop: Arc::new(AtomicBool::new(false)),
        config: cfg.clone(),
    });
    *SERVER.lock().unwrap() = Some(handle.clone());

    thread::spawn(move || accept_loop(listener, handle));
    Ok(())
}

/// 停止 FTP 服务端（幂等）。
fn stop_ftp() {
    if let Some(handle) = SERVER.lock().unwrap().take() {
        handle.stop.store(true, Ordering::SeqCst);
    }
}

/// 当前运行状态：(是否运行中, 监听端口)。
fn current_status() -> (bool, u16) {
    match SERVER.lock().unwrap().as_ref() {
        Some(h) => (true, h.config.port),
        None => (false, 0),
    }
}

/// Accept 循环：非阻塞轮询，便于协作式停止（约 100ms 延迟）。
fn accept_loop(listener: TcpListener, handle: Arc<FtpHandle>) {
    loop {
        if handle.stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((conn, _)) => {
                let _ = conn.set_nonblocking(false);
                let cfg = handle.config.clone();
                thread::spawn(move || {
                    let _ = serve(conn, cfg);
                });
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => {
                if handle.stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    // 退出时清理运行状态（仅当仍是本句柄时）。
    let mut guard = SERVER.lock().unwrap();
    if let Some(cur) = guard.as_ref() {
        if Arc::ptr_eq(cur, &handle) {
            *guard = None;
        }
    }
}

fn serve(ctrl: TcpStream, cfg: FtpConfig) -> std::io::Result<()> {
    let _ = ctrl.set_read_timeout(Some(IDLE_TIMEOUT));
    let _ = ctrl.set_write_timeout(Some(WRITE_TIMEOUT));
    let mut session = Session::new(ctrl, cfg)?;
    session.run();
    Ok(())
}

// ===================== 连接流（明文 / TLS） =====================

/// 控制 / 数据连接统一抽象：明文 TCP 或 TLS（`AUTH TLS` 升级后）。
enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>),
    /// 升级过程中的占位（不应被读写）。
    Closed,
}

impl Stream {
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        match self {
            Stream::Plain(s) => s.local_addr(),
            Stream::Tls(t) => t.sock.local_addr(),
            Stream::Closed => Err(std::io::Error::new(ErrorKind::NotConnected, "closed")),
        }
    }

    fn shutdown(&mut self) {
        match self {
            Stream::Plain(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Stream::Tls(t) => {
                // TLS 数据连接：先发 close_notify 再关闭套接字，避免客户端报错。
                let _ = t.conn.send_close_notify();
                let _ = t.flush();
                let _ = t.sock.shutdown(Shutdown::Both);
            }
            Stream::Closed => {}
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(t) => t.read(buf),
            Stream::Closed => Err(std::io::Error::new(ErrorKind::NotConnected, "closed")),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(t) => t.write(buf),
            Stream::Closed => Err(std::io::Error::new(ErrorKind::NotConnected, "closed")),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(t) => t.flush(),
            Stream::Closed => Ok(()),
        }
    }
}

/// FTPS 用的自签名证书 + rustls 服务端配置（进程级一次构建）。
static TLS_CONFIG: Lazy<Option<Arc<rustls::ServerConfig>>> = Lazy::new(|| {
    // 用 rcgen 生成自签名证书。
    let cert =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "nebula".to_string()])
            .ok()?;
    let cert_der = cert.cert.der().clone();
    let key_der = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der.into())
        .ok()?;
    Some(Arc::new(cfg))
});

fn tls_config() -> Option<Arc<rustls::ServerConfig>> {
    TLS_CONFIG.clone()
}

/// 把一个明文 TCP 连接升级为 TLS 服务端连接（FTPS 的控制/数据连接均由服务端发起握手）。
fn upgrade_tls(raw: TcpStream) -> Option<Stream> {
    let cfg = tls_config()?;
    let conn = rustls::ServerConnection::new(cfg).ok()?;
    Some(Stream::Tls(Box::new(rustls::StreamOwned::new(conn, raw))))
}

// ===================== 会话 =====================

struct Session {
    /// 控制连接（明文或 TLS；读写同一流对象，便于 `AUTH TLS` 原地升级）。
    ctrl: Stream,
    /// 控制连接读缓冲（按行读取）。
    rbuf: Vec<u8>,
    root: PathBuf,
    /// 当前工作目录（虚拟路径，相对于 root，按段存储）。
    work_dir: Vec<String>,
    user: String,
    authenticated: bool,
    data_listener: Option<TcpListener>,
    data_conn: Option<TcpStream>,
    rnfr: Option<PathBuf>,
    cfg_user: String,
    cfg_pass: String,
    pasv_min: u16,
    pasv_max: u16,
    debug: bool,
    /// 数据连接是否走 TLS（`PROT P`）。
    proto_private: bool,
}

impl Session {
    fn new(ctrl: TcpStream, cfg: FtpConfig) -> std::io::Result<Session> {
        let root = fs::canonicalize(app_dir()).unwrap_or_else(|_| app_dir());
        Ok(Session {
            ctrl: Stream::Plain(ctrl),
            rbuf: Vec::new(),
            root,
            work_dir: Vec::new(),
            user: String::new(),
            authenticated: false,
            data_listener: None,
            data_conn: None,
            rnfr: None,
            cfg_user: cfg.username,
            cfg_pass: cfg.password,
            pasv_min: cfg.pasv_start,
            pasv_max: cfg.pasv_end,
            debug: cfg.debug,
            proto_private: false,
        })
    }

    fn run(&mut self) {
        self.reply(220, "Nebula FTP Server ready");
        loop {
            let line = match self.read_line() {
                Ok(Some(l)) => l,
                _ => return,
            };
            if line.is_empty() {
                continue;
            }
            let (cmd, arg) = match line.find(' ') {
                Some(idx) => (
                    line[..idx].to_ascii_uppercase(),
                    line[idx + 1..].to_string(),
                ),
                None => (line.to_ascii_uppercase(), String::new()),
            };
            if self.debug {
                nebula_engine::log_plugin("opui-server", &format!("FTP > {} {}", cmd, arg));
            }
            match cmd.as_str() {
                "USER" => self.cmd_user(&arg),
                "PASS" => self.cmd_pass(&arg),
                "QUIT" => {
                    self.reply(221, "Goodbye");
                    return;
                }
                "PWD" | "XPWD" => self.cmd_pwd(),
                "CWD" => self.cmd_cwd(&arg),
                "CDUP" => self.cmd_cwd(".."),
                "TYPE" => self.cmd_type(&arg),
                "PASV" => self.cmd_pasv(),
                "PORT" => self.cmd_port(&arg),
                "LIST" | "NLST" => self.cmd_list(&arg),
                "RETR" => self.cmd_retr(&arg),
                "STOR" => self.cmd_stor(&arg),
                "DELE" => self.cmd_dele(&arg),
                "MKD" | "XMKD" => self.cmd_mkd(&arg),
                "RMD" | "XRMD" => self.cmd_rmd(&arg),
                "RNFR" => self.cmd_rnfr(&arg),
                "RNTO" => self.cmd_rnto(&arg),
                "SIZE" => self.cmd_size(&arg),
                "MDTM" => self.cmd_mdtm(&arg),
                "SYST" => self.reply(215, "UNIX Type: L8"),
                "FEAT" => self.reply(211, "UTF8\n SIZE\n MDTM\n AUTH TLS\n PBSZ\n PROT\nEnd"),
                "AUTH" => self.cmd_auth(&arg),
                "PBSZ" => self.reply(200, "PBSZ=0"),
                "PROT" => self.cmd_prot(&arg),
                "OPTS" => self.cmd_opts(&arg),
                "NOOP" => self.reply(200, "OK"),
                "HELP" => self.reply(
                    214,
                    "Supported: USER PASS QUIT PWD CWD CDUP TYPE PASV PORT LIST NLST RETR STOR \
                     DELE MKD RMD RNFR RNTO SIZE MDTM SYST FEAT NOOP",
                ),
                _ => {
                    if self.debug {
                        nebula_engine::log_plugin("opui-server", &format!("FTP 未知命令: {cmd}"));
                    }
                    self.reply(502, "Command not implemented");
                }
            }
        }
    }

    // ---------- 底层 IO ----------

    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        let mut buf = std::mem::take(&mut self.rbuf);
        loop {
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                self.rbuf = buf;
                let s = String::from_utf8_lossy(&line)
                    .trim_end_matches(['\r', '\n'])
                    .to_string();
                return Ok(Some(s));
            }
            let mut chunk = [0u8; 4096];
            let n = self.ctrl.read(&mut chunk)?;
            if n == 0 {
                self.rbuf = buf;
                return Ok(None);
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn reply(&mut self, code: u16, msg: &str) {
        let lines: Vec<&str> = msg.split('\n').collect();
        let last = lines.len().saturating_sub(1);
        let mut out = String::new();
        for (idx, l) in lines.iter().enumerate() {
            if idx < last {
                out.push_str(&format!("{}-{}\r\n", code, l));
            } else {
                out.push_str(&format!("{} {}\r\n", code, l));
            }
        }
        let _ = self.ctrl.write_all(out.as_bytes());
        let _ = self.ctrl.flush();
        if self.debug {
            nebula_engine::log_plugin("opui-server", &format!("FTP < {}", out.trim_end()));
        }
    }

    // ---------- 认证 ----------

    fn auth(&mut self) -> bool {
        if !self.authenticated {
            self.reply(530, "Not logged in");
            return false;
        }
        true
    }

    fn cmd_user(&mut self, arg: &str) {
        self.user = arg.to_string();
        self.authenticated = false;
        if arg == "anonymous"
            || arg == "ftp"
            || (self.cfg_user.is_empty() && self.cfg_pass.is_empty())
        {
            self.authenticated = true;
            self.reply(230, "Login accepted");
            return;
        }
        self.reply(331, "Password required");
    }

    fn cmd_pass(&mut self, arg: &str) {
        if self.user == "anonymous"
            || self.user == "ftp"
            || (self.cfg_user.is_empty() && self.cfg_pass.is_empty())
        {
            self.authenticated = true;
            self.reply(230, "Login accepted");
            return;
        }
        if self.user == self.cfg_user && arg == self.cfg_pass {
            self.authenticated = true;
            self.reply(230, "Login successful");
            return;
        }
        self.reply(530, "Login incorrect");
    }

    // ---------- 路径 ----------

    /// 将虚拟路径解析为 root 下的物理路径与归一化路径段；拒绝 `..` 越权。
    fn resolve(&self, vpath: &str) -> Result<(PathBuf, Vec<String>), String> {
        let mut segs: Vec<String> = if vpath.starts_with('/') {
            Vec::new()
        } else {
            self.work_dir.clone()
        };
        for part in vpath.split(|c| c == '/' || c == '\\') {
            match part {
                "" | "." => {}
                ".." => {
                    segs.pop();
                }
                other => {
                    // Windows 盘符/备用数据流等特殊段一律拒绝。
                    if other.contains(':') {
                        return Err("路径越权".to_string());
                    }
                    segs.push(other.to_string());
                }
            }
        }
        let mut full = self.root.clone();
        for seg in &segs {
            full.push(seg);
        }
        if !full.starts_with(&self.root) {
            return Err("路径越权".to_string());
        }
        Ok((full, segs))
    }

    fn virtual_path(segs: &[String]) -> String {
        if segs.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", segs.join("/"))
        }
    }

    // ---------- 目录操作 ----------

    fn cmd_pwd(&mut self) {
        if !self.auth() {
            return;
        }
        self.reply(257, &format!("\"{}\"", Self::virtual_path(&self.work_dir)));
    }

    fn cmd_cwd(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        let (full, segs) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::metadata(&full) {
            Ok(md) if md.is_dir() => {
                self.work_dir = segs;
                self.reply(250, "Directory changed");
            }
            _ => self.reply(550, "Directory not found"),
        }
    }

    fn cmd_mkd(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::create_dir_all(&full) {
            Ok(()) => self.reply(257, &format!("\"{arg}\" created")),
            Err(e) => self.reply(550, &format!("MKD failed: {e}")),
        }
    }

    fn cmd_rmd(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        let res = fs::remove_dir(&full).or_else(|_| fs::remove_file(&full));
        match res {
            Ok(()) => self.reply(250, "Directory removed"),
            Err(e) => self.reply(550, &format!("RMD failed: {e}")),
        }
    }

    // ---------- 传输模式 ----------

    fn cmd_type(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        match arg.trim().to_ascii_uppercase().as_str() {
            "I" => self.reply(200, "Type set to Binary"),
            "A" | "A N" => self.reply(200, "Type set to ASCII"),
            _ => self.reply(504, "Type not supported"),
        }
    }

    // ---------- 被动模式 ----------

    fn cmd_pasv(&mut self) {
        if !self.auth() {
            return;
        }
        self.close_data();
        let mut chosen: Option<(TcpListener, u16)> = None;
        for p in self.pasv_min..=self.pasv_max {
            if let Ok(l) = TcpListener::bind(("0.0.0.0", p)) {
                chosen = Some((l, p));
                break;
            }
        }
        let (listener, port) = match chosen {
            Some(v) => v,
            None => {
                self.reply(425, "Cannot open data connection");
                return;
            }
        };
        self.data_listener = Some(listener);
        let p1 = port / 256;
        let p2 = port % 256;
        let ip = self.pasv_host().replace('.', ",");
        self.reply(227, &format!("Entering Passive Mode ({ip},{p1},{p2})"));
    }

    /// 选择返回给客户端的 PASV 地址（优先控制连接的本端 IPv4，否则取局域网地址）。
    fn pasv_host(&self) -> String {
        if let Ok(la) = self.ctrl.local_addr() {
            let ip = la.ip().to_string();
            if ip.contains('.') && ip != "0.0.0.0" {
                return ip;
            }
        }
        lan_ip()
    }

    // ---------- 主动模式 ----------

    fn cmd_port(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        let parts: Vec<&str> = arg.split(',').collect();
        if parts.len() != 6 {
            self.reply(501, "Invalid PORT format");
            return;
        }
        let mut nums = [0u32; 6];
        for (idx, p) in parts.iter().enumerate() {
            match p.trim().parse::<u32>() {
                Ok(v) if v <= 255 => nums[idx] = v,
                _ => {
                    self.reply(501, "Invalid PORT format: non-numeric value");
                    return;
                }
            }
        }
        let host = format!("{}.{}.{}.{}", nums[0], nums[1], nums[2], nums[3]);
        let port = (nums[4] * 256 + nums[5]) as u16;
        self.close_data();
        let addr: SocketAddr = match format!("{host}:{port}").parse() {
            Ok(a) => a,
            Err(_) => {
                self.reply(501, "Invalid PORT format");
                return;
            }
        };
        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
            Ok(c) => {
                let _ = c.set_read_timeout(Some(DATA_TIMEOUT));
                let _ = c.set_write_timeout(Some(DATA_TIMEOUT));
                self.data_conn = Some(c);
                self.reply(200, "PORT command successful");
            }
            Err(e) => {
                if self.debug {
                    nebula_engine::log_plugin(
                        "opui-server",
                        &format!("FTP PORT 连接失败 {addr}: {e}"),
                    );
                }
                self.reply(425, "Cannot open data connection");
            }
        }
    }

    // ---------- 数据连接 ----------

    /// 获取已就绪的数据连接（PASV 时在超时内 Accept，PORT 时取已建连接）；
    /// `PROT P` 时对数据连接执行 TLS 握手。
    fn take_data_conn(&mut self) -> Option<Stream> {
        let raw: Option<TcpStream> = if let Some(listener) = self.data_listener.take() {
            accept_timeout(&listener, DATA_TIMEOUT).ok()
        } else {
            self.data_conn.take()
        };
        let raw = raw?;
        if self.proto_private {
            upgrade_tls(raw)
        } else {
            Some(Stream::Plain(raw))
        }
    }

    fn close_data(&mut self) {
        self.data_listener = None;
        if let Some(c) = self.data_conn.take() {
            let _ = c.shutdown(Shutdown::Both);
        }
    }

    // ---------- 列表 ----------

    fn cmd_list(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        let target = if arg.is_empty() || arg.starts_with('-') {
            ""
        } else {
            arg
        };
        let (full, _) = match self.resolve(target) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        self.reply(150, "Opening data connection for directory listing");
        let mut dc = match self.take_data_conn() {
            Some(c) => c,
            None => {
                self.reply(425, "Cannot open data connection");
                return;
            }
        };
        let rd = match fs::read_dir(&full) {
            Ok(v) => v,
            Err(e) => {
                self.close_data();
                self.reply(550, &format!("LIST failed: {e}"));
                return;
            }
        };
        let mut out = String::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let md = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            out.push_str(&format_list_line(&md, &name));
            out.push_str("\r\n");
        }
        let _ = dc.write_all(out.as_bytes());
        let _ = dc.flush();
        dc.shutdown();
        self.close_data();
        self.reply(226, "Transfer complete");
    }

    // ---------- 下载 ----------

    fn cmd_retr(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::metadata(&full) {
            Ok(md) if !md.is_dir() => {}
            _ => {
                self.reply(550, "File not found");
                return;
            }
        }
        self.reply(150, "Opening data connection for file download");
        let mut dc = match self.take_data_conn() {
            Some(c) => c,
            None => {
                self.reply(425, "Cannot open data connection");
                return;
            }
        };
        match File::open(&full) {
            Ok(mut f) => {
                let _ = std::io::copy(&mut f, &mut dc);
            }
            Err(e) => {
                self.close_data();
                self.reply(550, &format!("Cannot open file: {e}"));
                return;
            }
        }
        let _ = dc.flush();
        dc.shutdown();
        self.close_data();
        self.reply(226, "Transfer complete");
    }

    // ---------- 上传 ----------

    fn cmd_stor(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        self.reply(150, "Opening data connection for file upload");
        let mut dc = match self.take_data_conn() {
            Some(c) => c,
            None => {
                self.reply(425, "Cannot open data connection");
                return;
            }
        };
        if let Some(parent) = full.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                self.close_data();
                self.reply(550, &format!("Cannot create directory: {e}"));
                return;
            }
        }
        match File::create(&full) {
            Ok(mut f) => {
                let _ = std::io::copy(&mut dc, &mut f);
                let _ = f.flush();
            }
            Err(e) => {
                self.close_data();
                self.reply(550, &format!("Cannot create file: {e}"));
                return;
            }
        }
        dc.shutdown();
        self.close_data();
        self.reply(226, "Transfer complete");
    }

    // ---------- 删除 / 重命名 / 属性 ----------

    fn cmd_dele(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::remove_file(&full) {
            Ok(()) => self.reply(250, "File deleted"),
            Err(e) => self.reply(550, &format!("DELE failed: {e}")),
        }
    }

    fn cmd_rnfr(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        if fs::metadata(&full).is_err() {
            self.reply(550, "File not found");
            return;
        }
        self.rnfr = Some(full);
        self.reply(350, "Ready for RNTO");
    }

    fn cmd_rnto(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        let from = match self.rnfr.take() {
            Some(p) => p,
            None => {
                self.reply(503, "RNFR required first");
                return;
            }
        };
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (to, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::rename(&from, &to) {
            Ok(()) => self.reply(250, "File renamed"),
            Err(e) => self.reply(550, &format!("Rename failed: {e}")),
        }
    }

    fn cmd_size(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::metadata(&full) {
            Ok(md) => self.reply(213, &md.len().to_string()),
            Err(_) => self.reply(550, "File not found"),
        }
    }

    fn cmd_mdtm(&mut self, arg: &str) {
        if !self.auth() {
            return;
        }
        if arg.is_empty() {
            self.reply(501, "Filename required");
            return;
        }
        let (full, _) = match self.resolve(arg) {
            Ok(v) => v,
            Err(e) => {
                self.reply(550, &e);
                return;
            }
        };
        match fs::metadata(&full) {
            Ok(md) => {
                let secs = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let ts = chrono::Utc
                    .timestamp_opt(secs, 0)
                    .single()
                    .map(|d| d.format("%Y%m%d%H%M%S").to_string())
                    .unwrap_or_else(|| "19700101000000".to_string());
                self.reply(213, &ts);
            }
            Err(_) => self.reply(550, "File not found"),
        }
    }

    // ---------- 杂项 / TLS ----------

    fn cmd_opts(&mut self, arg: &str) {
        if arg.to_ascii_uppercase().starts_with("UTF8") {
            self.reply(200, "UTF8 mode set");
        } else {
            self.reply(501, "Option not supported");
        }
    }

    fn cmd_auth(&mut self, arg: &str) {
        if arg.trim().to_ascii_uppercase() != "TLS" {
            self.reply(504, "Only AUTH TLS supported");
            return;
        }
        if matches!(self.ctrl, Stream::Tls(_)) {
            self.reply(503, "Already using TLS");
            return;
        }
        if tls_config().is_none() {
            self.reply(431, "TLS unavailable");
            return;
        }
        // 先在明文上应答 234，随后在同一套接字上由服务端发起 TLS 握手（RFC 4217）。
        self.reply(234, "AUTH TLS successful");
        let old = std::mem::replace(&mut self.ctrl, Stream::Closed);
        let raw = match old {
            Stream::Plain(s) => s,
            other => {
                self.ctrl = other;
                return;
            }
        };
        match upgrade_tls(raw) {
            Some(tls) => self.ctrl = tls,
            None => {
                if self.debug {
                    nebula_engine::log_plugin("opui-server", "FTP TLS 握手失败");
                }
                return;
            }
        }
        if self.debug {
            nebula_engine::log_plugin("opui-server", "FTP 控制连接已升级为 TLS");
        }
    }

    /// `PROT P` 表示数据连接走 TLS；`PROT C` 表示明文。
    fn cmd_prot(&mut self, arg: &str) {
        if !matches!(self.ctrl, Stream::Tls(_)) {
            self.reply(503, "TLS required for PROT");
            return;
        }
        match arg.trim().to_ascii_uppercase().as_str() {
            "P" => {
                self.proto_private = true;
                self.reply(200, "PROT P set");
            }
            "C" => {
                self.proto_private = false;
                self.reply(200, "PROT C set");
            }
            _ => self.reply(504, "PROT not supported"),
        }
    }
}

// ===================== 辅助函数 =====================

/// 在超时内非阻塞 Accept 一个数据连接。
fn accept_timeout(listener: &TcpListener, timeout: Duration) -> std::io::Result<TcpStream> {
    let _ = listener.set_nonblocking(true);
    let start = Instant::now();
    loop {
        match listener.accept() {
            Ok((conn, _)) => {
                let _ = conn.set_nonblocking(false);
                return Ok(conn);
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                if start.elapsed() >= timeout {
                    return Err(std::io::Error::new(ErrorKind::TimedOut, "data timeout"));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
}

/// 格式化类 Unix `ls -l` 列表行。
fn format_list_line(md: &fs::Metadata, name: &str) -> String {
    let perm = if md.is_dir() {
        "drwxr-xr-x"
    } else {
        "-rw-r--r--"
    };
    let secs = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (mon, day, year) = match Local.timestamp_opt(secs, 0).single() {
        Some(dt) => (dt.format("%b").to_string(), dt.day(), dt.year()),
        None => ("Jan".to_string(), 1, 1970),
    };
    format!(
        "{} 1 ftp ftp {:>8} {} {:02} {} {}",
        perm,
        md.len(),
        mon,
        day,
        year,
        name
    )
}

/// 获取首选局域网 IPv4 地址（无则回退 127.0.0.1）。
fn lan_ip() -> String {
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let ip = addr.ip().to_string();
                if ip.contains('.') && ip != "0.0.0.0" {
                    return ip;
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

// ===================== config.yaml（[FTP] 段）读写 =====================

pub(crate) fn config_path() -> PathBuf {
    app_dir().join("private").join("system").join("config.yaml")
}

fn parse_scalar(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

/// 解析扁平 YAML：顶层为「节 → 键 → 值」（与本仓库其它模块语义一致）。
fn parse_config_yaml(text: &str) -> Value {
    let mut root: Map<String, Value> = Map::new();
    let mut cur_sec: Option<String> = None;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            if let Some(colon) = trimmed.find(':') {
                let sec = trimmed[..colon].trim().to_string();
                cur_sec = Some(sec.clone());
                root.entry(sec).or_insert_with(|| Value::Object(Map::new()));
            }
            continue;
        }
        if let Some(sec) = &cur_sec {
            if let Some(colon) = trimmed.find(':') {
                let k = trimmed[..colon].trim().to_string();
                let v = parse_scalar(&trimmed[colon + 1..]);
                if let Some(Value::Object(m)) = root.get_mut(sec) {
                    m.insert(k, Value::String(v));
                }
            }
        }
    }
    Value::Object(root)
}

fn scalar_text(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let first_special = s
        .chars()
        .next()
        .map(|c| {
            matches!(
                c,
                '[' | '{' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`' | '-'
            )
        })
        .unwrap_or(false);
    let needs = s.is_empty()
        || s.trim() != s
        || s.contains(':')
        || s.contains('#')
        || first_special
        || matches!(s.as_str(), "true" | "false" | "null" | "~");
    if needs {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

fn dump_config_yaml(root: &Value) -> String {
    let mut out = String::new();
    if let Value::Object(secs) = root {
        for (sec, v) in secs {
            out.push_str(&format!("{}:\n", sec));
            if let Value::Object(m) = v {
                for (k, val) in m {
                    out.push_str(&format!("  {}: {}\n", k, scalar_text(val)));
                }
            }
        }
    }
    out
}

pub(crate) fn load_root() -> Value {
    match fs::read_to_string(config_path()) {
        Ok(t) => parse_config_yaml(&t),
        Err(_) => Value::Object(Map::new()),
    }
}

pub(crate) fn save_root(root: &Value) -> Result<(), String> {
    let p = config_path();
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(&p, dump_config_yaml(root)).map_err(|e| e.to_string())
}

fn sec_map<'a>(root: &'a Value, sec: &str) -> Option<&'a Map<String, Value>> {
    root.get(sec).and_then(|v| v.as_object())
}

pub(crate) fn cfg_str(root: &Value, sec: &str, key: &str) -> String {
    sec_map(root, sec)
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub(crate) fn cfg_bool(root: &Value, sec: &str, key: &str, def: bool) -> bool {
    match sec_map(root, sec)
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
    {
        Some(v) => match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "yes" => true,
            "0" | "false" | "f" | "no" => false,
            _ => def,
        },
        None => def,
    }
}

pub(crate) fn cfg_int(root: &Value, sec: &str, key: &str, def: i64) -> i64 {
    sec_map(root, sec)
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(def)
}

pub(crate) fn cfg_set(root: &mut Value, sec: &str, key: &str, value: &str) {
    if !root.is_object() {
        *root = Value::Object(Map::new());
    }
    let obj = root.as_object_mut().unwrap();
    let entry = obj
        .entry(sec.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry
        .as_object_mut()
        .unwrap()
        .insert(key.to_string(), Value::String(value.to_string()));
}

/// 读取 `[FTP]` 段配置。
fn load_ftp_config() -> FtpConfig {
    let root = load_root();
    FtpConfig {
        open: cfg_bool(&root, "FTP", "启用", false),
        port: clamp_port(cfg_int(&root, "FTP", "端口", DEFAULT_PORT)),
        username: cfg_str(&root, "FTP", "用户名"),
        password: cfg_str(&root, "FTP", "密码"),
        debug: cfg_bool(&root, "FTP", "调试", false),
        tls: cfg_bool(&root, "FTP", "TLS", false),
        pasv_start: clamp_port(cfg_int(&root, "FTP", "PASV端口起始", DEFAULT_PASV_START)),
        pasv_end: clamp_port(cfg_int(&root, "FTP", "PASV端口结束", DEFAULT_PASV_END)),
    }
}

fn clamp_port(v: i64) -> u16 {
    v.clamp(1, 65535) as u16
}

/// 写入 `[FTP]` 段配置。
fn write_ftp_config(cfg: &FtpConfig) -> Result<(), String> {
    let mut root = load_root();
    cfg_set(&mut root, "FTP", "启用", bool_str(cfg.open));
    cfg_set(&mut root, "FTP", "端口", &cfg.port.to_string());
    cfg_set(&mut root, "FTP", "用户名", &cfg.username);
    cfg_set(&mut root, "FTP", "密码", &cfg.password);
    cfg_set(&mut root, "FTP", "调试", bool_str(cfg.debug));
    cfg_set(&mut root, "FTP", "TLS", bool_str(cfg.tls));
    cfg_set(
        &mut root,
        "FTP",
        "PASV端口起始",
        &cfg.pasv_start.to_string(),
    );
    cfg_set(&mut root, "FTP", "PASV端口结束", &cfg.pasv_end.to_string());
    save_root(&root)
}

pub(crate) fn bool_str(v: bool) -> &'static str {
    if v {
        "true"
    } else {
        "false"
    }
}

// ===================== 测试 =====================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    fn test_cfg() -> FtpConfig {
        FtpConfig {
            open: true,
            port: 0,
            username: String::new(),
            password: String::new(),
            debug: false,
            tls: false,
            pasv_start: 0,
            pasv_end: 0,
        }
    }

    /// 明文控制连接冒烟测试：应答 greeting / USER / PWD / QUIT（保护「单流」重构不回归）。
    #[test]
    fn plain_control_session() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((conn, _)) = listener.accept() {
                let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = conn.set_write_timeout(Some(Duration::from_secs(5)));
                if let Ok(mut s) = Session::new(conn, test_cfg()) {
                    s.run();
                }
            }
        });
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut rd = BufReader::new(c.try_clone().unwrap());
        let mut read = |rd: &mut BufReader<std::net::TcpStream>| {
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            line
        };
        assert!(read(&mut rd).starts_with("220"), "greeting 异常");
        c.write_all(b"USER anonymous\r\n").unwrap();
        assert!(read(&mut rd).starts_with("230"), "USER 应答异常");
        c.write_all(b"PWD\r\n").unwrap();
        assert!(read(&mut rd).starts_with("257"), "PWD 应答异常");
        c.write_all(b"QUIT\r\n").unwrap();
        assert!(read(&mut rd).starts_with("221"), "QUIT 应答异常");
    }

    /// 测试用「信任任意证书」校验器（仅用于本地自签名证书握手验证）。
    #[derive(Debug)]
    struct NoVerify;

    impl rustls::client::danger::ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &rustls::pki_types::CertificateDer<'_>,
            _intermediates: &[rustls::pki_types::CertificateDer<'_>],
            _server_name: &rustls::pki_types::ServerName<'_>,
            _ocsp: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &rustls::pki_types::CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &rustls::pki_types::CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    /// 从 TLS 流按字节读取一行（测试用）。
    fn tls_read_line(s: &mut rustls::StreamOwned<rustls::ClientConnection, TcpStream>) -> String {
        let mut out: Vec<u8> = Vec::new();
        let mut b = [0u8; 1];
        loop {
            match s.read(&mut b) {
                Ok(0) => break,
                Ok(_) => {
                    out.push(b[0]);
                    if b[0] == b'\n' {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&out).trim_end().to_string()
    }

    /// `AUTH TLS` 后在同一套接字完成握手，并在 TLS 上继续执行 USER/PWD。
    #[test]
    fn ftps_auth_tls_handshake() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((conn, _)) = listener.accept() {
                let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = conn.set_write_timeout(Some(Duration::from_secs(10)));
                if let Ok(mut s) = Session::new(conn, test_cfg()) {
                    s.run();
                }
            }
        });

        let c = std::net::TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut rd = BufReader::new(c.try_clone().unwrap());
        let mut line = String::new();
        rd.read_line(&mut line).unwrap();
        assert!(line.starts_with("220"), "greeting 异常: {line:?}");

        let mut ctrl = c;
        ctrl.write_all(b"AUTH TLS\r\n").unwrap();
        line.clear();
        rd.read_line(&mut line).unwrap();
        assert!(line.starts_with("234"), "AUTH TLS 应答异常: {line:?}");
        drop(rd); // 释放克隆句柄，避免与 TLS 流争用同一套接字

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify))
            .with_no_client_auth();
        let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let conn = rustls::ClientConnection::new(Arc::new(client_cfg), server_name).unwrap();
        let mut tls = rustls::StreamOwned::new(conn, ctrl);
        tls.flush().unwrap();

        tls.write_all(b"USER anonymous\r\n").unwrap();
        tls.flush().unwrap();
        assert!(
            tls_read_line(&mut tls).starts_with("230"),
            "TLS 上 USER 应答异常"
        );
        tls.write_all(b"PWD\r\n").unwrap();
        tls.flush().unwrap();
        assert!(
            tls_read_line(&mut tls).starts_with("257"),
            "TLS 上 PWD 应答异常"
        );
        tls.write_all(b"QUIT\r\n").unwrap();
        tls.flush().unwrap();
    }
}
