use super::*;
use crate::api::ffi::NebulaFreeString;

fn to_str(p: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    NebulaFreeString(p);
    s
}

#[test]
fn version_envelope() {
    let s = to_str(NebulaVersion());
    assert!(s.contains("\"ok\":true"), "{s}");
    assert!(s.contains(VERSION), "{s}");
}

#[test]
fn dic_run_roundtrip() {
    let path = CString::new("test.n").unwrap();
    let content = CString::new("名字:世界\n\n[f]main\n你好，%名字%！").unwrap();
    let trigger = CString::new("main").unwrap();
    let out = to_str(NebulaDicRun(
        path.as_ptr(),
        content.as_ptr(),
        trigger.as_ptr(),
    ));
    assert!(out.contains("\"ok\":true"), "{out}");
    assert!(out.contains("你好，世界！"), "{out}");
}

#[test]
fn dic_run_private_runs_internal() {
    let path = CString::new("test.n").unwrap();
    let content = CString::new("\n[内部]延迟\n迟到的消息\n").unwrap();
    let trigger = CString::new("延迟").unwrap();
    let out = to_str(NebulaDicRunPrivate(
        path.as_ptr(),
        content.as_ptr(),
        trigger.as_ptr(),
    ));
    assert!(out.contains("\"ok\":true"), "{out}");
    assert!(out.contains("迟到的消息"), "{out}");
}

#[test]
fn sandbox_scan_flags_blocked() {
    let content = CString::new("$设置工作目录 x$\n正常行").unwrap();
    let out = to_str(NebulaSandboxScan(content.as_ptr()));
    assert!(out.contains("设置工作目录"), "{out}");
}

#[test]
fn null_pointers_are_safe() {
    let out = to_str(NebulaDicRun(
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    ));
    assert!(out.contains("\"ok\":true"), "{out}");
}

/// 宿主回调示例：返回 {"ok":true,"data":"<name> <argsJson>"}（内存由 malloc 分配）。
extern "C" fn host_echo(name: *const c_char, args_json: *const c_char) -> *mut c_char {
    let n = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    let a = unsafe { CStr::from_ptr(args_json) }
        .to_string_lossy()
        .into_owned();
    let c = CString::new(format!("{{\"ok\":true,\"data\":\"{n} {a}\"}}")).unwrap();
    let bytes = c.as_bytes_with_nul();
    unsafe {
        let p = libc::malloc(bytes.len()) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        p as *mut c_char
    }
}

#[test]
fn inject_func_bridges_to_host() {
    let name = CString::new("宿主测试").unwrap();
    let r = to_str(NebulaInjectFunc(name.as_ptr(), 1, false, host_echo));
    assert!(r.contains("\"ok\":true"), "{r}");

    let path = CString::new("t.n").unwrap();
    let content = CString::new("\n[f]main\n$宿主测试 你好$\n").unwrap();
    let trigger = CString::new("main").unwrap();
    let out = to_str(NebulaDicRun(
        path.as_ptr(),
        content.as_ptr(),
        trigger.as_ptr(),
    ));
    assert!(out.contains("\"ok\":true"), "{out}");
    assert!(out.contains("宿主测试"), "{out}");
    assert!(out.contains("你好"), "{out}");

    let r = to_str(NebulaRemoveFunc(name.as_ptr()));
    assert!(r.contains("\"ok\":true"), "{r}");
}
