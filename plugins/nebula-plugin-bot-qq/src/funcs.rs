//! 机器人原生侧**不注册业务函数**：业务全部由词库实现（`assets/lib/机器人.n`）。
//!
//! 原生侧只把「词库拿不到」的运行期数据经引擎**插件变量通道**暴露出来，
//! 词库统一用 `$插件变量 <键> [参数…]$` 读取（注册见 `nebula_engine::funcs::register_value`）。
//!
//! 键一览：
//!   - `qq.平台` → `qq` / `napcat` / 空串（当前上下文所属平台）；
//!   - `qq.上下文` → 当前上下文 JSON（平台/来源/群号/频道/频道私信/用户/成员/私聊用户/消息ID/AppID/机器人/附件）；
//!   - `qq.事件ID` → 消费并返回当前上下文的被动回复事件 ID（一次性）；
//!   - `qq.令牌 <AppID>` → 该账号的 access_token（插件负责获取与刷新，词库不接触密钥）；
//!   - `qq.序列 <AppID>` → 下一个 `msg_seq`（AppID 为空时取当前上下文账号）；
//!   - `qq.图片 <图片源>` → 图片数据的 data URL（空源 → 空串）；
//!   - `qq.沙箱 <类型> <内容> <消息ID>` → 记录到沙箱（有沙箱返回 `true`，否则 `false`）；
//!   - `qq.沙箱图 <数据URL> <正文> <消息ID>` → 按图片方式记录到沙箱（同上返回）；
//!   - `qq.账号列表` → 已启用账号数组 `[{name,appid,path,remark}]`（按节名排序）；
//!   - `qq.已启用 <AppID>` → `true` / `false`；
//!   - `qq.时间 <偏移秒>` → 本地时区 RFC3339 时间（now + 偏移秒）；
//!   - `qq.设置状态 <码>` → 设置交互事件返回码。
//!
//! NapCat 侧无任何值项：动作调用由词库经引擎内置 `$访问POST$` 直连 HTTP API。

use std::sync::Arc;

use base64::Engine;
use nebula_engine::error::EngineError;
use nebula_engine::inputs::DicInputs;
use nebula_engine::value::Value;
use serde_json::{json, Value as Json};

use crate::qq::client::{data_url, QqBot};
use crate::runtime::{ctx_from_inputs, Platform};

fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

fn strv(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

fn platform_of(c: &crate::runtime::BotCtx) -> &'static str {
    match c.platform {
        Platform::Qq => "qq",
        Platform::NapCat => "napcat",
    }
}

/// 解析图片参数为字节：空串 → `None`；否则按 data URL / http(s) / 本地文件 / base64 / 原文兜底。
fn image_arg(arg: &str) -> Option<Vec<u8>> {
    let a = arg.trim();
    if a.is_empty() {
        return None;
    }
    if let Some(b) = crate::runtime::resolve_image(a) {
        return Some(b);
    }
    if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(a) {
        if !b.is_empty() {
            return Some(b);
        }
    }
    Some(a.as_bytes().to_vec())
}

/// 上下文 JSON（键与词库侧约定一致）。
fn ctx_json(c: &crate::runtime::BotCtx) -> Json {
    let atts: Vec<Json> = serde_json::from_str(&c.attachments_json).unwrap_or_default();
    json!({
        "平台": platform_of(c),
        "来源": c.source,
        "群号": c.group_openid,
        "频道": c.channel_id,
        "频道私信": c.dm_target,
        "用户": c.user_openid,
        "成员": c.member_openid,
        "私聊用户": c.private_user_id,
        "消息ID": c.msg_id,
        "AppID": c.app_id,
        "机器人": c.robot,
        "附件": atts,
    })
}

/// 取「按 AppID 或当前上下文」的 QQ 客户端。
fn bot_of(d: &mut DicInputs, appid: &str) -> Option<Arc<QqBot>> {
    if appid.is_empty() {
        ctx_from_inputs(d).and_then(|c| c.qq.clone())
    } else {
        crate::qq::rt().bot_by_appid(appid)
    }
}

/// 幂等：注册全部「插件变量」提供者（插件 `init` 与词库执行路径都会调用）。
pub fn ensure() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(register_all);
}

