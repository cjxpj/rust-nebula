//! HTTP 端到端压测：吞吐、延迟分位数、重启恢复时间与长稳漂移。
//!
//! 压的是本机回环上的内置 HTTP 服务（解释执行路由 + JSON 响应），用于给出可复现的
//! 量级证据，不替代真实业务链路的容量规划。
//!
//! 用法：
//!   cargo bench -p nebula --bench http_load -- --seconds 15 --connections 8
//!   cargo bench -p nebula --bench http_load -- --mode close --connections 32
//!   cargo bench -p nebula --bench http_load -- --restart --seconds 20
//!   cargo bench -p nebula --bench http_load -- --seconds 300 --json target/bench/http.json

mod support;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use nebula::net::http::http_types::{HttpRequest, HttpResponse, RouteRegistry};
use nebula::net::http as httpd;
use serde_json::json;
use support::load;

const ENDPOINT: &str = "/users/42";

struct WorkerOut {
    ok: u64,
    errors: BTreeMap<String, u64>,
    first_errors: Vec<String>,
    latency: load::Sampler,
    buckets: Vec<Vec<u32>>,
}

fn main() {
    let args = load::Args::parse();
    if args.flag("help") {
        println!("{}", usage());
        return;
    }

    load::banner("HTTP 端到端压测");

    let seconds = args.num::<f64>("seconds", 10.0).max(0.5);
    let connections: usize = args.num("connections", 8).max(1);
    let mode = args
        .opt("mode")
        .unwrap_or_else(|| "keep-alive".to_string());
    if mode != "keep-alive" && mode != "close" {
        panic!("--mode 只支持 keep-alive / close");
    }
    let keep_alive = mode == "keep-alive";
    let restart = args.flag("restart");
    let keepalive_max: Option<usize> = args.opt("keepalive-max").map(|v| {
        v.parse()
            .unwrap_or_else(|_| panic!("--keepalive-max 需要整数"))
    });
    let json_out = args.opt("json");

    nebula::init();

    let (addr, mut srv) = start_server(keepalive_max);
    println!(
        "地址 {}  端点 {}  连接 {}  模式 {}  时长 {:.1}s  长连接请求数上限 {}{}",
        addr,
        ENDPOINT,
        connections,
        mode,
        seconds,
        keepalive_max
            .map(|v| v.to_string())
            .unwrap_or_else(|| "服务端默认".to_string()),
        if restart { "  含重启恢复" } else { "" }
    );

    let total = Duration::from_secs_f64(seconds);
    let stop = Arc::new(AtomicBool::new(false));
    let ok_total = Arc::new(AtomicU64::new(0));
    let err_total = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let span = seconds.ceil() as usize + 2;

    let mut handles = Vec::with_capacity(connections);
    for _ in 0..connections {
        let addr = addr.clone();
        let stop = Arc::clone(&stop);
        let ok_total = Arc::clone(&ok_total);
        let err_total = Arc::clone(&err_total);
        handles.push(thread::spawn(move || {
            run_worker(
                addr,
                keep_alive,
                stop,
                started,
                span,
                ok_total,
                err_total,
            )
        }));
    }

    let mut samples = Vec::new();
    let rss_start = load::rss_mb();
    let mut rss_end = rss_start;
    let mut sec_idx = 0usize;
    let (mut prev_ok, mut prev_err) = (0u64, 0u64);
    let mut restart_info: Option<(Duration, u64)> = None;
    let mut restart_error: Option<String> = None;
    let mut restarted = false;

    loop {
        let elapsed = started.elapsed();
        if elapsed >= total {
            break;
        }
        if restart && !restarted && elapsed >= total / 2 {
            restarted = true;
            let before = err_total.load(Ordering::Relaxed);
            match restart_server(&addr, &srv, keepalive_max) {
                Ok((new_srv, downtime)) => {
                    srv = new_srv;
                    let errors_during = err_total.load(Ordering::Relaxed).saturating_sub(before);
                    println!(
                        "[重启] 停机 {}，期间失败 {} 次",
                        load::fmt_ms(downtime),
                        errors_during
                    );
                    restart_info = Some((downtime, errors_during));
                }
                Err(e) => {
                    println!("[重启] 失败：{e}");
                    restart_error = Some(e);
                    break;
                }
            }
        }

        let sec = elapsed.as_secs() as usize;
        if sec > sec_idx {
            sec_idx = sec;
            let ok = ok_total.load(Ordering::Relaxed);
            let err = err_total.load(Ordering::Relaxed);
            let rss = load::rss_mb();
            rss_end = rss;
            println!(
                "[{:>3}s] ok={:<8} err={:<5} rss={}",
                sec,
                ok - prev_ok,
                err - prev_err,
                rss.map(|v| format!("{v:.1}MB"))
                    .unwrap_or_else(|| "n/a".into())
            );
            samples.push(json!({
                "sec": sec,
                "ok": ok - prev_ok,
                "errors": err - prev_err,
                "rss_mb": rss.map(|v| (v * 10.0).round() / 10.0),
            }));
            prev_ok = ok;
            prev_err = err;
        }
        thread::sleep(Duration::from_millis(10));
    }

    stop.store(true, Ordering::SeqCst);

    let mut ok_sum = 0u64;
    let mut errors: BTreeMap<String, u64> = BTreeMap::new();
    let mut latency = Vec::new();
    let mut buckets = Vec::new();
    let mut first_errors: Vec<String> = Vec::new();
    for handle in handles {
        let out = handle.join().expect("压测线程 panic");
        ok_sum += out.ok;
        for (kind, count) in out.errors {
            *errors.entry(kind).or_insert(0) += count;
        }
        latency.extend(out.latency.into_values());
        buckets.push(out.buckets);
        for text in out.first_errors {
            if first_errors.len() < 8 && !first_errors.contains(&text) {
                first_errors.push(text);
            }
        }
    }
    srv.close();

    let wall = started.elapsed().as_secs_f64();
    let err_sum: u64 = errors.values().sum();
    let summary = load::summarize(latency);
    let qps = if wall > 0.0 { ok_sum as f64 / wall } else { 0.0 };

    println!();
    println!("成功 {}  失败 {}  吞吐 {:.1} req/s（耗时 {:.2}s）", ok_sum, err_sum, qps, wall);
    summary.print();
    for (kind, count) in &errors {
        println!("失败分类 {kind}: {count}");
    }
    for text in &first_errors {
        println!("失败样例：{text}");
    }
    if let (Some(a), Some(b)) = (rss_start, rss_end) {
        println!("RSS {a:.1}MB → {b:.1}MB（{:+0.1}MB）", b - a);
    }
    if let Some((downtime, errors_during)) = restart_info {
        println!("重启恢复：停机 {}，期间失败 {} 次", load::fmt_ms(downtime), errors_during);
    }
    if let Some(e) = &restart_error {
        println!("重启恢复：失败（{e}）");
    }

    let merged = load::merge_buckets(&buckets, span);
    let latency_by_second: Vec<serde_json::Value> = merged
        .iter()
        .enumerate()
        .filter(|(_, samples)| !samples.is_empty())
        .map(|(i, samples)| {
            let s = load::summarize(samples.clone());
            json!({
                "sec": i + 1,
                "count": s.count,
                "p50_us": s.p50_us,
                "p99_us": s.p99_us,
                "max_us": s.max_us,
            })
        })
        .collect();

    let report = json!({
        "scenario": "http_load",
        "started_at": chrono::Local::now().to_rfc3339(),
        "build": {
            "profile": if cfg!(debug_assertions) { "debug" } else { "bench" },
            "version": env!("CARGO_PKG_VERSION"),
        },
        "machine": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        },
        "config": {
            "addr": addr,
            "endpoint": ENDPOINT,
            "connections": connections,
            "mode": mode,
            "seconds": seconds,
            "restart": restart,
        },
        "result": {
            "ok": ok_sum,
            "errors": err_sum,
            "qps": (qps * 10.0).round() / 10.0,
            "wall_secs": (wall * 1000.0).round() / 1000.0,
            "latency_us": summary.to_json(),
            "error_kinds": errors,
            "first_errors": first_errors,
            "rss_mb": {
                "start": rss_start.map(|v| (v * 10.0).round() / 10.0),
                "end": rss_end.map(|v| (v * 10.0).round() / 10.0),
            },
        },
        "samples": samples,
        "latency_by_second": latency_by_second,
        "restart": match (&restart_info, &restart_error) {
            (_, Some(error)) => json!({ "error": error }),
            (Some((downtime, errors_during)), None) => json!({
                "downtime_ms": (downtime.as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
                "errors_during": errors_during,
            }),
            _ => serde_json::Value::Null,
        },
    });
    if let Some(path) = json_out {
        load::write_json(&path, &report);
    }

    if ok_sum == 0 {
        eprintln!("没有任何成功请求，压测判为失败。");
        std::process::exit(1);
    }
}

