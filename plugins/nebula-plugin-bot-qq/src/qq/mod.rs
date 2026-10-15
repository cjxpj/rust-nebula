//! QQ 官方开放平台机器人。

pub mod active;
pub mod client;
pub mod event;
pub mod funcs;
pub mod secret;
pub mod types;
pub mod ws;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nebula_engine::{HttpResponse, HttpRequest};

use crate::config::{self, QqCfg};
use crate::qq::client::QqBot;
use crate::qq::types::Payload;
use crate::runtime::{status_get, Sandbox, SandboxMessage};

/// QQ 运行时：管理全部账号客户端与连接。
#[derive(Default)]
pub struct QqRuntime {
    bots: Mutex<HashMap<String, Arc<QqBot>>>,
    cfgs: Mutex<HashMap<String, QqCfg>>,
    stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
    sandboxes: Mutex<HashMap<String, Arc<Sandbox>>>,
}

fn runtime() -> &'static QqRuntime {
    static R: OnceLock<QqRuntime> = OnceLock::new();
    R.get_or_init(QqRuntime::default)
}

/// 全局 QQ 运行时访问。
pub fn rt() -> &'static QqRuntime {
    runtime()
}

impl QqRuntime {
    /// 按配置启动全部已启用的 QQ 账号（WebSocket 模式建立长连接）。
    pub fn start_from_config(&self, log: bool) {
        for cfg in config::load_qq() {
            if !cfg.open {
                continue;
            }
            self.start_one(cfg, log, true);
        }
    }

    /// 启动单个账号（供 `start_from_config` 与运行期热重载复用）。
    ///
    /// `ensure_default_dic` 为 true 时首次初始化默认词库；
    /// 托管平台（DLL）模式下由平台自管词库目录，传 false 不创建。
    pub fn start_one(&self, cfg: QqCfg, log: bool, ensure_default_dic: bool) {
        // 启动前校验：逐条打日志，缺失凭据时跳过建连（仍注册 bot 供沙箱使用）。
        for e in cfg.validate() {
            crate::runtime::log(&format!("配置校验: {}", e));
        }
        // 首次初始化默认词库。
        if cfg.open && ensure_default_dic {
            crate::runtime::ensure_bot_dic(&cfg.dic, "dic/QQBot.n");
        }
        let can_connect = !cfg.appid.trim().is_empty() && !cfg.secret.trim().is_empty();
        self.cfgs.lock().unwrap().insert(cfg.section.clone(), cfg.clone());
        // 实时账号不挂沙箱：挂上后所有回复都会被沙箱拦截、不会真正发往 QQ
        // （真实 bot 的沙箱恒为 None，仅面板沙箱测试临时设置）。
        let qq = QqBot::new(cfg.appid.clone(), cfg.secret.clone(), cfg.debug, None);
        self.bots.lock().unwrap().insert(cfg.section.clone(), qq.clone());
        if cfg.ws {
            if !can_connect {
                crate::runtime::log(&format!(
                    "QQ 账号 {} 缺少 APPID/密钥，跳过 WebSocket 连接",
                    cfg.section
                ));
                return;
            }
            let stop = Arc::new(AtomicBool::new(false));
            self.stops.lock().unwrap().insert(cfg.section.clone(), stop.clone());
            ws::spawn(qq, cfg.clone(), stop);
            if log {
                crate::runtime::log(&format!(
                    "已启动 QQ 账号 {} WebSocket（AppID={}）",
                    cfg.section, cfg.appid
                ));
            }
        } else if log {
            if cfg.path.trim().is_empty() {
                crate::runtime::log(&format!(
                    "QQ 账号 {} 为 HTTP 回调模式但未配置访问路径，回调无法匹配",
                    cfg.section
                ));
            } else {
                crate::runtime::log(&format!(
                    "QQ 账号 {} 使用 HTTP 回调模式（访问路径={}）",
                    cfg.section, cfg.path
                ));
            }
        }
    }

    /// 停止单个账号的连接（不影响其它账号；供面板「移除 / 热重载」使用）。
    pub fn stop_account(&self, section: &str) {
        if let Some(stop) = self.stops.lock().unwrap().remove(section) {
            stop.store(true, Ordering::Relaxed);
        }
        self.bots.lock().unwrap().remove(section);
        self.cfgs.lock().unwrap().remove(section);
        crate::runtime::status_reset(section);
    }

