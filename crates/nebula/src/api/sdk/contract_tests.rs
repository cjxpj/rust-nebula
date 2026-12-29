//! FFI 规范契约测试：版本握手、错误信封、结构化结果、溢出状态、会话隔离与重入。

use super::host_abi_tests::HOST_SERIAL;
use super::*;
use std::ffi::CString;
use std::os::raw::c_void;
use std::sync::{Arc, Barrier};

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take_str(p: *mut c_char) -> String {
    assert!(!p.is_null(), "返回空指针");
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    crate::api::ffi::NebulaFreeString(p);
    s
}

fn take_json(p: *mut c_char) -> serde_json::Value {
    serde_json::from_str(&take_str(p)).expect("应返回合法 JSON")
}

fn serial() -> std::sync::MutexGuard<'static, ()> {
    HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// 带标记的回调：把 user 当编号写进结果（snprintf 式返回完整所需长度）。
unsafe extern "C" fn tagged(
    user: *mut c_void,
    args: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let text = CStr::from_ptr(args).to_string_lossy();
    let reply = format!("{}:{text}", user as usize);
    let b = reply.as_bytes();
    let n = b.len().min(cap as usize - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
    *out.add(n) = 0;
    b.len() as c_longlong
}

/// 溢出回调：写满 cap-1 并返回完整所需长度（>= cap）。
unsafe extern "C" fn overflow_required(
    _user: *mut c_void,
    _args: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let n = (cap as usize).saturating_sub(1);
    std::ptr::write_bytes(out as *mut u8, b'x', n);
    *out.add(n) = 0;
    (n + 100) as c_longlong
}

/// 显式溢出回调：直接返回 -2。
unsafe extern "C" fn overflow_minus2(
    _user: *mut c_void,
    _args: *const c_char,
    _out: *mut c_char,
    _cap: c_longlong,
) -> c_longlong {
    HOST_CB_OVERFLOW
}

/// 在回调里尝试修改同一会话：必须被拒绝（返回 -1）。
unsafe extern "C" fn reenter_mutate(
    user: *mut c_void,
    _args: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let cls = cs("注入");
    let name = cs("新方法");
    let rc = NebulaHostRegisterMethod(
        user,
        cls.as_ptr(),
        name.as_ptr(),
        Some(tagged),
        std::ptr::null_mut(),
    );
    let reply = format!("rc={rc}");
    let b = reply.as_bytes();
    let n = b.len().min(cap as usize - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
    *out.add(n) = 0;
    b.len() as c_longlong
}

/// 在回调里重入同一会话的 Run（只读 / 运行类 API 允许）。
unsafe extern "C" fn reenter_run(
    user: *mut c_void,
    _args: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let trigger = cs("内层");
    let raw = NebulaHostRun(user, trigger.as_ptr());
    let inner = if raw.is_null() {
        "NULL".to_string()
    } else {
        let s = CStr::from_ptr(raw).to_string_lossy().into_owned();
        crate::api::ffi::NebulaFreeString(raw);
        s
    };
    let reply = format!("inner={inner}");
    let b = reply.as_bytes();
    let n = b.len().min(cap as usize - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
    *out.add(n) = 0;
    b.len() as c_longlong
}

/// 注入 func 用的最小宿主函数：返回 malloc 分配的 JSON 信封文本。
extern "C" fn cap_host_func(_name: *const c_char, _args: *const c_char) -> *mut c_char {
    let c = CString::new("{\"ok\":true,\"data\":\"ok\"}").unwrap();
    let bytes = c.as_bytes_with_nul();
    unsafe {
        let p = libc::malloc(bytes.len()) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        p as *mut c_char
    }
}

/// ABI 握手信息字段完整，且与头文件 / 规范文档声明的版本一致。
#[test]
fn abi_info_has_required_fields_and_matches_docs() {
    let env = take_json(NebulaAbiInfo());
    assert_eq!(env["ok"], true, "{env}");
    let info = &env["data"];
    assert_eq!(info["engineVersion"], serde_json::json!(crate::VERSION));
    assert_eq!(info["adapterVersion"], serde_json::json!(crate::LIB_ADAPTER_VERSION));
    assert_eq!(info["abiVersion"], serde_json::json!(NEBULA_ABI_VERSION));
    assert_eq!(info["hostAbiVersion"], serde_json::json!(NEBULA_HOST_ABI_VERSION));
    let gens = info["symbolGenerations"].as_array().expect("symbolGenerations 是数组");
    assert!(gens.iter().any(|g| g.as_str() == Some("v9")), "{info}");
    assert!(gens.iter().any(|g| g.as_str() == Some("v10")), "{info}");
    assert!(gens.iter().any(|g| g.as_str() == Some("v11")), "{info}");
    assert!(info["features"].is_array(), "{info}");
    assert_eq!(info["platform"]["os"], std::env::consts::OS);
    assert_eq!(info["platform"]["arch"], std::env::consts::ARCH);
    assert_eq!(
        info["platform"]["pointerBytes"],
        serde_json::json!(std::mem::size_of::<usize>())
    );
    assert_eq!(
        info["bufferLimits"]["callbackOutCapDefault"],
        serde_json::json!(HOST_OUT_CAP)
    );
    assert_eq!(
        info["bufferLimits"]["callbackOutCapMin"],
        serde_json::json!(HOST_OUT_CAP_MIN)
    );
    assert_eq!(
        info["bufferLimits"]["callbackOutCapMax"],
        serde_json::json!(HOST_OUT_CAP_MAX)
    );

    // 头文件与文档必须与常量同步（F0 的“头文件与文档一致”门禁）。
    let header = include_str!("../../../include/nebula.h");
    let docs = include_str!("../../../docs/ffi.md");
    assert!(
        header.contains(&format!("#define NEBULA_ABI_VERSION {}u", NEBULA_ABI_VERSION)),
        "头文件缺少 NEBULA_ABI_VERSION"
    );
    assert!(
        header.contains(&format!(
            "#define NEBULA_HOST_ABI_VERSION {}u",
            NEBULA_HOST_ABI_VERSION
        )),
        "头文件缺少 NEBULA_HOST_ABI_VERSION"
    );
    for sym in [
        "NebulaAbiInfo",
        "NebulaHostRunResult",
        "NebulaHostDispatchResult",
        "NebulaHostRunPluginResult",
        "NebulaHostDispatchPluginResult",
        "NebulaHostSetMethodCaps",
        "NebulaHostGetMethodCaps",
        "NebulaSetInjectFuncCaps",
        "NebulaGetInjectFuncCaps",
        "NebulaHostRegisterMethodEx",
        "NebulaHostCallFunc",
        "NebulaHostCallFuncPlugin",
        "NebulaHostRunSection",
        "NebulaPollEvent",
    ] {
        assert!(header.contains(sym), "头文件缺少导出声明 {sym}");
        assert!(docs.contains(sym), "ffi.md 缺少符号说明 {sym}");
    }
    assert!(
        docs.contains(&format!("`NEBULA_ABI_VERSION` = {}", NEBULA_ABI_VERSION))
            || docs.contains(&NEBULA_ABI_VERSION.to_string()),
        "ffi.md 未写明 ABI 版本"
    );
    assert!(docs.contains("error_info"), "ffi.md 未写明 error_info 错误信封");
    assert!(docs.contains("NebulaPollEvent") && docs.contains("废弃"), "ffi.md 未标注 PollEvent 废弃");
}

/// 统一错误信封带 `error_info`，旧字符串错误归一为「运行时」。
#[test]
fn error_envelope_includes_error_info() {
    let _g = serial();
    // 空函数名触发 err_env 字符串错误。
    let name = cs("");
    let env = take_json(NebulaInjectFunc(name.as_ptr(), 0, false, cap_host_func));
    assert_eq!(env["ok"], false, "{env}");
    assert!(env["error"].as_str().unwrap().contains("函数名"), "{env}");
    assert_eq!(env["error_info"]["类型"], "运行时", "{env}");
    assert_eq!(env["error_info"]["信息"], env["error"], "{env}");

    // 初始化配置 JSON 非法同样走统一错误信封。
    let bad = cs("{not json");
    let env = take_json(NebulaInit(bad.as_ptr()));
    assert_eq!(env["ok"], false, "{env}");
    assert!(env["error_info"]["信息"].is_string(), "{env}");
}

/// 结构化 Run：成功 / 未捕获错误 / 被 try 捕获（不得误报错误） / 无效参数。
#[test]
fn structured_run_result_reports_ok_error_and_caught() {
    let _g = serial();
    let h = NebulaHostCreate(std::ptr::null());
    let path = cs("result.n");
    let text = cs("\n[f]main\n成功输出\n\n[f]另\n$抛出 业务 库存不足 {\"商品\":\"A\"}$\n\n[f]捕获\ntry=错:\n    $抛出 业务 临时失败$\n结尾\n已处理=%错.信息%\n");
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

    let ok = take_json(NebulaHostRunResult(h, cs("main").as_ptr()));
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["status"], "ok", "{ok}");
    assert_eq!(ok["output"], "成功输出", "{ok}");
    assert!(ok["error"].is_null(), "{ok}");
    assert!(ok["error_info"].is_null(), "{ok}");

    let bad = take_json(NebulaHostRunResult(h, cs("另").as_ptr()));
    assert_eq!(bad["ok"], false, "{bad}");
    assert_eq!(bad["status"], "error", "{bad}");
    assert_eq!(bad["error_info"]["类型"], "业务", "{bad}");
    assert_eq!(bad["error_info"]["信息"], "库存不足", "{bad}");
    assert_eq!(bad["error_info"]["详情"]["商品"], "A", "{bad}");
    assert!(bad["error"].as_str().unwrap().contains("库存不足"), "{bad}");
    assert!(
        bad["output"].as_str().unwrap().contains("库存不足"),
        "旧输出文本应保留在 output：{bad}"
    );
    assert!(
        bad["error_info"]["位置"].as_str().unwrap_or_default().contains("result.n"),
        "错误位置应带词库路径：{bad}"
    );

    // try 捕获后继续执行：不能因为帧里残留 `报错` 误判为失败。
    let caught = take_json(NebulaHostRunResult(h, cs("捕获").as_ptr()));
    assert_eq!(caught["ok"], true, "{caught}");
    assert_eq!(caught["status"], "ok", "{caught}");
    assert!(
        caught["output"].as_str().unwrap().contains("已处理=临时失败"),
        "{caught}"
    );

    // 未编译 / 坏句柄返回 invalid 而不是 NULL。
    let fresh = NebulaHostCreate(std::ptr::null());
    let invalid = take_json(NebulaHostRunResult(fresh, cs("main").as_ptr()));
    assert_eq!(invalid["status"], "invalid", "{invalid}");
    assert_eq!(invalid["ok"], false, "{invalid}");
    let bad_handle = take_json(NebulaHostRunResult(std::ptr::null_mut(), cs("main").as_ptr()));
    assert_eq!(bad_handle["status"], "invalid", "{bad_handle}");

    NebulaHostDestroy(fresh);
    NebulaHostDestroy(h);
}

/// 结构化 Dispatch：正常事件、脚本错误、坏 payload / 空事件名。
#[test]
fn structured_dispatch_result_reports_error_and_invalid() {
    let _g = serial();
    let h = NebulaHostCreate(std::ptr::null());
    let path = cs("evt_result.n");
    let text = cs("\n[事件]到货\n收到%名字%\n\n[事件]缺货\n$抛出 业务 无库存$\n");
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

    let ok = take_json(NebulaHostDispatchResult(
        h,
        cs("到货").as_ptr(),
        cs("{\"名字\":\"小明\"}").as_ptr(),
    ));
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["status"], "ok", "{ok}");
    assert_eq!(ok["output"], "收到小明", "{ok}");

    let bad = take_json(NebulaHostDispatchResult(
        h,
        cs("缺货").as_ptr(),
        cs("{}").as_ptr(),
    ));
    assert_eq!(bad["ok"], false, "{bad}");
    assert_eq!(bad["status"], "error", "{bad}");
    assert_eq!(bad["error_info"]["类型"], "业务", "{bad}");
    assert_eq!(bad["error_info"]["信息"], "无库存", "{bad}");

    let invalid = take_json(NebulaHostDispatchResult(
        h,
        cs("到货").as_ptr(),
        cs("[1,2]").as_ptr(),
    ));
    assert_eq!(invalid["ok"], false, "{invalid}");
    assert_eq!(invalid["status"], "invalid", "{invalid}");
    assert!(invalid["output"] == "", "{invalid}");

    let empty_event = take_json(NebulaHostDispatchResult(
        h,
        cs("").as_ptr(),
        cs("{}").as_ptr(),
    ));
    assert_eq!(empty_event["status"], "invalid", "{empty_event}");

    NebulaHostDestroy(h);
}

/// 回调结果超出 outCap 返回显式错误（不是静默截断），两种溢出协议都覆盖。
#[test]
fn callback_overflow_is_explicit_in_structured_result() {
    let _g = serial();
    let cfg = cs("{\"outCap\":1024}");
    let h = NebulaHostCreate(cfg.as_ptr());
    let cls = cs("小缓冲");
    assert_eq!(
        NebulaHostRegisterMethod(
            h,
            cls.as_ptr(),
            cs("超长").as_ptr(),
            Some(overflow_required),
            std::ptr::null_mut()
        ),
        1
    );
    assert_eq!(
        NebulaHostRegisterMethod(
            h,
            cls.as_ptr(),
            cs("负二").as_ptr(),
            Some(overflow_minus2),
            std::ptr::null_mut()
        ),
        1
    );
    let path = cs("overflow.n");
    let text = cs("\n[f]main\n$小缓冲.超长$\n\n[f]负二\n$小缓冲.负二$\n\n[f]捕获\ntry=错:\n    $小缓冲.超长$\n结尾\n捕获=%错.信息%\n");
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

    let r = take_json(NebulaHostRunResult(h, cs("main").as_ptr()));
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["status"], "error", "{r}");
    let msg = r["error_info"]["信息"].as_str().unwrap_or_default();
    assert!(msg.contains("缓冲") && msg.contains("1024"), "溢出错误应点明 outCap：{r}");
    assert!(r["output"].as_str().unwrap().contains("缓冲"), "{r}");

    let r2 = take_json(NebulaHostRunResult(h, cs("负二").as_ptr()));
    assert_eq!(r2["ok"], false, "{r2}");
    assert!(r2["error_info"]["信息"].as_str().unwrap_or_default().contains("-2"), "{r2}");

    // 旧符号也不能悄悄返回截断文本。
    let legacy = take_str(NebulaHostRun(h, cs("main").as_ptr()));
    assert!(legacy.contains("缓冲") && !legacy.contains("xxxx"), "{legacy}");

    let caught = take_json(NebulaHostRunResult(h, cs("捕获").as_ptr()));
    assert_eq!(caught["ok"], true, "{caught}");
    assert!(
        caught["output"].as_str().unwrap().contains("捕获=") &&
            caught["output"].as_str().unwrap().contains("缓冲"),
        "try 应能捕获溢出错误：{caught}"
    );

    NebulaHostDestroy(h);
}