fn usage() -> &'static str {
    "HTTP 端到端压测\n\
     \n\
     --seconds <秒>       压测时长，默认 10\n\
     --connections <数>   并发连接数，默认 8\n\
     --mode <模式>        keep-alive（默认）或 close（每请求新建连接）\n\
     --restart            中途关闭并重启服务器，测量停机时间与失败数\n\
     --keepalive-max <数> 覆盖服务端「长连接请求数」上限；默认 64 会强制频繁换连接\n\
     --json <路径>        额外写出 JSON 报告（自动建父目录）\n\
     --help               显示本帮助"
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

fn make_routes() -> Arc<RouteRegistry> {
    let routes = Arc::new(RouteRegistry::default());
    routes.register(
        "GET",
        "/users/:id",
        Arc::new(|req: &HttpRequest| {
            let id = req.params.get("id").cloned().unwrap_or_default();
            HttpResponse::json(json!({"id": id, "ok": true}))
        }),
    );
    routes
}

fn start_server(keepalive_max: Option<usize>) -> (String, Arc<httpd::HttpServer>) {
    for _ in 0..20 {
        let addr = format!("127.0.0.1:{}", free_port());
        let srv = httpd::create(&addr, make_routes());
        apply_limit(&srv, keepalive_max);
        if let Err(e) = srv.start() {
            eprintln!("端口 {addr} 启动失败（{e}），换端口重试");
            continue;
        }
        for _ in 0..300 {
            if TcpStream::connect(&addr).is_ok() {
                return (addr, srv);
            }
            thread::sleep(Duration::from_millis(10));
        }
        eprintln!("端口 {addr} 启动后未就绪，换端口重试");
    }
    panic!("连续 20 个端口都无法启动服务器");
}

