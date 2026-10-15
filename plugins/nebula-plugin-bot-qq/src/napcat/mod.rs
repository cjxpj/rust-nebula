//! NapCat（OneBot11）机器人。

pub mod client;
pub mod event;
pub mod funcs;
pub mod types;
pub mod ws;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::ws::WsConn;
use nebula_engine::{HttpRequest, HttpResponse};

use crate::config::{self, NapCatCfg};
use crate::napcat::client::NapCatBot;
use crate::napcat::types::NapCatEvent;

/// NapCat 运行时。
#[derive(Default)]
pub struct NapCatRuntime {
    bot: Mutex<Option<Arc<NapCatBot>>>,
    cfg: Mutex<Option<NapCatCfg>>,
    stop: Mutex<Option<Arc<AtomicBool>>>,
}

fn runtime() -> &'static NapCatRuntime {
    static R: OnceLock<NapCatRuntime> = OnceLock::new();
    R.get_or_init(NapCatRuntime::default)
}

/// 全局 NapCat 运行时访问。
pub fn rt() -> &'static NapCatRuntime {
    runtime()
}

impl NapCatRuntime {
    /// 按配置启动 NapCat。
    pub fn start_from_config(&self, log: bool) {
        let cfg = config::load_napcat();
        if !cfg.open {
            return;
        }
        self.start_one(cfg, log);
    }

    /// 启动 NapCat（供 `start_from_config` 与运行期热重载复用）。
    pub fn start_one(&self, cfg: NapCatCfg, log: bool) {
        // 启动前校验：逐条打日志。
        for e in &cfg.validate() {
            crate::runtime::log(&format!("配置校验: {}", e));
        }
        // 首次初始化默认词库。
        if cfg.open {
            crate::runtime::ensure_bot_dic(&cfg.dic, "dic/NapCatBot.n");
        }
        // 兜底创建群白名单文件（首次初始化写入默认 `all`）。
        crate::runtime::ensure_groups_file(&cfg.dic);
        // 实时账号不挂沙箱：挂上后所有回复都会被沙箱拦截、不会真正发往 NapCat
        // （真实 bot 的发送链路不做沙箱捕获，仅面板沙箱测试临时设置）。
        let bot = NapCatBot::new(cfg.api.clone(), cfg.secret.clone(), cfg.debug, None);
        *self.bot.lock().unwrap() = Some(bot.clone());
        *self.cfg.lock().unwrap() = Some(cfg.clone());
        let forward = std::env::var("NEBULA_NAPCAT_FORWARD_WS").map(|v| v == "1" || v == "forward").unwrap_or(false);
        if forward && !cfg.api.is_empty() {
            let stop = Arc::new(AtomicBool::new(false));
            *self.stop.lock().unwrap() = Some(stop.clone());
            ws::spawn_forward(bot, cfg.clone(), stop);
            if log {
                crate::runtime::log(&format!("NapCat 已启动正向 WebSocket 连接（{}）", ws::forward_url(&cfg)));
            }
        } else if log {
            if cfg.api.trim().is_empty() {
                crate::runtime::log("NapCat 未配置发送消息接口（HTTP API），无法主动发送消息");
            }
            crate::runtime::log(&format!(
                "NapCat 已就绪（反向 WS 路径={}，HTTP API={}）",
                cfg.path, cfg.api
            ));
        }
    }

    pub fn stop(&self) {
        if let Some(stop) = self.stop.lock().unwrap().as_ref() {
            stop.store(true, Ordering::Relaxed);
        }
        *self.stop.lock().unwrap() = None;
        *self.bot.lock().unwrap() = None;
        crate::runtime::status_reset("NapCat");
    }

    pub fn bot(&self) -> Option<Arc<NapCatBot>> {
        self.bot.lock().unwrap().clone()
    }

    pub fn cfg(&self) -> Option<NapCatCfg> {
        self.cfg.lock().unwrap().clone()
    }
}

/// 反向 WS / 回调路径匹配：判断请求路径是否属于 NapCat 配置。
pub fn path_matches(path: &str) -> bool {
    let cfg = config::load_napcat();
    if cfg.path.is_empty() {
        return true;
    }
    let reqpath = path.trim_start_matches('/');
    reqpath == cfg.path || reqpath.ends_with(&format!("/{}", cfg.path))
}

