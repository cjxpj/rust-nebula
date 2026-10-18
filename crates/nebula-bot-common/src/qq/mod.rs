//! QQ 官方开放平台机器人。

pub mod client;
pub mod config;
pub mod event;
pub mod runtime;
pub mod types;
pub mod ws;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::qq::client::QqBot;
use crate::qq::config::QqCfg;
use crate::qq::runtime::{get_status, Sandbox, SandboxMessage};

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
    /// 按配置登记全部已启用 QQ 账号（HTTP API 客户端 / 沙箱 / 面板状态）。
    ///
    /// `connect_ws` 为 `true` 时按 `WebSocket: true` 建立 WS 长连接；库模式传 `false`
    /// ——QQ 的 Webhook 回调与 WS 长连接已由库（库 `bot-qq`，资产内嵌在库加载器
    /// `plugins/nebula-plugin-dic-loader/assets/package/bot-qq/`，经 `$引入` 生效）接管，
    /// 原生只保留底层能力（`nebula-bot-dll` 自行建连长连接）。
    pub fn start_from_config(&self, log: bool, connect_ws: bool) {
        for cfg in config::load_qq() {
            if !cfg.open {
                continue;
            }
            let mut cfg = cfg;
            if !connect_ws {
                cfg.ws = false;
            }
            self.start_one(cfg, log);
        }
    }

    /// 启动单个账号（供 `start_from_config` 与运行期热重载复用）。
    ///
    /// 默认词库（`res/QQBot.n`）由词库库 `bot-qq` 的 `[f]_初始化` 生成，原生侧不再处理。
    pub fn start_one(&self, cfg: QqCfg, log: bool) {
        // 启动前校验：逐条打日志，缺失凭据时跳过建连（仍注册 bot 供沙箱使用）。
        for e in cfg.validate() {
            crate::qq::runtime::log(&format!("配置校验: {}", e));
        }
        let can_connect = !cfg.appid.trim().is_empty() && !cfg.secret.trim().is_empty();
        self.cfgs
            .lock()
            .unwrap()
            .insert(cfg.section.clone(), cfg.clone());
        // 实时账号不挂沙箱：挂上后所有回复都会被沙箱拦截、不会真正发往 QQ
        // （真实 bot 的沙箱恒为 None，仅面板沙箱测试临时设置）。
        let qq = QqBot::new(cfg.appid.clone(), cfg.secret.clone(), cfg.debug, None);
        self.bots
            .lock()
            .unwrap()
            .insert(cfg.section.clone(), qq.clone());
        if cfg.ws {
            if !can_connect {
                crate::qq::runtime::log(&format!(
                    "QQ 账号 {} 缺少 APPID/密钥，跳过 WebSocket 连接",
                    cfg.section
                ));
                return;
            }
            let stop = Arc::new(AtomicBool::new(false));
            self.stops
                .lock()
                .unwrap()
                .insert(cfg.section.clone(), stop.clone());
            ws::spawn(qq, cfg.clone(), stop);
            if log {
                crate::qq::runtime::log(&format!(
                    "已启动 QQ 账号 {} WebSocket（AppID={}）",
                    cfg.section, cfg.appid
                ));
            }
        } else if log {
            if cfg.path.trim().is_empty() {
                crate::qq::runtime::log(&format!(
                    "QQ 账号 {} 为 HTTP 回调模式但未配置访问路径，回调无法匹配",
                    cfg.section
                ));
            } else {
                crate::qq::runtime::log(&format!(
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
        crate::qq::runtime::status_reset(section);
    }

    /// 停止全部连接。
    pub fn stop(&self) {
        for section in self
            .bots
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
        {
            crate::qq::runtime::status_reset(&section);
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
        self.bots
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    pub fn sandbox_for(&self, section: &str) -> Option<Arc<Sandbox>> {
        if let Some(s) = self.sandboxes.lock().unwrap().get(section) {
            return Some(s.clone());
        }
        let s = Sandbox::new();
        self.sandboxes
            .lock()
            .unwrap()
            .insert(section.to_string(), s.clone());
        Some(s)
    }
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
    let user_id = if input.user_id.is_empty() {
        "sandbox_user".to_string()
    } else {
        input.user_id.clone()
    };
    let user_name = if input.user_name.is_empty() {
        "测试用户".to_string()
    } else {
        input.user_name.clone()
    };
    let group_id = if input.group_id.is_empty() {
        "sandbox_group".to_string()
    } else {
        input.group_id.clone()
    };
    let msg_id = format!("sandbox_{}", uuid::Uuid::new_v4().simple());
    let ref_id = if input.reply_id.is_empty() {
        msg_id.clone()
    } else {
        input.reply_id.clone()
    };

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

    let t = if input.private {
        "C2C_MESSAGE_CREATE"
    } else {
        "GROUP_MESSAGE_CREATE"
    };
    event::dispatch_ws(qq, cfg, t, &event, "");

    // 等待异步发送结束，避免遗漏 `$调用 延迟$` 等延迟回复。
    crate::qq::runtime::wait_sandbox_messages(sandbox);

    (msg_id, sandbox.list())
}

/// 沙箱运行一条模拟消息，返回捕获到的机器人回复（不真正发往 QQ）。
///
/// `data` 形如 `{"section":"QQ"|"dic":"<账号目录>","dic_file":"<单文件>","msg":"...",
/// "user":{"id":"..","name":".."},"private":false,"group_id":"..","reply_id":"..",
/// "images":["data:image/png;base64,.."]}`；`dic` 优先于 `section`。
/// 响应：`{"status":"ok","msg_id":..,"messages":[{"type","content","msg_id"}]}`。
pub fn sandbox_run(data: &serde_json::Value) -> Result<serde_json::Value, String> {
    let msg = data
        .get("msg")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let private = data
        .get("private")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let dic = data
        .get("dic")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let dic_file = data
        .get("dic_file")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let section = data
        .get("section")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let user_id = data
        .pointer("/user/id")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let user_name = data
        .pointer("/user/name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let group_id = data
        .get("group_id")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let reply_id = data
        .get("reply_id")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let images: Vec<String> = data
        .get("images")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let mut cfg = if !dic.is_empty() {
        let mut c = QqCfg::default();
        c.section = "sandbox".to_string();
        c.open = true;
        c.dic = dic;
        c
    } else if !section.is_empty() {
        rt().cfg_of(&section)
            .or_else(|| {
                crate::qq::config::load_qq()
                    .into_iter()
                    .find(|c| c.section == section)
            })
            .ok_or_else(|| format!("未找到 QQ 账号配置: {}", section))?
    } else {
        return Err("dic或section不能为空".to_string());
    };
    cfg.at_compat = data
        .get("at_compat")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    cfg.filter_slash = data
        .get("filter_slash")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    if !dic_file.is_empty() {
        cfg.dic_file = dic_file;
    }
    if cfg.dic.trim().is_empty() && cfg.dic_file.trim().is_empty() {
        return Err("词库路径不能为空".to_string());
    }

    let sandbox = rt().sandbox_for(&cfg.section).ok_or("沙箱初始化失败")?;
    let qq = QqBot::new(
        cfg.appid.clone(),
        cfg.secret.clone(),
        cfg.debug,
        Some(sandbox.clone()),
    );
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
    for c in crate::qq::config::load_qq() {
        if !sections.contains(&c.section) {
            sections.push(c.section);
        }
    }
    sections.sort();

    let mut instances = Vec::new();
    for section in &sections {
        let cfg = rt().cfg_of(section).or_else(|| {
            crate::qq::config::load_qq()
                .into_iter()
                .find(|c| c.section == *section)
        });
        let st = get_status(section);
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