fn apply_limit(srv: &Arc<httpd::HttpServer>, keepalive_max: Option<usize>) {
    if let Some(limit) = keepalive_max {
        srv.set_limit("长连接请求数", &limit.to_string())
            .unwrap_or_else(|e| panic!("设置长连接请求数失败：{e}"));
    }
}

/// 关闭旧服务器并在同一地址重启，返回新服务器与「关闭 → 首次 200 响应」的停机时间。
fn restart_server(
    addr: &str,
    old: &Arc<httpd::HttpServer>,
    keepalive_max: Option<usize>,
) -> Result<(Arc<httpd::HttpServer>, Duration), String> {
    old.close();
    let close_at = Instant::now();

    let mut new_srv = None;
    let mut last_err = String::new();
    for _ in 0..400 {
        let srv = httpd::create(addr, make_routes());
        apply_limit(&srv, keepalive_max);
        match srv.start() {
            Ok(()) => {
                new_srv = Some(srv);
                break;
            }
            Err(e) => {
                last_err = e;
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let Some(srv) = new_srv else {
        return Err(format!(
            "同一端口 {addr} 在 10s 内无法重新监听（Windows 下旧连接的 TIME_WAIT 会占住端口）：{last_err}"
        ));
    };

    for _ in 0..5000 {
        if probe(addr) {
            return Ok((srv, close_at.elapsed()));
        }
        thread::sleep(Duration::from_millis(2));
    }
    Err(format!("重启后 10s 内未恢复 200 响应：{addr}"))
}

fn probe(addr: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect(addr) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let req = "GET /users/1 HTTP/1.1\r\nHost: bench\r\nConnection: close\r\n\r\n";
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut body = Vec::new();
    read_response(&mut reader, &mut line, &mut body)
        .map(|(status, _)| status == 200)
        .unwrap_or(false)
}

fn run_worker(
    addr: String,
    keep_alive: bool,
    stop: Arc<AtomicBool>,
    started: Instant,
    span: usize,
    ok_total: Arc<AtomicU64>,
    err_total: Arc<AtomicU64>,
) -> WorkerOut {
    let mut out = WorkerOut {
        ok: 0,
        errors: BTreeMap::new(),
        first_errors: Vec::new(),
        latency: load::Sampler::new(),
        buckets: Vec::with_capacity(span),
    };
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: nebula-bench\r\nConnection: {}\r\n\r\n",
        ENDPOINT,
        addr,
        if keep_alive { "keep-alive" } else { "close" }
    );
    let mut conn: Option<BufReader<TcpStream>> = None;
    let mut line = String::new();
    let mut body = Vec::new();

    while !stop.load(Ordering::Relaxed) {
        let begin = Instant::now();
        let result = (|| -> std::io::Result<(u16, bool)> {
            if conn.is_none() {
                let stream = TcpStream::connect(&addr)?;
                stream.set_nodelay(true)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                conn = Some(BufReader::new(stream));
            }
            let reader = conn.as_mut().expect("连接刚建立");
            reader.get_mut().write_all(request.as_bytes())?;
            read_response(reader, &mut line, &mut body)
        })();

        let us = begin.elapsed().as_micros().min(u32::MAX as u128) as u32;
        let sec = started.elapsed().as_secs() as usize;
        match result {
            Ok((200, server_close)) => {
                out.ok += 1;
                ok_total.fetch_add(1, Ordering::Relaxed);
                load::push_bucket(&mut out.buckets, sec, us);
                out.latency.push(us);
                if server_close {
                    // 服务端按 HTTP_KEEPALIVE_MAX_REQUESTS 主动关闭，必须换新连接。
                    conn = None;
                }
            }
            Ok((status, _)) => {
                *out.errors.entry(format!("status_{status}")).or_insert(0) += 1;
                err_total.fetch_add(1, Ordering::Relaxed);
                conn = None;
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                *out.errors.entry(classify(&e)).or_insert(0) += 1;
                err_total.fetch_add(1, Ordering::Relaxed);
                if out.first_errors.len() < 4 {
                    out.first_errors.push(e.to_string());
                }
                conn = None;
                thread::sleep(Duration::from_millis(5));
            }
        }
        if !keep_alive {
            conn = None;
        }
    }
    out
}

fn read_response(
    reader: &mut BufReader<TcpStream>,
    line: &mut String,
    body: &mut Vec<u8>,
) -> std::io::Result<(u16, bool)> {
    line.clear();
    if reader.read_line(line)? == 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let mut len = 0usize;
    let mut server_close = false;
    loop {
        line.clear();
        if reader.read_line(line)? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let text = line.trim_end_matches(|c| c == '\r' || c == '\n');
        if text.is_empty() {
            break;
        }
        if let Some((key, value)) = text.split_once(':') {
            let key = key.trim();
            let value = value.trim();
            if key.eq_ignore_ascii_case("content-length") {
                len = value.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("connection")
                && value.to_ascii_lowercase().contains("close")
            {
                server_close = true;
            }
        }
    }
    body.resize(len, 0);
    if len > 0 {
        reader.read_exact(body)?;
    }
    Ok((status, server_close))
}

fn classify(err: &std::io::Error) -> String {
    if let Some(code) = err.raw_os_error() {
        match code {
            // Windows：本地临时端口耗尽（10048）/ 连接被中止（10053）/ 对端强制关闭（10054）。
            10048 => return "local_port_exhausted".into(),
            10053 => return "connection_aborted".into(),
            10054 => return "connection_reset".into(),
            _ => {}
        }
    }
    match err.kind() {
        ErrorKind::ConnectionRefused => "connect_refused".into(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timeout".into(),
        ErrorKind::ConnectionReset => "connection_reset".into(),
        ErrorKind::BrokenPipe => "broken_pipe".into(),
        ErrorKind::UnexpectedEof => "unexpected_eof".into(),
        other => format!("io_{other:?}").to_ascii_lowercase(),
    }
}
