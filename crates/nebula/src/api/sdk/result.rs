//! v11 结构化执行结果与统一错误信封。
//!
//! 旧 `NebulaHostRun` / `NebulaHostDispatch*` 保留裸文本 / `NULL` 返回（兼容旧宿主）；
//! 新 `NebulaHost*Result` 始终返回一个 JSON 对象，包含 `ok` / `status` / `output` /
//! `error` / `error_info`，其中 `error_info` 与统一错误信封共用同一套 `ErrorValue` 字段。

use super::*;
use std::os::raw::c_void;
use std::sync::Arc;

use crate::runtime::core::value::{ErrorValue, Val, Value};

/// 执行结果的状态取值。
pub(super) const STATUS_OK: &str = "ok";
pub(super) const STATUS_ERROR: &str = "error";
pub(super) const STATUS_INVALID: &str = "invalid";

/// 结构化结果 JSON：成功 / 失败都带齐 ok、status、output、error、error_info 五个字段。
pub(super) fn result_json(
    ok: bool,
    status: &str,
    output: &str,
    error: Option<String>,
    error_info: Option<serde_json::Value>,
) -> String {
    let mut map = serde_json::Map::new();
    map.insert("ok".to_string(), serde_json::Value::Bool(ok));
    map.insert(
        "status".to_string(),
        serde_json::Value::String(status.to_string()),
    );
    map.insert(
        "output".to_string(),
        serde_json::Value::String(output.to_string()),
    );
    map.insert(
        "error".to_string(),
        error.map(serde_json::Value::String).unwrap_or(serde_json::Value::Null),
    );
    map.insert(
        "error_info".to_string(),
        error_info.unwrap_or(serde_json::Value::Null),
    );
    serde_json::to_string(&serde_json::Value::Object(map))
        .unwrap_or_else(|_| "{\"ok\":false,\"status\":\"error\",\"output\":\"\",\"error\":\"结果序列化失败\",\"error_info\":null}".to_string())
}

/// 成功结果。
pub(super) fn result_ok(output: String) -> String {
    result_json(true, STATUS_OK, &output, None, None)
}

/// 词库未捕获错误（ErrorValue）。
pub(super) fn result_error(output: String, ev: &ErrorValue) -> String {
    result_json(
        false,
        STATUS_ERROR,
        &output,
        Some(ev.text()),
        Some(crate::api::ffi::error_info_from_value(ev)),
    )
}

/// 参数 / 句柄无效等调用方错误（不涉及词库执行）。
pub(super) fn result_invalid(msg: impl Into<String>) -> String {
    let msg = msg.into();
    let info = serde_json::json!({ "类型": "参数", "信息": msg });
    result_json(false, STATUS_INVALID, "", Some(msg), Some(info))
}

/// 结构化结果 API 的 panic 兜底：panic 也返回带 status 的结构化错误。
fn guard_result<F: FnOnce() -> String>(f: F) -> *mut c_char {
    let out = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(s) => s,
        Err(_) => result_json(
            false,
            STATUS_ERROR,
            "",
            Some("内部异常：panic 已被捕获".to_string()),
            Some(serde_json::json!({ "类型": "运行时", "信息": "内部异常：panic 已被捕获" })),
        ),
    };
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 未捕获错误在输出里的标记：`[路径]函数(line:行)：错误文本`（严格模式后接调用栈）。
fn uncaught_marker_matches(output: &str, text: &str) -> bool {
    if text.is_empty() {
        return output.ends_with("：") && output.rfind("(line:").is_some();
    }
    let Some(idx) = output.rfind(text) else {
        return false;
    };
    let prefix = &output[..idx];
    prefix.ends_with(")：") && prefix.rfind("(line:").is_some()
}

/// 从执行帧的 `报错` 变量与输出文本判断是否有未捕获错误。
///
/// 被 `try` 捕获的错误也会把 `报错` 留在帧里，但不会写入未捕获标记；
/// 因此同时要求输出末尾出现 `[路径]函数(line:行)：错误文本` 才算未捕获。
pub(super) fn extract_uncaught_error(scope: &Val, output: &str) -> Option<Arc<ErrorValue>> {
    let Value::Error(ev) = scope.get("报错")? else {
        return None;
    };
    if uncaught_marker_matches(output, &ev.text()) {
        Some(ev)
    } else {
        None
    }
}

/// 用保留的执行帧运行词库，返回（输出, 未捕获错误）。
pub(super) fn run_with_error(dic: &NebulaDic, trigger: &str) -> (String, Option<Arc<ErrorValue>>) {
    let p = Val::arc();
    let output = crate::runtime::dict::runner::dic_run_with_p(dic, trigger, p.clone());
    let err = extract_uncaught_error(&p, &output);
    (output, err)
}