/// 插件结构化结果与热重载 / epoch。
#[test]
fn structured_plugin_result_and_reload_epoch() {
    let _g = serial();
    let h = NebulaHostCreate(std::ptr::null());
    let id = cs("p1");
    let path = cs("pkg/p1/main.n");
    let v1 = cs("\n[f]主\n一号\n\n[事件]e\n旧%名%\n\n[f]炸\n$抛出 业务 插件错误$\n");
    assert_eq!(NebulaHostLoadPlugin(h, id.as_ptr(), path.as_ptr(), v1.as_ptr()), 1);

    let r = take_json(NebulaHostRunPluginResult(h, id.as_ptr(), cs("主").as_ptr()));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["output"], "一号", "{r}");

    let d = take_json(NebulaHostDispatchPluginResult(
        h,
        id.as_ptr(),
        cs("e").as_ptr(),
        cs("{\"名\":\"X\"}").as_ptr(),
    ));
    assert_eq!(d["ok"], true, "{d}");
    assert_eq!(d["output"], "旧X", "{d}");

    let e = take_json(NebulaHostRunPluginResult(h, id.as_ptr(), cs("炸").as_ptr()));
    assert_eq!(e["status"], "error", "{e}");
    assert_eq!(e["error_info"]["类型"], "业务", "{e}");
    assert_eq!(e["error_info"]["信息"], "插件错误", "{e}");

    let missing = take_json(NebulaHostRunPluginResult(h, cs("missing").as_ptr(), cs("主").as_ptr()));
    assert_eq!(missing["status"], "invalid", "{missing}");
    assert!(missing["error"].as_str().unwrap().contains("插件不存在"), "{missing}");

    let v2 = cs("\n[f]主\n二号\n\n[事件]e\n新%名%\n");
    assert_eq!(NebulaHostReloadPlugin(h, id.as_ptr(), v2.as_ptr()), 1);
    assert_eq!(NebulaHostEpoch(h), 2);
    let r2 = take_json(NebulaHostRunPluginResult(h, id.as_ptr(), cs("主").as_ptr()));
    assert_eq!(r2["output"], "二号", "{r2}");
    let d2 = take_json(NebulaHostDispatchPluginResult(
        h,
        id.as_ptr(),
        cs("e").as_ptr(),
        cs("{\"名\":\"Y\"}").as_ptr(),
    ));
    assert_eq!(d2["output"], "新Y", "{d2}");

    NebulaHostDestroy(h);
}