    /// 停止全部连接。
    pub fn stop(&self) {
        for section in self.bots.lock().unwrap().keys().cloned().collect::<Vec<_>>() {
            crate::runtime::status_reset(&section);
        }
        for (_, stop) in self.stops.lock().unwrap().iter() {
            stop.store(true, Ordering::Relaxed);
        }
        self.stops.lock().unwrap().clear();
        self.bots.lock().unwrap().clear();
        self.cfgs.lock().unwrap().clear();
    }

    pub fn bot_of(&self, section: &str) -> Option<Arc<QqBot>> {
        self.bots.lock().unwrap().get(section).cloned()
    }

    pub fn cfg_of(&self, section: &str) -> Option<QqCfg> {
        self.cfgs.lock().unwrap().get(section).cloned()
    }

    /// 按回调路径查找账号（读取最新配置，覆盖未运行的账号）。
    pub fn cfg_by_path(&self, path: &str) -> Option<QqCfg> {
        let reqpath = path.trim_start_matches('/');
        // 已运行账号优先
        let running: Vec<QqCfg> = self.cfgs.lock().unwrap().values().cloned().collect();
        let cfg = running
            .into_iter()
            .chain(config::load_qq())
            .find(|c| !c.path.is_empty() && (reqpath == c.path || reqpath.ends_with(&format!("/{}", c.path))));
        cfg
    }

    /// 按 AppID 查找已启用账号。
    pub fn bot_by_appid(&self, appid: &str) -> Option<Arc<QqBot>> {
        if appid.is_empty() {
            return None;
        }
        for (_, qq) in self.bots.lock().unwrap().iter() {
            if qq.app_id == appid {
                return Some(qq.clone());
            }
        }
        None
    }

    /// 全部已启用账号（按节名）。
    pub fn all_bots(&self) -> Vec<(String, Arc<QqBot>)> {
        self.bots.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// 按节名排序的账号列表。
    pub fn sorted_bots(&self) -> Vec<Arc<QqBot>> {
        let mut keys: Vec<String> = self.bots.lock().unwrap().keys().cloned().collect();
        keys.sort();
        let guard = self.bots.lock().unwrap();
        keys.into_iter().filter_map(|k| guard.get(&k).cloned()).collect()
    }

    pub fn sandbox_for(&self, section: &str) -> Option<Arc<Sandbox>> {
        if let Some(s) = self.sandboxes.lock().unwrap().get(section) {
            return Some(s.clone());
        }
        let s = Sandbox::new();
        self.sandboxes.lock().unwrap().insert(section.to_string(), s.clone());
        Some(s)
    }
}

/// 处理 QQ 回调（HTTP 模式）。`op=13` 校验、`op=0` 消息推送。
pub fn handle_callback(path: &str, headers: &HashMap<String, String>, body: &[u8]) -> HttpResponse {
    let payload: Payload = match serde_json::from_slice(body) {
        Ok(p) => p,
        Err(_) => return HttpResponse::text("Bot ErrorData"),
    };
    let cfg = match rt().cfg_by_path(path) {
        Some(c) => c,
        None => return HttpResponse::text("Bot Post"),
    };

    // op=13：开放平台校验（无需签名校验）
    if payload.op == 13 {
        let data = payload.d.clone();
        let plain = data.get("plain_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let event_ts = data.get("event_ts").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if let Some(sign) = secret::generate_validation_result(&cfg.secret, &event_ts, &plain) {
            let mut resp = HttpResponse::text(sign);
            resp.content_type = "application/json".to_string();
            return resp;
        }
        return HttpResponse { status: 500, content_type: "text/plain".into(), body: b"sign failed".to_vec() };
    }

    // 其余：Webhook 签名校验
    let sig = header(headers, "x-signature-ed25519").unwrap_or_default();
    let ts = header(headers, "x-signature-timestamp").unwrap_or_default();
    if sig.is_empty() || ts.is_empty() {
        return HttpResponse { status: 403, content_type: "text/plain".into(), body: b"missing signature".to_vec() };
    }
    if !secret::verify_webhook_signature(&cfg.secret, &sig, &ts, body) {
        return HttpResponse { status: 403, content_type: "text/plain".into(), body: b"bad signature".to_vec() };
    }

    if payload.op == 0 {
        if let Some(qq) = rt().bot_of(&cfg.section) {
            event::dispatch_ws(&qq, &cfg, &payload.t, &payload.d, &payload.id);
        } else {
            // 未启动（纯回调模式）：临时构造客户端处理（真实回调同样不挂沙箱，回复需真正发出）。
            let qq = QqBot::new(cfg.appid.clone(), cfg.secret.clone(), cfg.debug, None);
            event::dispatch_ws(&qq, &cfg, &payload.t, &payload.d, &payload.id);
        }
    }
    HttpResponse::text("Bot Message")
}

fn header<'a>(headers: &'a HashMap<String, String>, key: &str) -> Option<String> {
    headers
        .get(key)
        .cloned()
        .or_else(|| headers.get(&key.to_uppercase()).cloned())
        .or_else(|| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.clone()))
}

