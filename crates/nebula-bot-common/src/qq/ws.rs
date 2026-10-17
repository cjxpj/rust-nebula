//! QQ 开放平台 WebSocket 长连接。
//!
//! 单线程读循环 + 定时心跳（用 read 超时替代独立心跳线程，避免 WebSocket 并发读写）。

use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::qq::client::{load_bot_info, save_bot_info, QqBot, API_BASE, WS_FALLBACK};
use crate::qq::config::QqCfg;
use crate::qq::event;
use crate::qq::runtime::{dbg, log, status_mark_error, status_set_bot_info, status_set_connected};

// 意图位（默认权限：频道基础 / 频道成员 / 公域消息；其余需审批）。
const INTENT_GUILDS: i64 = 1 << 0;
const INTENT_GUILD_MEMBERS: i64 = 1 << 1;
const INTENT_GUILD_MSG: i64 = 1 << 9;
const INTENT_DIRECT_MSG: i64 = 1 << 12;
const INTENT_GROUP_MEMBER: i64 = 1 << 24;
const INTENT_GROUP_C2C: i64 = 1 << 25;
const INTENT_INTERACTION: i64 = 1 << 26;
const INTENT_AUDIT: i64 = 1 << 27;
const INTENT_PUBLIC_GUILD: i64 = 1 << 30;

fn intent_public() -> i64 {
    INTENT_GUILDS
        | INTENT_GUILD_MEMBERS
        | INTENT_GROUP_C2C
        | INTENT_GROUP_MEMBER
        | INTENT_PUBLIC_GUILD
        | INTENT_DIRECT_MSG
        | INTENT_INTERACTION
        | INTENT_AUDIT
}

fn intent_private() -> i64 {
    INTENT_GUILDS
        | INTENT_GUILD_MEMBERS
        | INTENT_GUILD_MSG
        | INTENT_GROUP_C2C
        | INTENT_GROUP_MEMBER
        | INTENT_DIRECT_MSG
        | INTENT_INTERACTION
        | INTENT_AUDIT
}

enum Sess {
    /// 正常结束（进程停止）。
    Done,
    /// op=9 Session 无效 → 换探针。
    Invalid,
    /// 网络断开 / op=7 → 退避重连。
    Retry,
}

/// 启动一条 QQ WebSocket 连接线程。
pub fn spawn(qq: Arc<QqBot>, cfg: QqCfg, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || ws_loop(qq, cfg, stop));
}

fn ws_loop(qq: Arc<QqBot>, cfg: QqCfg, stop: Arc<AtomicBool>) {
    let mut probes: Vec<(String, i64)> = Vec::new();
    if cfg.ws_intents != 0 {
        probes.push(("自定义".to_string(), cfg.ws_intents));
    }
    probes.push(("公域".to_string(), intent_public()));
    probes.push(("私域".to_string(), intent_private()));

    let mut idx = 0usize;
    let mut retry = 0u32;
    let mut session_id = String::new();
    let mut seq: i64 = 0;

    while !stop.load(Ordering::Relaxed) {
        let (name, intents) = probes[idx].clone();
        dbg(
            &cfg.section,
            cfg.debug,
            &format!("WS 尝试探针 {} (intents={})", name, intents),
        );
        match run_session(&qq, &cfg, intents, &stop, &mut session_id, &mut seq) {
            Sess::Done => {
                status_set_connected(&cfg.section, false);
                return;
            }
            Sess::Invalid => {
                log(&format!(
                    "QQBot {} WS Session 无效（op=9），切换订阅探针",
                    cfg.section
                ));
                if cfg.ws_intents == 0 {
                    idx = (idx + 1) % probes.len();
                }
                retry = 0;
            }
            Sess::Retry => {
                retry = (retry + 1).min(5);
                log(&format!(
                    "QQBot {} WS 连接中断，{} 秒后重连（第 {} 次退避）",
                    cfg.section,
                    1u64 << retry,
                    retry
                ));
            }
        }
        status_set_connected(&cfg.section, false);
        let backoff = Duration::from_secs(1u64 << retry.min(5));
        let deadline = Instant::now() + backoff;
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn gateway_url() -> String {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(3))
        .build();
    if let Ok(resp) = agent.get(&format!("{}/gateway", API_BASE)).call() {
        if let Ok(v) = resp.into_json::<Json>() {
            if let Some(u) = v.get("url").and_then(|x| x.as_str()) {
                if !u.is_empty() {
                    return u.to_string();
                }
            }
        }
    }
    WS_FALLBACK.to_string()
}

fn set_read_timeout(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, d: Duration) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(d));
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(d));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        MaybeTlsStream::Rustls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(d));
        }
        _ => {}
    }
}

fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock || io.kind() == std::io::ErrorKind::TimedOut)
}

fn run_session(
    qq: &Arc<QqBot>,
    cfg: &QqCfg,
    intents: i64,
    stop: &Arc<AtomicBool>,
    session_id: &mut String,
    seq: &mut i64,
) -> Sess {
    let url = gateway_url();
    let Ok(mut req) = url.clone().into_client_request() else {
        let e = format!("QQBot {} WS 网关地址非法: {}", cfg.section, url);
        log(&e);
        status_mark_error(&cfg.section, &e);
        return Sess::Retry;
    };
    req.headers_mut().insert(
        "User-Agent",
        tungstenite::http::HeaderValue::from_static("NebulaBot"),
    );
    let (mut ws, _resp) = match tungstenite::connect(req) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("QQBot {} WS 连接网关失败: {}", cfg.section, e);
            log(&msg);
            status_mark_error(&cfg.section, &msg);
            return Sess::Retry;
        }
    };
    dbg(
        &cfg.section,
        cfg.debug,
        &format!("已连接到网关 {}，等待 Hello...", url),
    );

    // 步骤 1：Hello（op=10）
    set_read_timeout(&mut ws, Duration::from_secs(10));
    let mut hb_interval = Duration::from_millis(41250);
    loop {
        match ws.read() {
            Ok(Message::Text(text)) => {
                let v: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
                if v.get("op").and_then(|o| o.as_i64()) == Some(10) {
                    if let Some(ms) = v
                        .get("d")
                        .and_then(|d| d.get("heartbeat_interval"))
                        .and_then(|x| x.as_i64())
                    {
                        hb_interval = Duration::from_millis(ms.max(1000) as u64);
                    }
                    dbg(
                        &cfg.section,
                        cfg.debug,
                        &format!("Hello 收到, 心跳间隔={}ms", hb_interval.as_millis()),
                    );
                    break;
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(_) => {}
            Err(e) if is_timeout(&e) => continue,
            Err(e) => {
                let msg = format!("QQBot {} WS 等待 Hello 失败: {}", cfg.section, e);
                log(&msg);
                status_mark_error(&cfg.section, &msg);
                return Sess::Retry;
            }
        }
        if stop.load(Ordering::Relaxed) {
            let _ = ws.close(None);
            return Sess::Done;
        }
    }

    let token = match qq.ensure_token() {
        Ok(t) => t,
        Err(e) => {
            let msg = format!("QQBot {} WS 获取 access_token 失败: {}", cfg.section, e);
            log(&msg);
            status_mark_error(&cfg.section, &msg);
            return Sess::Retry;
        }
    };

    // 步骤 2：鉴权（有 session 先 Resume，否则 Identify）
    let mut ready = false;
    if !session_id.is_empty() {
        let resume = json!({ "op": 6, "d": { "token": format!("QQBot {}", token), "session_id": session_id, "seq": *seq } });
        dbg(
            &cfg.section,
            cfg.debug,
            &format!("Resume, session={}, seq={}", session_id, *seq),
        );
        if ws.send(Message::text(resume.to_string())).is_err() {
            return Sess::Retry;
        }
    } else {
        let identify = json!({
            "op": 2,
            "d": {
                "token": format!("QQBot {}", token),
                "intents": intents,
                "shard": [0, 1],
                "properties": { "$os": "windows" }
            }
        });
        dbg(
            &cfg.section,
            cfg.debug,
            &format!("上线鉴权(订阅 intents={})", intents),
        );
        if ws.send(Message::text(identify.to_string())).is_err() {
            return Sess::Retry;
        }
    }

    // 步骤 3：事件循环
    set_read_timeout(&mut ws, Duration::from_millis(1000));
    dbg(&cfg.section, cfg.debug, "事件循环已启动，等待消息...");
    let mut last_hb = Instant::now();
    let hb_gap = hb_interval / 2;

    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = ws.close(None);
            return Sess::Done;
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                dbg(&cfg.section, cfg.debug, &format!("<<< {}", text));
                let v: Json = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(e) => {
                        dbg(
                            &cfg.section,
                            cfg.debug,
                            &format!("解析消息失败: {}, raw={}", e, text),
                        );
                        continue;
                    }
                };
                let op = v.get("op").and_then(|o| o.as_i64()).unwrap_or(-1);
                let s = v.get("s").and_then(|x| x.as_i64()).unwrap_or(0);
                if s > 0 {
                    *seq = s;
                }
                match op {
                    0 => {
                        let t = v
                            .get("t")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        let d = v.get("d").cloned().unwrap_or(Json::Null);
                        let id = v
                            .get("id")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        if t == "READY" || t == "RESUMED" {
                            if let Some(sid) = d.get("session_id").and_then(|x| x.as_str()) {
                                *session_id = sid.to_string();
                            }
                            dbg(
                                &cfg.section,
                                cfg.debug,
                                &format!("{}, session={}", t, *session_id),
                            );
                            status_set_connected(&cfg.section, true);
                            if !ready {
                                ready = true;
                                log(&format!(
                                    "QQBot {} WS 鉴权成功（{}），已上线",
                                    cfg.section, t
                                ));
                                // 首次上线同步机器人自身信息（昵称/头像）：成功则推送运行期
                                // 注册表（面板展示）并落盘 botinfo.json；失败则用本地缓存兜底。
                                match qq.fetch_bot_user() {
                                    Ok(u) if !u.id.is_empty() => {
                                        dbg(
                                            &cfg.section,
                                            cfg.debug,
                                            &format!("机器人 id={}", u.id),
                                        );
                                        status_set_bot_info(&cfg.section, &u.username, &u.avatar);
                                        save_bot_info(&cfg.dic, &u);
                                    }
                                    _ => {
                                        if let Some(info) = load_bot_info(&cfg.dic) {
                                            dbg(
                                                &cfg.section,
                                                cfg.debug,
                                                &format!(
                                                    "机器人自身信息从本地恢复: id={}",
                                                    info.id
                                                ),
                                            );
                                            status_set_bot_info(
                                                &cfg.section,
                                                &info.username,
                                                &info.avatar,
                                            );
                                        }
                                    }
                                }
                                event::trigger_startup(qq, cfg);
                            }
                        } else {
                            event::dispatch_ws(qq, cfg, &t, &d, &id);
                        }
                    }
                    7 => {
                        log(&format!("QQBot {} WS 服务端要求重连（op=7）", cfg.section));
                        return Sess::Retry;
                    }
                    9 => {
                        // op=9 的 d 表示本次会话能否恢复：true 可稍后用 Resume 重试；
                        // false 表示会话已失效、必须重新 Identify(op=2) 建会话。
                        // 不清空会话的话，下一轮仍会发 Resume 再收 op=9，形成无限循环
                        //（收到 op=9 返回错误 → 清空会话 ID 改走 Identify）。
                        let resumable = v.get("d").and_then(|x| x.as_bool()).unwrap_or(false);
                        if !resumable {
                            session_id.clear();
                            *seq = 0;
                        }
                        log(&format!(
                            "QQBot {} WS Session 无效（op=9，可恢复={}）{}",
                            cfg.section,
                            resumable,
                            if resumable {
                                ""
                            } else {
                                "，已清空会话，下次重新 Identify"
                            }
                        ));
                        return Sess::Invalid;
                    }
                    10 => {
                        if let Some(ms) = v
                            .get("d")
                            .and_then(|d| d.get("heartbeat_interval"))
                            .and_then(|x| x.as_i64())
                        {
                            // 更新间隔（下一轮心跳生效）
                            let _ = ms;
                        }
                    }
                    11 => {
                        dbg(&cfg.section, cfg.debug, "心跳 ACK");
                    }
                    _ => {}
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Pong(_)) => {}
            Ok(Message::Close(_)) => {
                log(&format!("QQBot {} WS 服务端关闭连接", cfg.section));
                return Sess::Retry;
            }
            Ok(_) => {}
            Err(e) if is_timeout(&e) => {}
            Err(e) => {
                let msg = format!("QQBot {} WS 读取失败: {}", cfg.section, e);
                log(&msg);
                status_mark_error(&cfg.section, &msg);
                return Sess::Retry;
            }
        }
        if ready && last_hb.elapsed() >= hb_gap {
            last_hb = Instant::now();
            dbg(&cfg.section, cfg.debug, &format!(">>> 心跳, seq={}", *seq));
            if ws
                .send(Message::text(json!({"op": 1, "d": *seq}).to_string()))
                .is_err()
            {
                return Sess::Retry;
            }
        }
    }
}