/// 多会话并发：四个线程各建会话，注册同名类/方法，并发 Run 结果互不串扰。
#[test]
fn concurrent_sessions_with_same_class_are_isolated() {
    let _g = serial();
    crate::init();
    let barrier = Arc::new(Barrier::new(4));
    let mut threads = Vec::new();
    for id in 1..=4usize {
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            let h = NebulaHostCreate(std::ptr::null());
            assert!(!h.is_null());
            let cls = cs("世界");
            let method = cs("回声");
            assert_eq!(
                NebulaHostRegisterMethod(
                    h,
                    cls.as_ptr(),
                    method.as_ptr(),
                    Some(tagged),
                    id as *mut c_void
                ),
                1
            );
            let path = cs("concurrent.n");
            let text = cs("\n[f]main\n$世界.回声 你好$\n");
            assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);
            barrier.wait();
            for round in 0..25 {
                let out = take_str(NebulaHostRunResult(h, cs("main").as_ptr()));
                let v: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!(v["ok"], true, "轮次 {round} 会话 {id}: {v}");
                assert_eq!(v["output"], format!("{id}:[\"你好\"]"), "轮次 {round} 会话 {id}: {v}");
            }
            NebulaHostDestroy(h);
        }));
    }
    for t in threads {
        t.join().expect("并发会话线程不应 panic");
    }
}

