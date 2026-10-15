//! 内网穿透：`设置Ngrok` 与 `服务器.设置BeerFrp`。
//!
//! 说明：
//!   - 这里改为**调用外部 ngrok
//!     可执行程序**（Windows `ngrok.exe`，支持 PATH 查找，可用 `NEBULA_NGROK_BIN` 覆盖路径），
//!     从 stdout/stderr 解析 `https://…` 公网地址并返回；停止时 kill 记录的子进程。
//!   - BeerWebFrp 是自研 WebSocket 隧道协议（`<serverAddr>/api/ws` 握手 + HTTP/WS 代理）。
//!     本插件以 `tungstenite` 客户端 + `ureq` 本地转发完整移植该协议：
//!     握手（`token` / `anonymous` → `link`）/ 断线重连 / 心跳 / HTTP 反向代理（>1MB 分块流式）/
//!     WS 双向代理（`ws` / `ws_frame` / `ws_close`），无外部可执行依赖。
//!   - 两者都把配置写入 `private/system/config.yaml` 对应段（键名与面板 API 保持一致）。
//!
//! 归属：这两个函数属面板/穿透特性，由本插件注册 —— `设置Ngrok` 为全局词库函数，
//! `设置BeerFrp` 经引擎 `register_object_method` 注入到服务器对象。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use nebula_engine::inputs::DicInputs;
use nebula_engine::runner::dic_run_event;
use nebula_engine::value::Value;
use nebula_engine::{EngineError, NebulaDic, Result};

// ===================== 对外入口 =====================

/// `设置Ngrok [开关] [密钥] [域名] [服务器地址]`（最多 4 个参数）。
///
/// 默认开关 `true`、其余为空。写入 `[Ngrok]` 段（启用/密钥/访问链接/服务器）后立即生效：
/// 开启则（先停旧隧道再）启动外部 ngrok 并返回公网地址；关闭则停止隧道。
pub fn set_ngrok(d: &mut DicInputs) -> Result<Value> {
    let open = if d.len() >= 1 { d.bool(1) } else { true };
    let token = d.inputs.string_default(2, "");
    let domain = d.inputs.string_default(3, "");
    let server_addr = d.inputs.string_default(4, "");

    save_ngrok_cfg(open, &token, &domain, &server_addr)
        .map_err(|e| EngineError::new(format!("设置Ngrok：保存系统配置失败：{}", e)))?;

    if open {
        let local = ngrok_local(&server_addr);
        let url = start_ngrok(&local, &token, &domain)
            .map_err(|e| EngineError::new(format!("设置Ngrok：{}", e)))?;
        Ok(Value::Str(url))
    } else {
        stop_ngrok();
        Ok(Value::Str(String::new()))
    }
}

/// `服务器.设置BeerFrp [开关] [调试] [令牌] [服务器地址]`
/// （服务器对象方法，最多 4 个参数）。
///
/// 默认开关 `true`、调试 `false`、令牌空、服务器地址 `wss://frp.cjxpj.com`。
/// 写入 `[BeerFrp]` 段（frp_open/frp_server_addr/frp_token/frp_debug）后立即生效：
/// 开启且地址非空时启动 BeerWebFrp 隧道；否则停止本服务器的隧道。
///
/// `local_addr` 为该服务器的监听地址。
pub fn set_beer_frp(d: &mut DicInputs, local_addr: &str) -> Result<Value> {
    let open = if d.len() >= 1 { d.bool(1) } else { true };
    let debug = if d.len() >= 2 { d.bool(2) } else { false };
    let token = d.inputs.string_default(3, "");
    let server = d.inputs.string_default(4, "wss://frp.cjxpj.com");

    save_beer_frp_cfg(open, debug, &token, &server)
        .map_err(|e| EngineError::new(format!("服务器.设置BeerFrp：保存系统配置失败：{}", e)))?;

    // 地址为空时即便开启也跳过启动（仅停止旧隧道）。
    apply_frp_config(local_addr, open, &server, &token, debug)
        .map_err(|e| EngineError::new(format!("服务器.设置BeerFrp：{}", e)))?;
    Ok(Value::Str(String::new()))
}

// ===================== 配置（config.yaml）读写 =====================
//
// 与 opui-server/net.rs 保持一致：按行定位节 + 替换/追加键行，就地更新，保留文件中其它节/键与注释。