/// 供 lib.rs 的 HTTP 路由使用（统一入口）。
pub fn callback_entry(req: &HttpRequest) -> HttpResponse {
    handle_callback(&req.path, &req.headers, &req.body)
}

/// 沙箱运行输入参数。
#[derive(Clone, Debug, Default)]
pub struct SandboxInput {
    pub msg: String,
    pub private: bool,
    pub user_id: String,
    pub user_name: String,
    pub group_id: String,
    pub reply_id: String,
    pub images: Vec<String>,
}

/// 在沙箱中运行一条模拟消息，返回 (入站消息 ID, 捕获到的机器人回复)。
///
/// 不发起任何网络请求：`qq` 必须携带 `sandbox`（发送动作被捕获）。
/// 该函数不依赖配置文件，便于单元测试直接调用。
pub fn run_sandbox(
    qq: &Arc<QqBot>,
    cfg: &QqCfg,
    sandbox: &Arc<Sandbox>,
    input: &SandboxInput,
) -> (String, Vec<SandboxMessage>) {
    sandbox.clear();
    let user_id = if input.user_id.is_empty() { "sandbox_user".to_string() } else { input.user_id.clone() };
    let user_name = if input.user_name.is_empty() { "测试用户".to_string() } else { input.user_name.clone() };
    let group_id = if input.group_id.is_empty() { "sandbox_group".to_string() } else { input.group_id.clone() };
    let msg_id = format!("sandbox_{}", uuid::Uuid::new_v4().simple());
    let ref_id = if input.reply_id.is_empty() { msg_id.clone() } else { input.reply_id.clone() };

    // 图片（data URL）转消息附件，供 $IMG$/IMG 词库函数读取。
    let mut attachments: Vec<serde_json::Value> = Vec::new();
    for img in &input.images {
        let s = img.trim();
        if let Some(rest) = s.strip_prefix("data:") {
            if let Some((meta, data_b64)) = rest.split_once(',') {
                if !data_b64.is_empty() {
                    let mime = meta.split(';').next().unwrap_or("image/png");
                    attachments.push(serde_json::json!({
                        "url": s, "content_type": mime, "content": data_b64
                    }));
                }
            }
        }
    }

    let event = serde_json::json!({
        "id": msg_id,
        "content": input.msg,
        "author": {
            "id": user_id, "username": user_name, "member_openid": user_id,
            "user_openid": user_id, "member_role": "owner"
        },
        "attachments": attachments,
        "group_openid": group_id,
        "group_id": group_id,
        "message_scene": { "ext": [format!("msg_idx={}", msg_id), format!("ref_msg_idx={}", ref_id)] }
    });

    let t = if input.private { "C2C_MESSAGE_CREATE" } else { "GROUP_MESSAGE_CREATE" };
    event::dispatch_ws(qq, cfg, t, &event, "");

    // 等待异步发送结束，避免遗漏 `$调用 延迟$` 等延迟回复。
    crate::runtime::wait_sandbox_messages(sandbox);

    (msg_id, sandbox.list())
}