/// 回调重入规则：修改会话的 API 被拒绝，运行类 API 允许；不持锁、不死锁。
#[test]
fn callback_reentrancy_rules() {
    let _g = serial();
    let h = NebulaHostCreate(std::ptr::null());
    let cls = cs("世界");
    assert_eq!(
        NebulaHostRegisterMethod(
            h,
            cls.as_ptr(),
            cs("改").as_ptr(),
            Some(reenter_mutate),
            h
        ),
        1
    );
    assert_eq!(
        NebulaHostRegisterMethod(
            h,
            cls.as_ptr(),
            cs("嵌套").as_ptr(),
            Some(reenter_run),
            h
        ),
        1
    );
    let path = cs("reenter.n");
    let text = cs("\n[f]main\n$世界.改$\n\n[f]嵌套测试\n$世界.嵌套$\n\n[f]内层\n内层值\n");
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

    let r = take_json(NebulaHostRunResult(h, cs("main").as_ptr()));
    assert_eq!(r["output"], "rc=-1", "回调里改同一会话必须被拒绝：{r}");

    let nested = take_json(NebulaHostRunResult(h, cs("嵌套测试").as_ptr()));
    assert_eq!(nested["ok"], true, "{nested}");
    assert_eq!(nested["output"], "inner=内层值", "回调里可重入 Run：{nested}");

    NebulaHostDestroy(h);
}

