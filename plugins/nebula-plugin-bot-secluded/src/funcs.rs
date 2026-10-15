//! Secluded 原生侧**不注册业务函数**；运行期数据经引擎**插件变量通道**
//! `$插件变量 secluded.xxx …$` 读取（注册见 `nebula_engine::funcs::register_value`）。
//!
//! 键一览（参数均不含键名）：
//!   - `secluded.账号`（无参）→ 当前消息的机器人账号（无上下文 → 空串）；
//!   - `secluded.图片`（无参）→ 当前消息图片直链列表 JSON（无上下文 → `[]`）；
//!   - `secluded.目录`（无参）→ 当前上下文所属词库目录（无上下文 → 空串）；
//!   - `secluded.启动群列表`（无参）→ 启动时缓存的群列表 JSON；
//!   - `secluded.纳秒`（无参）→ 当前时间的纳秒字符串（`ProgressPush` 用）；
//!   - `secluded.请求 <JSON体>` → 发送 `SendOicqMsg` 并等待响应，返回响应 `data` 文本；
//!   - `secluded.单向 <JSON体>` → 发送 `SendOicqMsg`（不等响应，失败仅日志）；
//!   - `secluded.日志 <命令> <内容>` → 发送控制台日志包（`PrintD/I/S/W/E`，`data` 为纯文本）；
//!   - `secluded.发文本 <类型> <目标> <文本> <账号>` → 发送混合文本消息（`±at=±/±img=±/±atMsg=±`）。

use std::cell::RefCell;
use std::sync::Arc;

use serde_json::{json, Value as JValue};

use nebula_engine::error::EngineError;
use nebula_engine::value::Value;

use crate::message::FnCtx;

fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

fn strv(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

// ===================== 线程局部当前消息上下文 =====================

thread_local! {
    /// 当前线程正在处理的 Secluded 消息上下文（每条消息词库运行时设置）。
    static CURRENT: RefCell<Option<Arc<FnCtx>>> = const { RefCell::new(None) };
}

/// 设置当前线程的消息上下文（词库执行前调用）。
pub fn set_current(ctx: Arc<FnCtx>) {
    CURRENT.with(|c| *c.borrow_mut() = Some(ctx));
}

/// 清除当前线程的消息上下文（词库执行后调用）。
pub fn clear_current() {
    CURRENT.with(|c| *c.borrow_mut() = None);
}

/// 读取当前线程的消息上下文（无上下文时 `None`）。
pub fn current() -> Option<Arc<FnCtx>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// 当前时间的纳秒字符串（`ProgressPush` 用）。
fn now_nanos() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_default()
}

// ===================== 注册 =====================

/// 幂等：注册全部「插件变量」提供者（插件 `init` 与词库执行路径都会调用）。
pub fn ensure() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(register_all);
}

fn register_all() {
    use nebula_engine::funcs::register_value;

    // ---------- 上下文相关（线程局部当前上下文） ----------
    register_value("secluded.账号", Arc::new(|_d, _a| {
        Ok(strv(current().map(|c| c.acct()).unwrap_or_default()))
    }));
    register_value("secluded.图片", Arc::new(|_d, _a| {
        Ok(strv(match current() {
            Some(c) => serde_json::to_string(&c.imgs).unwrap_or_else(|_| "[]".to_string()),
            None => "[]".to_string(),
        }))
    }));
    register_value("secluded.目录", Arc::new(|_d, _a| {
        Ok(strv(current().map(|c| c.file_path.clone()).unwrap_or_default()))
    }));

    // ---------- 进程级数据 ----------
    register_value("secluded.启动群列表", Arc::new(|_d, _a| {
        Ok(strv(crate::ws::startup_group_list()))
    }));
    register_value("secluded.纳秒", Arc::new(|_d, _a| Ok(strv(now_nanos()))));

    // ---------- WS 发送 ----------
    // 请求：`SendOicqMsg`（等待响应，返回响应 data 文本）。
    register_value("secluded.请求", Arc::new(|_d, a| {
        let body = a.first().cloned().unwrap_or_default();
        let data: JValue = serde_json::from_str(&body).map_err(|_| err("invalid json"))?;
        let seq = crate::ws::next_seq();
        let packet = json!({ "seq": seq, "cmd": "SendOicqMsg", "rsp": true, "data": data });
        match crate::ws::send_and_wait(&packet, seq) {
            Ok(rsp) => Ok(Value::Str(rsp.data_string())),
            Err(e) => Err(err(e)),
        }
    }));

    // 单向：`SendOicqMsg`（不等响应）。
    register_value("secluded.单向", Arc::new(|_d, a| {
        let body = a.first().cloned().unwrap_or_default();
        let data: JValue = serde_json::from_str(&body).map_err(|_| err("invalid json"))?;
        let packet =
            json!({ "seq": crate::ws::next_seq(), "cmd": "SendOicqMsg", "rsp": true, "data": data });
        crate::ws::send_raw_no_wait(&packet);
        Ok(Value::Str(String::new()))
    }));

    // 日志：控制台日志包（`data` 为纯文本，`rsp=false`）。
    register_value("secluded.日志", Arc::new(|_d, a| {
        let packet = json!({
            "seq": crate::ws::next_seq(),
            "cmd": a.first().cloned().unwrap_or_default(),
            "rsp": false,
            "data": a.get(1).cloned().unwrap_or_default(),
        });
        match crate::ws::send_raw(&packet) {
            Ok(()) => Ok(Value::Str(String::new())),
            Err(e) => Err(err(e)),
        }
    }));

    // 混合文本消息：`±at=±/±img=±/±atMsg=±` → `SendOicqMsg`。
    register_value("secluded.发文本", Arc::new(|_d, a| {
        let target_type = a.first().cloned().unwrap_or_default();
        let target_id = a.get(1).cloned().unwrap_or_default();
        let text = a.get(2).cloned().unwrap_or_default();
        let account = a.get(3).cloned().unwrap_or_default();
        match crate::message::send_text_with_account(&target_type, &target_id, &text, &account) {
            Ok(()) => Ok(Value::Str(String::new())),
            Err(e) => Err(err(e)),
        }
    }));
}