/// 沙箱运行一条模拟消息，返回捕获到的机器人回复（不真正发往 QQ）。
///
/// `data` 形如 `{"section":"QQ"|"dic":"<账号目录>","dic_file":"<单文件>","msg":"...",
/// "user":{"id":"..","name":".."},"private":false,"group_id":"..","reply_id":"..",
/// "images":["data:image/png;base64,.."]}`；`dic` 优先于 `section`。
/// 响应：`{"status":"ok","msg_id":..,"messages":[{"type","content","msg_id"}]}`。
pub fn sandbox_run(data: &serde_json::Value) -> Result<serde_json::Value, String> {
    let msg = data.get("msg").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let private = data.get("private").and_then(|x| x.as_bool()).unwrap_or(false);
    let dic = data.get("dic").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let dic_file = data.get("dic_file").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let section = data.get("section").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let user_id = data.pointer("/user/id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let user_name = data.pointer("/user/name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let group_id = data.get("group_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let reply_id = data.get("reply_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let images: Vec<String> = data
        .get("images")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();

    let mut cfg = if !dic.is_empty() {
        let mut c = QqCfg::default();
        c.section = "sandbox".to_string();
        c.open = true;
        c.dic = dic;
        c
    } else if !section.is_empty() {
        rt()
            .cfg_of(&section)
            .or_else(|| config::load_qq().into_iter().find(|c| c.section == section))
            .ok_or_else(|| format!("未找到 QQ 账号配置: {}", section))?
    } else {
        return Err("dic或section不能为空".to_string());
    };
    cfg.at_compat = data.get("at_compat").and_then(|x| x.as_bool()).unwrap_or(true);
    cfg.filter_slash = data.get("filter_slash").and_then(|x| x.as_bool()).unwrap_or(true);
    if !dic_file.is_empty() {
        cfg.dic_file = dic_file;
    }
    if cfg.dic.trim().is_empty() && cfg.dic_file.trim().is_empty() {
        return Err("词库路径不能为空".to_string());
    }

    let sandbox = rt().sandbox_for(&cfg.section).ok_or("沙箱初始化失败")?;
    let qq = QqBot::new(cfg.appid.clone(), cfg.secret.clone(), cfg.debug, Some(sandbox.clone()));
    let input = SandboxInput {
        msg,
        private,
        user_id,
        user_name,
        group_id,
        reply_id,
        images,
    };
    let (msg_id, messages) = run_sandbox(&qq, &cfg, &sandbox, &input);

    let msgs: Vec<serde_json::Value> = messages
        .into_iter()
        .map(|m| serde_json::json!({ "type": m.kind, "content": m.content, "msg_id": m.msg_id }))
        .collect();
    Ok(serde_json::json!({ "status": "ok", "msg_id": msg_id, "messages": msgs }))
}

/// 面板 `qq_status`：返回全部 QQ 账号的连接状态（连接、最近事件时间、最近错误）。
pub fn status_report() -> serde_json::Value {
    let mut sections: Vec<String> = Vec::new();
    for (s, _) in rt().all_bots() {
        if !sections.contains(&s) {
            sections.push(s);
        }
    }
    for c in config::load_qq() {
        if !sections.contains(&c.section) {
            sections.push(c.section);
        }
    }
    sections.sort();

    let mut instances = Vec::new();
    for section in &sections {
        let cfg = rt().cfg_of(section).or_else(|| config::load_qq().into_iter().find(|c| c.section == *section));
        let st = status_get(section);
        let (open, ws, path, appid, dic) = match &cfg {
            Some(c) => (c.open, c.ws, c.path.clone(), c.appid.clone(), c.dic.clone()),
            None => (false, false, String::new(), String::new(), String::new()),
        };
        instances.push(serde_json::json!({
            "section": section,
            "open": open,
            "ws": ws,
            "path": path,
            "appid": appid,
            "dic": dic,
            "running": rt().bot_of(section).is_some(),
            "connected": st.connected,
            "last_event_ms": st.last_event_ms,
            "events": st.events,
            "last_error": st.last_error,
            "last_error_ms": st.last_error_ms,
        }));
    }
    serde_json::json!({ "status": "ok", "instances": instances })
}