fn register_all() {
    use nebula_engine::funcs::register_value;

    // ---------- 上下文 ----------
    register_value("qq.平台", Arc::new(|d, _a| {
        Ok(strv(ctx_from_inputs(d).map(|c| platform_of(&c)).unwrap_or("")))
    }));
    register_value("qq.上下文", Arc::new(|d, _a| {
        Ok(strv(match ctx_from_inputs(d) {
            Some(c) => ctx_json(&c).to_string(),
            None => "{}".to_string(),
        }))
    }));
    register_value("qq.事件ID", Arc::new(|d, _a| {
        Ok(strv(ctx_from_inputs(d).map(|c| c.consume_event_id()).unwrap_or_default()))
    }));
    register_value("qq.设置状态", Arc::new(|d, a| {
        let code: i64 = a.first().map(|s| s.trim().parse().unwrap_or(0)).unwrap_or(0);
        if let Some(c) = ctx_from_inputs(d) {
            c.interaction_code.store(code, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(strv(""))
    }));

    // ---------- 账号与令牌 ----------
    register_value("qq.令牌", Arc::new(|d, a| {
        let appid = a.first().map(|s| s.as_str()).unwrap_or("");
        let bot = bot_of(d, appid).ok_or_else(|| err("QQBot未启用或未配置"))?;
        bot.ensure_token().map(strv).map_err(err)
    }));
    register_value("qq.序列", Arc::new(|d, a| {
        let appid = a.first().map(|s| s.as_str()).unwrap_or("");
        match bot_of(d, appid) {
            Some(b) => Ok(strv(b.next_seq().to_string())),
            None => Err(err("QQBot未启用或未配置")),
        }
    }));
    register_value("qq.已启用", Arc::new(|_d, a| {
        let appid = a.first().map(|s| s.as_str()).unwrap_or("");
        let ok = !appid.is_empty() && crate::qq::rt().bot_by_appid(appid).is_some();
        Ok(strv(if ok { "true" } else { "false" }))
    }));
    register_value("qq.账号列表", Arc::new(|_d, _a| {
        let mut out: Vec<Json> = Vec::new();
        for (section, b) in crate::qq::rt().all_bots() {
            if let Some(c) = crate::qq::rt().cfg_of(&section) {
                if c.open {
                    out.push(json!({
                        "name": section,
                        "appid": b.app_id,
                        "path": format!("/{}", c.path),
                        "remark": c.remark,
                    }));
                }
            }
        }
        out.sort_by(|a, b| {
            let sa = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
            let sb = b.get("name").and_then(|x| x.as_str()).unwrap_or("");
            sa.cmp(sb)
        });
        Ok(strv(Json::Array(out).to_string()))
    }));

    // ---------- 时间 / 图片 ----------
    register_value("qq.时间", Arc::new(|_d, a| {
        let sec: i64 = a.first().map(|s| s.trim().parse().unwrap_or(0)).unwrap_or(0);
        let t = chrono::Local::now() + chrono::Duration::seconds(sec);
        Ok(strv(t.to_rfc3339()))
    }));
    register_value("qq.图片", Arc::new(|_d, a| {
        let src = a.first().map(|s| s.as_str()).unwrap_or("");
        Ok(strv(match image_arg(src) {
            Some(b) => data_url(&b),
            None => String::new(),
        }))
    }));

    // ---------- 沙箱 ----------
    // `napcat.沙箱发送 <动作> <参数JSON>`：面板「机器人测试」沙箱下拦截 NapCat 发送类动作
    // （`send_group_msg` / `send_private_msg`），把消息段捕获进沙箱并返回 `true`（非沙箱返回 `false`）。
    register_value("napcat.沙箱发送", Arc::new(|d, a| {
        let action = a.first().cloned().unwrap_or_default();
        if action != "send_group_msg" && action != "send_private_msg" {
            return Ok(strv("false"));
        }
        let Some(c) = ctx_from_inputs(d) else {
            return Ok(strv("false"));
        };
        let Some(bot) = c.napcat.clone() else {
            return Ok(strv("false"));
        };
        let Some(sb) = &bot.sandbox else {
            return Ok(strv("false"));
        };
        let params: Json = serde_json::from_str(&a.get(1).cloned().unwrap_or_default())
            .unwrap_or_else(|_| json!({}));
        crate::napcat::client::capture_segments(sb, params.get("message").unwrap_or(&Json::Null));
        Ok(strv("true"))
    }));
    register_value("qq.沙箱", Arc::new(|d, a| {
        let Some(c) = ctx_from_inputs(d) else {
            return Ok(strv("false"));
        };
        let Some(sb) = &c.sandbox else {
            return Ok(strv("false"));
        };
        let kind = a.first().map(|s| s.as_str()).unwrap_or("");
        let mut content = a.get(1).cloned().unwrap_or_default();
        if kind == "text" {
            content = content.trim_start_matches(['\n', '\r']).to_string();
        }
        sb.add(kind, content, a.get(2).cloned().unwrap_or_default());
        Ok(strv("true"))
    }));
    register_value("qq.沙箱图", Arc::new(|d, a| {
        let Some(c) = ctx_from_inputs(d) else {
            return Ok(strv("false"));
        };
        let Some(sb) = &c.sandbox else {
            return Ok(strv("false"));
        };
        let id = a.get(2).cloned().unwrap_or_default();
        sb.add("image", a.first().cloned().unwrap_or_default(), id.clone());
        let caption = a.get(1).cloned().unwrap_or_default().trim_start_matches(['\n', '\r']).to_string();
        if !caption.is_empty() {
            sb.add("text", caption, id);
        }
        Ok(strv("true"))
    }));
}
