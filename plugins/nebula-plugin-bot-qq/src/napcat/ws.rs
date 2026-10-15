//! NapCat（OneBot11）WebSocket：正向（客户端连接）与反向（服务端接收）。对应 OneBot11 规范。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nebula_engine::ws::{WsConn, WsMessage};

use crate::config::NapCatCfg;
use crate::napcat::client::NapCatBot;
use crate::napcat::event;
use crate::napcat::types::NapCatEvent;
use crate::runtime::{log, status_mark_error, status_set_connected};

/// NapCat 状态键（与 QQ 账号区分）。
const STATUS_KEY: &str = "NapCat";

/// 从 API 基址推导正向 WS 地址。
pub fn forward_url(cfg: &NapCatCfg) -> String {
    let api = cfg.api.trim();
    let base = if let Some(r) = api.strip_prefix("https://") {
        format!("wss://{}", r)
    } else if let Some(r) = api.strip_prefix("http://") {
        format!("ws://{}", r)
    } else if api.starts_with("ws://") || api.starts_with("wss://") {
        api.to_string()
    } else {
        format!("ws://{}", api)
    };
    let base = base.trim_end_matches('/').to_string();
    if cfg.secret.is_empty() {
        base
    } else {
        format!("{}/?access_token={}", base, cfg.secret)
    }
}

/// 启动 NapCat 正向 WS 客户端连接（断线自动重连）。
pub fn spawn_forward(bot: Arc<NapCatBot>, cfg: NapCatCfg, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut retry = 0u32;
        while !stop.load(Ordering::Relaxed) {
            let url = forward_url(&cfg);
            match tungstenite::connect(url.as_str()) {
                Ok((mut ws, _)) => {
                    retry = 0;
                    status_set_connected(STATUS_KEY, true);
                    log(&format!("NapCat 正向 WS 已连接 {}", url));
                    set_read_timeout(&mut ws, Duration::from_millis(1000));
                    loop {
                        if stop.load(Ordering::Relaxed) {
                            let _ = ws.close(None);
                            status_set_connected(STATUS_KEY, false);
                            return;
                        }
                        match ws.read() {
                            Ok(tungstenite::Message::Text(text)) => handle_text(&bot, &cfg, &text),
                            Ok(tungstenite::Message::Ping(p)) => {
                                let _ = ws.send(tungstenite::Message::Pong(p));
                            }
                            Ok(tungstenite::Message::Close(_)) => break,
                            Ok(_) => {}
                            Err(e) if is_timeout(&e) => {}
                            Err(e) => {
                                log(&format!("NapCat 正向 WS 读取失败: {}", e));
                                break;
                            }
                        }
                    }
                    status_set_connected(STATUS_KEY, false);
                    log("NapCat 正向 WS 连接断开，准备重连");
                }
                Err(e) => {
                    let msg = format!("NapCat 正向 WS 连接失败: {}", e);
                    log(&msg);
                    status_mark_error(STATUS_KEY, &msg);
                }
            }
            // 退避重连（上限 5 秒）
            retry = (retry + 1).min(5);
            let backoff = Duration::from_millis(200 * (1u64 << retry.min(5)));
            let deadline = std::time::Instant::now() + backoff;
            while std::time::Instant::now() < deadline {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

/// 反向 WS：处理一条已升级的连接。
pub fn run_reverse(mut conn: WsConn, bot: Arc<NapCatBot>, cfg: NapCatCfg) {
    log("NapCat 反向 WS 已建立");
    status_set_connected(STATUS_KEY, true);
    loop {
        match conn.read_message() {
            Ok(Some(WsMessage::Text(text))) => handle_text(&bot, &cfg, &text),
            Ok(Some(WsMessage::Ping(p))) => {
                let _ = conn.send_pong(&p);
            }
            Ok(Some(WsMessage::Close)) | Ok(None) => break,
            Ok(_) => {}
            Err(e) => {
                log(&format!("NapCat 反向 WS 读取失败: {}", e));
                break;
            }
        }
    }
    status_set_connected(STATUS_KEY, false);
    log("NapCat 反向 WS 连接关闭");
}

fn handle_text(bot: &Arc<NapCatBot>, cfg: &NapCatCfg, text: &str) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return,
    };
    // 忽略 action 响应（带 echo / status）。
    if v.get("echo").is_some() || (v.get("status").is_some() && v.get("post_type").is_none()) {
        return;
    }
    if v.get("post_type").is_none() {
        return;
    }
    let ev: NapCatEvent = match serde_json::from_value(v) {
        Ok(e) => e,
        Err(_) => return,
    };
    if cfg.debug {
        log(&format!("NapCat <<< {}", text));
    }
    event::dispatch(bot, cfg, &ev);
}

fn set_read_timeout(ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>, d: Duration) {
    match ws.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(d));
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        tungstenite::stream::MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(d));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        tungstenite::stream::MaybeTlsStream::Rustls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(d));
        }
        _ => {}
    }
}

fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock || io.kind() == std::io::ErrorKind::TimedOut)
}
