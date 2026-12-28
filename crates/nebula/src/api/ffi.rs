//! C ABI 公共部分：JSON 信封、C 字符串转换、panic 隔离与内存释放。

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::runtime::core::value::ErrorValue;

/// 成功信封：`{"ok":true,"data":...}`。
pub(crate) fn ok_env(data: serde_json::Value) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": true, "data": data }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// 从结构化错误值取出 `error_info` 对象（字段：类型 / 信息 / 位置 / 详情 / 堆栈 / 原因）。
pub(crate) fn error_info_from_value(ev: &ErrorValue) -> serde_json::Value {
    ev.to_json()
}

/// 带结构化 `error_info` 的错误信封：`{"ok":false,"error":"...","error_info":{...}}`。
pub(crate) fn err_env_with_info(msg: impl Into<String>, info: serde_json::Value) -> String {
    let msg = msg.into();
    serde_json::to_string(&serde_json::json!({
        "ok": false,
        "error": msg,
        "error_info": info,
    }))
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// 错误信封：`{"ok":false,"error":"...","error_info":{...}}`。
///
/// 纯字符串错误（非结构化 ErrorValue）统一归一为 `error_info = {"类型":"运行时","信息":...}`。
pub(crate) fn err_env(msg: impl Into<String>) -> String {
    let msg = msg.into();
    let info = serde_json::json!({ "类型": "运行时", "信息": msg.clone() });
    err_env_with_info(msg, info)
}

/// 读取 C 字符串：空指针返回空串，非法 UTF-8 做有损替换（不 panic）。
pub(crate) unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

/// 把 Rust String 转成由本库分配的 `*mut c_char`（内部 NUL 字节会被剔除）。
pub(crate) fn to_cstring(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => c.into_raw(),
        Err(e) => {
            let cleaned: Vec<u8> = e.into_vec().into_iter().filter(|b| *b != 0).collect();
            CString::new(cleaned)
                .unwrap_or_else(|_| CString::new("").expect("empty"))
                .into_raw()
        }
    }
}

/// 执行闭包并把 panic 转成错误信封，结果转为 C 字符串。
pub(crate) fn guard<F: FnOnce() -> String>(f: F) -> *mut c_char {
    let out = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(s) => s,
        Err(_) => err_env("内部异常：panic 已被捕获"),
    };
    to_cstring(out)
}

/// 释放本库返回的任意 C 字符串（宿主与 SDK 共用同一个分配器）。
#[no_mangle]
pub extern "C" fn NebulaFreeString(s: *mut c_char) {
    if !s.is_null() {
        unsafe {
            drop(CString::from_raw(s));
        }
    }
}