/// 处理 NapCat 反向 WebSocket 连接。
pub fn handle_reverse_ws(conn: WsConn, _req: &HttpRequest) {
    let cfg = config::load_napcat();
    let bot = match rt().bot() {
        Some(b) => b,
        None => NapCatBot::new(cfg.api.clone(), cfg.secret.clone(), cfg.debug, None),
    };
    ws::run_reverse(conn, bot, cfg);
}

/// 处理 NapCat HTTP 回调（反向 HTTP / Webhook）。
pub fn handle_callback(req: &HttpRequest) -> HttpResponse {
    let ev: NapCatEvent = match serde_json::from_slice(&req.body) {
        Ok(e) => e,
        Err(_) => return HttpResponse::text("Bot ErrorData"),
    };
    let cfg = config::load_napcat();
    let bot = match rt().bot() {
        Some(b) => b,
        None => NapCatBot::new(cfg.api.clone(), cfg.secret.clone(), cfg.debug, None),
    };
    event::dispatch(&bot, &cfg, &ev);
    HttpResponse::json(serde_json::json!({}))
}

fn json_i64(v: Option<&serde_json::Value>, def: i64) -> i64 {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(def),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(def),
        _ => def,
    }
}

/// 沙箱运行一条模拟 NapCat 消息，返回捕获到的机器人回复（不真正发往 NapCat）。
///
/// `data` 形如 `{"msg":"...","private":false,"group_id":123456,"user_id":10001,"dic":"<账号目录>"}`；
/// `dic` 为空时回退配置中的词库目录。发送动作经沙箱拦截，不做任何网络请求。
pub fn sandbox_run(data: &serde_json::Value) -> Result<serde_json::Value, String> {
    let msg = data.get("msg").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let private = data.get("private").and_then(|x| x.as_bool()).unwrap_or(false);
    let group_id = json_i64(data.get("group_id"), 123456);
    let user_id = json_i64(
        data.get("user_id").or_else(|| data.pointer("/user/id")),
        10001,
    );

    let mut cfg = config::load_napcat();
    if let Some(d) = data.get("dic").and_then(|x| x.as_str()) {
        if !d.trim().is_empty() {
            cfg.dic = d.trim().to_string();
        }
    }
    if cfg.dic.trim().is_empty() {
        return Err("词库路径不能为空（请传入 dic 或先在配置中设置 NapCat 词库）".to_string());
    }

    let sandbox = crate::qq::rt().sandbox_for("NapCat").ok_or("沙箱初始化失败")?;
    sandbox.clear();
    let bot = NapCatBot::new(cfg.api.clone(), cfg.secret.clone(), cfg.debug, Some(sandbox.clone()));

    let ev_json = serde_json::json!({
        "post_type": "message",
        "message_type": if private { "private" } else { "group" },
        "sub_type": "normal",
        "self_id": 10000,
        "user_id": user_id,
        "group_id": group_id,
        "message_id": crate::runtime::now_ms(),
        "raw_message": msg,
        "sender": { "user_id": user_id, "nickname": "测试用户", "card": "", "role": "member" },
        "message": []
    });
    let ev: NapCatEvent = serde_json::from_value(ev_json).map_err(|e| e.to_string())?;
    event::dispatch(&bot, &cfg, &ev);

    // 等待异步发送结束（与 QQ 沙箱一致），避免遗漏 `$调用 延迟$` 等延迟回复。
    crate::runtime::wait_sandbox_messages(&sandbox);

    let msgs: Vec<serde_json::Value> = sandbox
        .list()
        .into_iter()
        .map(|m| serde_json::json!({ "type": m.kind, "content": m.content, "msg_id": m.msg_id }))
        .collect();
    Ok(serde_json::json!({ "status": "ok", "messages": msgs }))
}

/// 面板 `napcat_status`：返回 NapCat 连接状态（连接、最近事件时间、最近错误）。
pub fn status_report() -> serde_json::Value {
    let cfg = config::load_napcat();
    let st = crate::runtime::status_get("NapCat");
    serde_json::json!({
        "status": "ok",
        "open": cfg.open,
        "path": cfg.path,
        "api": cfg.api,
        "running": rt().bot().is_some(),
        "connected": st.connected,
        "last_event_ms": st.last_event_ms,
        "events": st.events,
        "last_error": st.last_error,
        "last_error_ms": st.last_error_ms,
    })
}