/// 能力声明：宿主方法（会话级）与注入函数（进程级）都能登记 / 读回 / 校验。
#[test]
fn capability_declarations_roundtrip() {
    let _g = serial();
    let h = NebulaHostCreate(std::ptr::null());
    let cls = cs("消息");
    let method = cs("发送");
    assert_eq!(
        NebulaHostRegisterMethod(
            h,
            cls.as_ptr(),
            method.as_ptr(),
            Some(tagged),
            std::ptr::null_mut()
        ),
        1
    );
    assert_eq!(
        NebulaHostSetMethodCaps(h, cls.as_ptr(), method.as_ptr(), cs("[\"device.info\",\"net.out\"]").as_ptr()),
        1
    );
    assert_eq!(
        take_str(NebulaHostGetMethodCaps(h, cls.as_ptr(), method.as_ptr())),
        "[\"device.info\",\"net.out\"]"
    );
    assert_eq!(
        NebulaHostSetMethodCaps(h, cls.as_ptr(), method.as_ptr(), cs("not json").as_ptr()),
        -1
    );
    assert_eq!(
        NebulaHostSetMethodCaps(h, cls.as_ptr(), cs("不存在").as_ptr(), cs("[]").as_ptr()),
        -1
    );
    assert!(NebulaHostGetMethodCaps(h, cls.as_ptr(), cs("不存在").as_ptr()).is_null());
    NebulaHostDestroy(h);

    let fname = cs("契约宿主函数");
    let injected = take_json(NebulaInjectFunc(fname.as_ptr(), 0, false, cap_host_func));
    assert_eq!(injected["ok"], true, "{injected}");
    let set = take_json(NebulaSetInjectFuncCaps(fname.as_ptr(), cs("[\"device.info\"]").as_ptr()));
    assert_eq!(set["ok"], true, "{set}");
    let got = take_json(NebulaGetInjectFuncCaps(fname.as_ptr()));
    assert_eq!(got["data"], serde_json::json!(["device.info"]), "{got}");
    let bad = take_json(NebulaSetInjectFuncCaps(fname.as_ptr(), cs("{}").as_ptr()));
    assert_eq!(bad["ok"], false, "{bad}");
    let removed = take_json(NebulaRemoveFunc(fname.as_ptr()));
    assert_eq!(removed["ok"], true, "{removed}");
    let after = take_json(NebulaGetInjectFuncCaps(fname.as_ptr()));
    assert_eq!(after["data"], serde_json::json!([]), "{after}");
}