const CONFIG_PATH: &str = "private/system/config.yaml";

fn config_file() -> PathBuf {
    app_dir().join(CONFIG_PATH)
}

fn app_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_APP_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn yaml_value(v: &str) -> String {
    let needs = v.is_empty()
        || v.trim() != v
        || v.contains(": ")
        || v.starts_with('#')
        || v.contains(" #")
        || v.starts_with('"')
        || v.starts_with('\'')
        || v.starts_with('[')
        || v.starts_with('{')
        || v.starts_with('-')
        || v.starts_with('@');
    if needs {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

/// 写入指定节的键值（就地更新，保留文件其它内容）。
fn cfg_set(section: &str, key: &str, value: &str) -> std::result::Result<(), String> {
    let path = config_file();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let sec_header = format!("{}:", section);
    let kv_line = format!("  {}: {}", key, yaml_value(value));

    let sec_start = lines.iter().position(|l| l.trim_end() == sec_header);
    match sec_start {
        Some(start) => {
            // 节体结束：下一个缩进为 0 的非空行
            let mut sec_end = lines.len();
            for idx in (start + 1)..lines.len() {
                let l = &lines[idx];
                if l.trim().is_empty() {
                    continue;
                }
                if l.len() - l.trim_start().len() == 0 {
                    sec_end = idx;
                    break;
                }
            }
            let mut found = false;
            for idx in (start + 1)..sec_end {
                let t = lines[idx].trim_start();
                if let Some(colon) = t.find(':') {
                    if t[..colon].trim() == key {
                        lines[idx] = kv_line.clone();
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                lines.insert(sec_end, kv_line);
            }
        }
        None => {
            while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(sec_header);
            lines.push(kv_line);
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, out).map_err(|e| e.to_string())
}

/// 写入 `[Ngrok]` 段：启用/密钥/访问链接/服务器（键名与面板 `get_ngrok`/`save_ngrok` 一致）。
fn save_ngrok_cfg(
    open: bool,
    token: &str,
    domain: &str,
    server_addr: &str,
) -> std::result::Result<(), String> {
    cfg_set("Ngrok", "启用", if open { "true" } else { "false" })?;
    cfg_set("Ngrok", "密钥", token)?;
    cfg_set("Ngrok", "访问链接", domain)?;
    cfg_set("Ngrok", "服务器", server_addr)?;
    Ok(())
}

/// 写入 `[BeerFrp]` 段：键名 frp_open/frp_server_addr/frp_token/frp_debug。
fn save_beer_frp_cfg(
    open: bool,
    debug: bool,
    token: &str,
    server_addr: &str,
) -> std::result::Result<(), String> {
    cfg_set("BeerFrp", "frp_open", if open { "true" } else { "false" })?;
    cfg_set("BeerFrp", "frp_server_addr", server_addr)?;
    cfg_set("BeerFrp", "frp_token", token)?;
    cfg_set("BeerFrp", "frp_debug", if debug { "true" } else { "false" })?;
    Ok(())
}

// ===================== Ngrok =====================

static NGROK_CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

fn ngrok_child() -> &'static Mutex<Option<Child>> {
    NGROK_CHILD.get_or_init(|| Mutex::new(None))
}

/// ngrok 可执行文件：`NEBULA_NGROK_BIN` 优先，否则 `ngrok`（Windows 经 PATH/PATHEXT 解析为 `ngrok.exe`）。
fn ngrok_bin() -> String {
    std::env::var("NEBULA_NGROK_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ngrok".to_string())
}

/// 停止 Ngrok 隧道（kill 记录的子进程并回收）。
pub fn stop_ngrok() {
    if let Ok(mut guard) = ngrok_child().lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 从一行输出中提取 URL（优先 https）。
fn extract_url(line: &str) -> Option<String> {
    for prefix in ["https://", "http://"] {
        if let Some(pos) = line.find(prefix) {
            let rest = &line[pos..];
            let end = rest
                .find(|c: char| {
                    c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '}' || c == '\\'
                })
                .unwrap_or(rest.len());
            let u = &rest[..end];
            if u.len() > prefix.len() {
                return Some(u.to_string());
            }
        }
    }
    None
}

/// 转发到本地的目标地址（指定服务器优先，否则核心服务器）。
fn ngrok_local(server_addr: &str) -> String {
    let a = server_addr.trim();
    if !a.is_empty() {
        return loopback_addr(a);
    }
    if let Some(s) = nebula_engine::httpd::core_server() {
        let addr = s.addr();
        if !addr.trim().is_empty() {
            return loopback_addr(&addr);
        }
    }
    "127.0.0.1:8080".to_string()
}

/// 将监听地址归一化为可回连的回环地址（0.0.0.0 / [::] / 空主机 → 127.0.0.1）。
fn loopback_addr(addr: &str) -> String {
    let addr = addr.trim();
    match addr.rsplit_once(':') {
        Some((h, p)) => {
            let host = if h.is_empty() || h == "0.0.0.0" || h == "::" || h == "[::]" {
                "127.0.0.1"
            } else {
                h
            };
            if p.is_empty() {
                addr.to_string()
            } else {
                format!("{}:{}", host, p)
            }
        }
        None => addr.to_string(),
    }
}

/// 调用外部 ngrok 开启 HTTP 隧道，解析 stdout/stderr 中的公网地址并返回。
///
/// `local` 为本地转发目标（host:port）。找不到可执行文件时返回明确错误（不 panic）。
fn start_ngrok(local: &str, token: &str, domain: &str) -> std::result::Result<String, String> {
    stop_ngrok();

    let mut args: Vec<String> = vec![
        "http".to_string(),
        local.to_string(),
        "--log".to_string(),
        "stdout".to_string(),
        "--log-format".to_string(),
        "json".to_string(),
    ];
    if !domain.trim().is_empty() {
        args.push(format!("--domain={}", domain.trim()));
    }
    if !token.trim().is_empty() {
        args.push(format!("--authtoken={}", token.trim()));
    }

    // TODO(port): 此处用外部 ngrok 进程实现隧道（尽力等价于内建 SDK）。
    // 未安装/不在 PATH 且未设置 NEBULA_NGROK_BIN 时，直接返回明确错误。
    let bin = ngrok_bin();
    let mut child = Command::new(&bin)
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "未找到 ngrok 可执行文件（`{}`，可用环境变量 NEBULA_NGROK_BIN 指定路径）：{}",
                bin, e
            )
        })?;

    let (tx, rx) = mpsc::channel::<String>();
    if let Some(out) = child.stdout.take() {
        pipe_lines(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pipe_lines(err, tx.clone());
    }
    drop(tx);

    let mut url = String::new();
    let mut fallback: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(line) => {
                let lower = line.to_lowercase();
                if lower.contains("\"url\"") || lower.contains("forwarding") || lower.contains("started")
                {
                    if let Some(u) = extract_url(&line) {
                        url = u;
                        break;
                    }
                }
                if fallback.is_none() {
                    fallback = extract_url(&line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if url.is_empty() {
        if let Some(f) = fallback {
            url = f;
        }
    }

    if url.is_empty() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("ngrok 启动后未能解析到公网地址（输出格式不兼容或需登录认证）".to_string());
    }

    if let Ok(mut guard) = ngrok_child().lock() {
        *guard = Some(child);
    }
    Ok(url)
}

/// 逐行转发子进程输出到通道（供 URL 解析）。
fn pipe_lines<R: std::io::Read + Send + 'static>(r: R, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let reader = BufReader::new(r);
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
}

// ===================== BeerFrp（BeerWebFrp 隧道客户端）=====================
//
// 本机作为客户端连接 BeerWebFrp 服务端（`<serverAddr>/api/ws`），
// 握手（`{"token":…}` / `{"anonymous":true}` → `{"link":…}`）后按 `http` / `ws` /
// `ws_frame` / `ws_close` 消息把外部请求反向代理到本地服务器，断线自动重连；
// 响应体 >1MB 时以 `http_response_start` + `http_chunk` 分块流式回传。
//
// 并发模型：连接由 `Arc<Mutex<WebSocket>>` 承载（tungstenite 0.24 无 `split`），底层套接字设
// 短读超时以周期检查停止标志；每个入站请求起独立线程处理。

/// 分块流式响应阈值（>1MB 走 start + chunk）。
const FRP_CHUNK_THRESHOLD: usize = 1 << 20;
/// 分块大小（64KB）。
const FRP_CHUNK_SIZE: usize = 64 << 10;
/// 底层套接字读超时（毫秒）：周期检查停止标志，避免阻塞读无法中断。
const FRP_READ_TIMEOUT_MS: u64 = 100;
/// 断线重连等待。
const FRP_RECONNECT_WAIT: Duration = Duration::from_secs(5);
/// 心跳间隔。
const FRP_PING_INTERVAL: Duration = Duration::from_secs(50);
/// 握手读超时（较长；握手完成后切到短读超时）。
const FRP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// 本地请求超时（需小于服务端代理超时 90s）。
const FRP_LOCAL_TIMEOUT: Duration = Duration::from_secs(85);
/// 响应头过滤（剔除局域网/后端敏感信息）。
const FRP_STRIP_HEADERS: [&str; 10] = [
    "server",
    "x-powered-by",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "x-forwarded-port",
    "x-real-ip",
    "x-real-port",
    "x-runtime",
    "via",
];

/// 一条 BeerWebFrp 隧道连接的运行状态（按服务器监听地址登记）。
struct FrpRuntime {
    stop: Arc<AtomicBool>,
    /// 当前连接的底层套接字克隆；stop 时 shutdown 以中断阻塞读。
    sock: Mutex<Option<TcpStream>>,
}

/// 共享的 WebSocket 句柄（服务端连接 / 本地 WS 代理流）。
type FrpWs = Arc<Mutex<WebSocket<MaybeTlsStream<TcpStream>>>>;

/// 一条本地 WS 代理流。
struct FrpWsStream {
    conn: FrpWs,
    sock: TcpStream,
    /// 所属连接（每次会话唯一），用于断连时只清理本连接的流。
    conn_id: u64,
}

static FRP_RUNTIMES: OnceLock<Mutex<HashMap<String, Arc<FrpRuntime>>>> = OnceLock::new();
static FRP_WS_STREAMS: OnceLock<Mutex<HashMap<String, Arc<FrpWsStream>>>> = OnceLock::new();
/// 会话序号（每条新连接分配一个，用于隔离本地 WS 流的所有权）。
static FRP_CONN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn frp_runtimes() -> &'static Mutex<HashMap<String, Arc<FrpRuntime>>> {
    FRP_RUNTIMES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn frp_ws_streams() -> &'static Mutex<HashMap<String, Arc<FrpWsStream>>> {
    FRP_WS_STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 加锁 WebSocket（忽略中毒，避免处理线程 panic 拖垮整条隧道）。
fn lock_ws(ws: &FrpWs) -> std::sync::MutexGuard<'_, WebSocket<MaybeTlsStream<TcpStream>>> {
    ws.lock().unwrap_or_else(|e| e.into_inner())
}

/// 取底层 TCP 套接字的克隆（用于设超时 / 中断阻塞读）。
fn capture_socket(ws: &WebSocket<MaybeTlsStream<TcpStream>>) -> Option<TcpStream> {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s.try_clone().ok(),
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        MaybeTlsStream::NativeTls(s) => s.get_ref().try_clone().ok(),
        #[cfg(any(target_os = "linux", target_os = "android"))]
        MaybeTlsStream::Rustls(s) => s.get_ref().try_clone().ok(),
        _ => None,
    }
}

/// 按配置启停某服务器的 BeerWebFrp 隧道：
/// 开启且服务器地址非空则启动/重启，否则停止。
pub(crate) fn apply_frp_config(
    addr: &str,
    open: bool,
    server: &str,
    token: &str,
    debug: bool,
) -> std::result::Result<(), String> {
    if open && !server.trim().is_empty() {
        start_frp(addr, server, token, debug)
    } else {
        stop_server_frp(addr);
        Ok(())
    }
}

/// 向引擎注册 FRP 应用钩子（由插件 `init` 调用）。
/// 面板保存/关闭（`save_func_server` / `close_func_server`）经 `httpd::apply_frp` 触发隧道启停。
pub fn register_frp_hook() {
    nebula_engine::httpd::set_frp_apply_hook(Arc::new(
        |addr: &str, open: bool, server: &str, token: &str, debug: bool| {
            let _ = apply_frp_config(addr, open, server, token, debug);
        },
    ));
}

/// 启动/重启某服务器的 BeerWebFrp 隧道。
fn start_frp(
    local_addr: &str,
    server: &str,
    token: &str,
    debug: bool,
) -> std::result::Result<(), String> {
    stop_server_frp(local_addr);

    let addr = server.trim().to_string();
    if addr.is_empty() {
        return Ok(());
    }
    let (host, port) = local_host_port(local_addr);
    if port == 0 {
        return Err(format!("本地监听地址无效（{}）", local_addr));
    }
    let local = format!("{}:{}", host, port);

    let rt = Arc::new(FrpRuntime {
        stop: Arc::new(AtomicBool::new(false)),
        sock: Mutex::new(None),
    });
    frp_runtimes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(local_addr.to_string(), rt.clone());

    let token = token.trim().to_string();
    std::thread::spawn(move || run_frp_conn(rt, addr, token, local, debug));
    Ok(())
}

/// 停止单个服务器的 BeerWebFrp 隧道。
pub fn stop_server_frp(server_addr: &str) {
    let rt = frp_runtimes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(server_addr);
    if let Some(rt) = rt {
        // 置停止标志并中断底层套接字：会话线程退出时会自行清理其登记的本地 WS 流。
        rt.stop.store(true, Ordering::SeqCst);
        let guard = rt.sock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = guard.as_ref() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

/// 停止全部隧道（插件关闭时调用）。
pub fn stop_all_frp() {
    let keys: Vec<String> = frp_runtimes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    for k in keys {
        stop_server_frp(&k);
    }
}

/// 连接生命周期：断线自动重连。
fn run_frp_conn(
    rt: Arc<FrpRuntime>,
    server: String,
    token: String,
    local_addr: String,
    debug: bool,
) {
    while !rt.stop.load(Ordering::SeqCst) {
        if let Err(e) = frp_session(&rt, &server, &token, &local_addr, debug) {
            if debug {
                nebula_engine::log_plugin("opui", &format!("FRP 连接结束: {}", e));
            }
        }
        if rt.stop.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(FRP_RECONNECT_WAIT);
    }
}

/// 单次连接：握手 → 打印链接 → 启动心跳 → 读取并分派代理消息。
fn frp_session(
    rt: &Arc<FrpRuntime>,
    server: &str,
    token: &str,
    local_addr: &str,
    debug: bool,
) -> std::result::Result<(), String> {
    let conn_id = FRP_CONN_SEQ.fetch_add(1, Ordering::Relaxed);
    let url = format!("{}/api/ws", server.trim_end_matches('/'));
    let (mut ws, _resp) =
        tungstenite::connect(url.as_str()).map_err(|e| format!("连接失败: {}", e))?;

    // 先登记底层套接字（stop 可随时中断阻塞读）；握手阶段用较长读超时。
    let sock = capture_socket(&ws).ok_or_else(|| "无法获取底层套接字".to_string())?;
    let _ = sock.set_read_timeout(Some(FRP_HANDSHAKE_TIMEOUT));
    let _ = sock.set_write_timeout(Some(FRP_LOCAL_TIMEOUT));
    {
        let mut g = rt.sock.lock().unwrap_or_else(|e| e.into_inner());
        *g = sock.try_clone().ok();
    }

    // 握手：空令牌走匿名连接。
    let handshake = if token.is_empty() {
        serde_json::json!({ "anonymous": true })
    } else {
        serde_json::json!({ "token": token })
    };
    ws.send(Message::text(handshake.to_string()))
        .map_err(|e| format!("握手发送失败: {}", e))?;
    let hs_msg = ws.read().map_err(|e| format!("握手响应读取失败: {}", e))?;
    let hs_text = match hs_msg {
        Message::Text(s) => s,
        _ => String::new(),
    };
    let hs: serde_json::Value = serde_json::from_str(&hs_text).unwrap_or(serde_json::Value::Null);
    if let Some(err) = hs
        .get("error")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return Err(format!("握手失败: {}", err));
    }
    let link = hs.get("link").and_then(|v| v.as_str()).unwrap_or("");
    if debug {
        nebula_engine::log_plugin("opui", &format!("FRP 握手成功 link={}", link));
    }
    print_frp_link(link);

    // 握手完成后再切到短读超时（用于周期检查停止标志，避免阻塞读无法中断）。
    let _ = sock.set_read_timeout(Some(Duration::from_millis(FRP_READ_TIMEOUT_MS)));
    drop(sock);

    let ws: FrpWs = Arc::new(Mutex::new(ws));

    // 心跳：每 50s 发一次 Ping。
    let ping_stop = Arc::new(AtomicBool::new(false));
    {
        let ws = ws.clone();
        let ping_stop = ping_stop.clone();
        std::thread::spawn(move || {
            while !ping_stop.load(Ordering::SeqCst) {
                std::thread::sleep(FRP_PING_INTERVAL);
                if ping_stop.load(Ordering::SeqCst) {
                    break;
                }
                let _ = lock_ws(&ws).send(Message::Ping(Vec::new()));
            }
        });
    }

    // 读取循环。
    loop {
        if rt.stop.load(Ordering::SeqCst) {
            break;
        }
        let read = lock_ws(&ws).read();
        let msg = match read {
            Ok(m) => m,
            Err(tungstenite::Error::Io(ref e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(_) => break,
        };
        match msg {
            Message::Text(text) => {
                // 驱动 tungstenite 排队的自动 pong。
                let _ = lock_ws(&ws).flush();
                dispatch_frp_message(&ws, conn_id, local_addr, &text, debug);
            }
            Message::Ping(_) | Message::Pong(_) => {
                let _ = lock_ws(&ws).flush();
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    ping_stop.store(true, Ordering::SeqCst);
    {
        let mut g = rt.sock.lock().unwrap_or_else(|e| e.into_inner());
        *g = None;
    }
    close_frp_ws_streams(conn_id);
    Err("连接断开".to_string())
}

/// 分派一条服务端消息。
fn dispatch_frp_message(ws: &FrpWs, conn_id: u64, local_addr: &str, text: &str, debug: bool) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return,
    };
    let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
    if id.is_empty() {
        return;
    }
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "ws" => {
            if debug {
                nebula_engine::log_plugin("opui", &format!("FRP WS代理请求 (id={})", id));
            }
            let ws = ws.clone();
            let local = local_addr.to_string();
            std::thread::spawn(move || handle_frp_ws_proxy(&ws, conn_id, &local, &v, debug));
        }
        "ws_frame" => {
            let v = v.clone();
            std::thread::spawn(move || handle_frp_ws_frame(&v, debug));
        }
        "ws_close" => {
            let v = v.clone();
            std::thread::spawn(move || handle_frp_ws_close(&v));
        }
        _ => {
            if debug {
                nebula_engine::log_plugin("opui", &format!("FRP HTTP代理请求 (id={})", id));
            }
            let ws = ws.clone();
            let local = local_addr.to_string();
            std::thread::spawn(move || handle_frp_http_proxy(&ws, &local, &v, debug));
        }
    }
}

/// 本地监听地址 → 可回连的 (host, port)（回环化）。
fn local_host_port(addr: &str) -> (String, u16) {
    let addr = addr.trim();
    let (host, port) = match addr.rsplit_once(':') {
        Some((h, p)) => (h.trim().to_string(), p.trim().parse::<u16>().unwrap_or(0)),
        None => (addr.to_string(), 0),
    };
    let host = if host.is_empty() || host == "0.0.0.0" || host == "::" || host == "[::]" {
        "127.0.0.1".to_string()
    } else {
        host
    };
    (host, port)
}

/// 把一条 HTTP 代理请求转发到本地服务器并回传响应。
fn handle_frp_http_proxy(ws: &FrpWs, local_addr: &str, msg: &serde_json::Value, debug: bool) {
    let id = msg.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let method = msg
        .get("method")
        .and_then(|x| x.as_str())
        .unwrap_or("GET")
        .to_string();
    let path = msg
        .get("path")
        .and_then(|x| x.as_str())
        .unwrap_or("/")
        .to_string();
    let body = decode_body(msg);

    if local_addr.is_empty() {
        send_frp_http_response(ws, &id, 502, &HashMap::new(), b"backend server not available");
        return;
    }

    let url = format!("http://{}{}", local_addr, path);
    let agent = ureq::builder()
        .timeout(FRP_LOCAL_TIMEOUT)
        .redirects(0)
        .build();
    let mut req = agent.request(&method, &url);
    if let Some(headers) = msg.get("headers").and_then(|x| x.as_object()) {
        for (k, val) in headers {
            if let Some(s) = val.as_str() {
                req = req.set(k, s);
            }
        }
    }
    let result = if body.is_empty() {
        req.call()
    } else {
        req.send_bytes(&body)
    };

    let (status, headers, resp_body) = match result {
        Ok(resp) => collect_ureq_response(resp),
        Err(ureq::Error::Status(code, resp)) => {
            let (_, h, b) = collect_ureq_response(resp);
            (code, h, b)
        }
        Err(e) => {
            if debug {
                nebula_engine::log_plugin("opui", &format!("FRP 本地请求失败 (id={}): {}", id, e));
            }
            (
                502,
                HashMap::new(),
                format!("proxy request error: {}", e).into_bytes(),
            )
        }
    };

    if resp_body.len() <= FRP_CHUNK_THRESHOLD {
        send_frp_http_response(ws, &id, status, &headers, &resp_body);
        return;
    }

    // 大响应（>1MB）：分块流式传输。
    frp_send_json(
        ws,
        &serde_json::json!({
            "type": "http_response_start",
            "id": id,
            "status_code": status,
            "headers": headers,
        }),
    );
    let total = resp_body.len();
    let mut offset = 0usize;
    while offset < total {
        let end = (offset + FRP_CHUNK_SIZE).min(total);
        frp_send_json(
            ws,
            &serde_json::json!({
                "type": "http_chunk",
                "id": id,
                "chunk": B64.encode(&resp_body[offset..end]),
                "final": end == total,
            }),
        );
        offset = end;
    }
}

/// 收集 ureq 响应为 (状态码, 过滤后的响应头, 响应体)。
fn collect_ureq_response(resp: ureq::Response) -> (u16, HashMap<String, String>, Vec<u8>) {
    let status = resp.status();
    let mut headers = HashMap::new();
    for name in resp.headers_names() {
        if FRP_STRIP_HEADERS
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let vals = resp.all(&name);
        if !vals.is_empty() {
            headers.insert(name, vals.join(", "));
        }
    }
    let mut body = Vec::new();
    let mut reader = resp.into_reader();
    let _ = reader.read_to_end(&mut body);
    (status, headers, body)
}

/// 回传单条 HTTP 响应（body 为空则省略）。
fn send_frp_http_response(
    ws: &FrpWs,
    id: &str,
    status: u16,
    headers: &HashMap<String, String>,
    body: &[u8],
) {
    let mut obj = serde_json::Map::new();
    obj.insert("id".to_string(), serde_json::json!(id));
    obj.insert("status_code".to_string(), serde_json::json!(status));
    obj.insert("headers".to_string(), serde_json::json!(headers));
    if !body.is_empty() {
        obj.insert("body".to_string(), serde_json::json!(B64.encode(body)));
    }
    frp_send_json(ws, &serde_json::Value::Object(obj));
}

/// 连接本地 WebSocket 服务并双向转发。
fn handle_frp_ws_proxy(
    server_ws: &FrpWs,
    conn_id: u64,
    local_addr: &str,
    msg: &serde_json::Value,
    debug: bool,
) {
    let stream_id = msg.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if local_addr.is_empty() {
        send_frp_ws_status(server_ws, &stream_id, -1);
        return;
    }
    let path = msg.get("path").and_then(|x| x.as_str()).unwrap_or("/");
    let url = format!("ws://{}{}", local_addr, path);
    let conn = match tungstenite::connect(url.as_str()) {
        Ok((c, _)) => c,
        Err(e) => {
            if debug {
                nebula_engine::log_plugin(
                    "opui",
                    &format!("FRP WS代理: 连接本地WS失败 (id={}): {}", stream_id, e),
                );
            }
            send_frp_ws_status(server_ws, &stream_id, -1);
            return;
        }
    };
    let sock = match capture_socket(&conn) {
        Some(s) => s,
        None => {
            send_frp_ws_status(server_ws, &stream_id, -1);
            return;
        }
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(FRP_READ_TIMEOUT_MS)));
    let conn: FrpWs = Arc::new(Mutex::new(conn));
    let stream = Arc::new(FrpWsStream {
        conn: conn.clone(),
        sock,
        conn_id,
    });
    frp_ws_streams()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(stream_id.clone(), stream);

    // 本地 → 服务端：读取本地 WS 消息并回传数据帧。
    let server_ws = server_ws.clone();
    let sid = stream_id.clone();
    std::thread::spawn(move || {
        loop {
            let read = lock_ws(&conn).read();
            match read {
                Ok(m) => {
                    if m.is_close() {
                        break;
                    }
                    if m.is_text() || m.is_binary() {
                        let data = m.into_data();
                        send_frp_ws_frame(&server_ws, &sid, &data);
                    } else {
                        let _ = lock_ws(&conn).flush();
                    }
                }
                Err(tungstenite::Error::Io(ref e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue
                }
                Err(_) => break,
            }
        }
        frp_ws_streams()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sid);
        let _ = lock_ws(&conn).close(None);
        send_frp_ws_status(&server_ws, &sid, -1);
    });
}

/// 收到服务端 `ws_frame`：写入本地 WS。
fn handle_frp_ws_frame(msg: &serde_json::Value, debug: bool) {
    let id = msg.get("id").and_then(|x| x.as_str()).unwrap_or("");
    let stream = frp_ws_streams()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned();
    let Some(stream) = stream else {
        if debug {
            nebula_engine::log_plugin(
                "opui",
                &format!("FRP WS代理: 收到ws_frame但流不存在 (id={})", id),
            );
        }
        return;
    };
    let body = decode_body(msg);
    let _ = lock_ws(&stream.conn).send(Message::binary(body));
}

/// 收到服务端 `ws_close`：关闭本地 WS 流。
fn handle_frp_ws_close(msg: &serde_json::Value) {
    let id = msg.get("id").and_then(|x| x.as_str()).unwrap_or("");
    let stream = frp_ws_streams()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    if let Some(st) = stream {
        let _ = st.sock.shutdown(Shutdown::Both);
        let _ = lock_ws(&st.conn).close(None);
    }
}

/// 回传一条 WS 数据帧。
fn send_frp_ws_frame(ws: &FrpWs, id: &str, frame: &[u8]) {
    let mut obj = serde_json::Map::new();
    obj.insert("id".to_string(), serde_json::json!(id));
    obj.insert("status_code".to_string(), serde_json::json!(0));
    obj.insert("headers".to_string(), serde_json::json!({}));
    if !frame.is_empty() {
        obj.insert("body".to_string(), serde_json::json!(B64.encode(frame)));
    }
    frp_send_json(ws, &serde_json::Value::Object(obj));
}

/// 回传一条 WS 状态通知。
fn send_frp_ws_status(ws: &FrpWs, id: &str, status: i64) {
    frp_send_json(
        ws,
        &serde_json::json!({ "id": id, "status_code": status, "headers": {} }),
    );
}

/// 断开某条 FRP 连接登记的全部本地 WS 流。
fn close_frp_ws_streams(conn_id: u64) {
    let mut g = frp_ws_streams()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let ids: Vec<String> = g
        .iter()
        .filter(|(_, s)| s.conn_id == conn_id)
        .map(|(k, _)| k.clone())
        .collect();
    for id in ids {
        if let Some(st) = g.remove(&id) {
            let _ = st.sock.shutdown(Shutdown::Both);
        }
    }
}

/// 从服务端消息体中解出二进制 body（JSON 里为 base64）。
fn decode_body(msg: &serde_json::Value) -> Vec<u8> {
    msg.get("body")
        .and_then(|x| x.as_str())
        .and_then(|s| B64.decode(s).ok())
        .unwrap_or_default()
}

/// 发送一条文本消息。
fn frp_send_text(ws: &FrpWs, text: &str) {
    let _ = lock_ws(ws).send(Message::text(text));
}

/// 发送一条 JSON 文本消息。
fn frp_send_json(ws: &FrpWs, v: &serde_json::Value) {
    frp_send_text(ws, &v.to_string());
}

/// 打印隧道链接：经路由词库 `router.n` 的 `[BeerWebFrp]` 事件格式化输出。
fn print_frp_link(link: &str) {
    if link.is_empty() {
        return;
    }
    if let Ok(dic) = NebulaDic::from_file("private/system/router.n") {
        let out = dic_run_event(&dic, "BeerWebFrp", &format!("启动 {}", link));
        if !out.is_empty() {
            nebula_engine::log_plugin("opui", &out);
            return;
        }
    }
    nebula_engine::log_plugin("opui", &format!("BeerWebFrp启动成功 {}", link));
}