/// 用保留的执行帧分发事件；返回（输出, 未捕获错误），参数非法时返回 Err(原因)。
pub(super) fn dispatch_with_error(
    dic: &NebulaDic,
    event: &str,
    payload: &str,
    host_vars: Arc<HashMap<String, Value>>,
) -> std::result::Result<(String, Option<Arc<ErrorValue>>), String> {
    if event.is_empty() {
        return Err("事件名为空".to_string());
    }
    let vars = parse_event_payload(payload).ok_or_else(|| "payload 必须是 JSON 对象".to_string())?;
    let scope = Val::arc();
    scope.set_call_frame(true);
    for (k, v) in vars {
        scope.set(&k, Value::Str(v));
    }
    let p = scope.clone();
    let out = crate::runtime::core::value::with_host_vars(host_vars, || {
        crate::runtime::dict::runner::dic_run_event_with_p(dic, "事件", event, p)
    });
    let err = extract_uncaught_error(&scope, &out);
    Ok((out, err))
}

/// 运行主词库的结构化结果（JSON，见模块说明；用 `NebulaFreeString` 释放）。
///
/// 始终返回非空 JSON：`status` 为 `ok` / `error` / `invalid`；`error_info` 与错误信封同构。
#[no_mangle]
pub extern "C" fn NebulaHostRunResult(h: *mut c_void, trigger: *const c_char) -> *mut c_char {
    guard_result(|| {
        let (dic, host_vars) = {
            let Some(session) = host_session(h) else {
                return result_invalid("句柄无效");
            };
            let Some(dic) = session.dic.clone() else {
                return result_invalid("尚未编译主词库");
            };
            (dic, session.runtime_snapshot())
        };
        let trigger = unsafe { cstr(trigger) };
        let (output, err) =
            crate::runtime::core::value::with_host_vars(host_vars, || run_with_error(&dic, &trigger));
        match err {
            Some(ev) => result_error(output, &ev),
            None => result_ok(output),
        }
    })
}

/// 分发事件到主词库的结构化结果（JSON，同 [`NebulaHostRunResult`]）。
#[no_mangle]
pub extern "C" fn NebulaHostDispatchResult(
    h: *mut c_void,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    guard_result(|| {
        let (dic, host_vars) = {
            let Some(session) = host_session(h) else {
                return result_invalid("句柄无效");
            };
            let Some(dic) = session.dic.clone() else {
                return result_invalid("尚未编译主词库");
            };
            (dic, session.runtime_snapshot())
        };
        let event = unsafe { cstr(event) };
        let payload = unsafe { cstr(payload_json) };
        match dispatch_with_error(&dic, &event, &payload, host_vars) {
            Ok((output, Some(ev))) => result_error(output, &ev),
            Ok((output, None)) => result_ok(output),
            Err(msg) => result_invalid(msg),
        }
    })
}

/// 运行指定插件的结构化结果（JSON，同 [`NebulaHostRunResult`]）。
#[no_mangle]
pub extern "C" fn NebulaHostRunPluginResult(
    h: *mut c_void,
    id: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    guard_result(|| {
        let id = unsafe { cstr(id) };
        let (dic, host_vars) = {
            let Some(session) = host_session(h) else {
                return result_invalid("句柄无效");
            };
            let Some(plugin) = session.plugins.get(&id).cloned() else {
                return result_invalid(format!("插件不存在：{id}"));
            };
            (plugin.dic, session.runtime_snapshot())
        };
        let trigger = unsafe { cstr(trigger) };
        let (output, err) =
            crate::runtime::core::value::with_host_vars(host_vars, || run_with_error(&dic, &trigger));
        match err {
            Some(ev) => result_error(output, &ev),
            None => result_ok(output),
        }
    })
}

/// 向指定插件分发事件的结构化结果（JSON，同 [`NebulaHostRunResult`]）。
#[no_mangle]
pub extern "C" fn NebulaHostDispatchPluginResult(
    h: *mut c_void,
    id: *const c_char,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    guard_result(|| {
        let id = unsafe { cstr(id) };
        let (dic, host_vars) = {
            let Some(session) = host_session(h) else {
                return result_invalid("句柄无效");
            };
            let Some(plugin) = session.plugins.get(&id).cloned() else {
                return result_invalid(format!("插件不存在：{id}"));
            };
            (plugin.dic, session.runtime_snapshot())
        };
        let event = unsafe { cstr(event) };
        let payload = unsafe { cstr(payload_json) };
        match dispatch_with_error(&dic, &event, &payload, host_vars) {
            Ok((output, Some(ev))) => result_error(output, &ev),
            Ok((output, None)) => result_ok(output),
            Err(msg) => result_invalid(msg),
        }
    })
}
