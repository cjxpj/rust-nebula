//! C ABI 公共部分：JSON 信封、C 字符串转换、panic 隔离与内存释放。
//!
//! 宿主（`host`）与引擎 SDK（`sdk`）共用这里的 `guard` / `cstr` / 信封函数，
//! `NebulaFreeString` 全库只导出一次。

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// 成功信封：`{"ok":true,"data":...}`。
pub(crate) fn ok_env(data: serde_json::Value) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": true, "data": data }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// 错误信封：`{"ok":false,"error":"..."}`。
pub(crate) fn err_env(msg: impl Into<String>) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": false, "error": msg.into() }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

/// 读取 C 字符串：空指针返回空串，非法 UTF-8 做有损替换（不 panic）。
pub(crate) unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

/// 把 Rust String 转成由本库分配的 `*mut c_char`（内部 NUL 字节会被剔除）。
fn to_cstring(s: String) -> *mut c_char {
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
