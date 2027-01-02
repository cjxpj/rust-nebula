use super::*;
use std::os::raw::c_void;
use crate::runtime::core::inputs::Args;
use crate::runtime::core::model::{BuildValue, SingleValue};
use crate::runtime::core::value::DicVal;
use std::sync::Mutex;

/// 宿主会话本身已按句柄隔离；旧的全局注入表与 appDir 仍是进程级，涉及这些状态时测试串行。
pub(super) static HOST_SERIAL: Mutex<()> = Mutex::new(());

unsafe extern "C" fn echo(
    _user: *mut c_void,
    args: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let text = CStr::from_ptr(args).to_string_lossy().into_owned();
    let reply = format!("ECHO:{text}");
    let b = reply.as_bytes();
    let n = b.len().min(cap as usize - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
    *out.add(n) = 0;
    // snprintf 式返回：返回完整所需长度，放不下时由引擎识别为显式溢出。
    b.len() as c_longlong
}

#[test]
fn host_method_callback_roundtrip() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    assert!(!h.is_null());
    let cls = CString::new("世界").unwrap();
    let name = CString::new("回声").unwrap();
    let mut user: i32 = 7;
    let rc = NebulaHostRegisterMethod(
        h,
        cls.as_ptr(),
        name.as_ptr(),
        Some(echo),
        &mut user as *mut _ as *mut c_void,
    );
    assert_eq!(rc, 1);
    let session = unsafe { &*(h as *const HostSession) };
    let f = session.classes.get("世界").unwrap().get("回声").unwrap();
    let list = vec!["回声".to_string(), "你好".to_string()];
    let mut d = crate::runtime::core::inputs::DicInputs::new(
        Arc::new(BuildValue::new()),
        DicVal::new(),
        Args::from_strings(list),
        Arc::new(SingleValue::new()),
    );
    let out = f(&mut d).unwrap();
    assert_eq!(crate::runtime::core::value::convert::any_to_string(&out), "ECHO:[\"你好\"]");
    NebulaHostDestroy(h);
}

/// 回调结果缓冲可由 `cfg_json.outCap` 配置；超出上限返回显式溢出错误而不是静默截断。
#[test]
fn out_cap_comes_from_cfg_and_overflow_is_explicit() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(host_out_cap("{}"), HOST_OUT_CAP);
    assert_eq!(host_out_cap("{\"outCap\":100}"), HOST_OUT_CAP_MIN, "低于下限应夹到 1 KiB");
    assert_eq!(host_out_cap("not json"), HOST_OUT_CAP, "坏 JSON 回退缺省");

    let cfg = CString::new("{\"outCap\":1024}").unwrap();
    let h = NebulaHostCreate(cfg.as_ptr());
    assert!(!h.is_null());
    let cls = CString::new("小缓冲").unwrap();
    let name = CString::new("大").unwrap();
    assert_eq!(
        NebulaHostRegisterMethod(h, cls.as_ptr(), name.as_ptr(), Some(echo), std::ptr::null_mut()),
        1
    );

    let session = unsafe { &*(h as *const HostSession) };
    let f = session.classes.get("小缓冲").unwrap().get("大").unwrap();
    let mut d = crate::runtime::core::inputs::DicInputs::new(
        Arc::new(BuildValue::new()),
        DicVal::new(),
        Args::from_strings(vec!["大".to_string(), "x".repeat(2000)]),
        Arc::new(SingleValue::new()),
    );
    let err = f(&mut d).expect_err("超出 outCap 应返回显式错误而不是静默截断");
    assert!(err.message.contains("缓冲"), "{}", err.message);
    assert!(err.message.contains("1024"), "{}", err.message);
    NebulaHostDestroy(h);
}

/// `Compile` 只给 1/-1；编译错误必须能从 `Diagnostics` 取到。
#[test]
fn diagnostics_are_queryable_after_compile() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    let path = CString::new("bad.n").unwrap();
    let text = CString::new("\n[f]main\n$未闭合\n").unwrap();
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

    let raw = NebulaHostDiagnostics(h);
    assert!(!raw.is_null(), "Diagnostics 不应返回空指针");
    let json = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
    crate::api::ffi::NebulaFreeString(raw);
    assert!(json.starts_with('['), "{json}");
    assert!(json.len() > 2, "未闭合的 $...$ 应产生诊断：{json}");
    assert!(json.contains("\"level\""), "{json}");
    NebulaHostDestroy(h);
}

/// 带标记的回调：把 `user` 当成编号写进结果，用来区分两个会话。
unsafe extern "C" fn tagged(
    user: *mut c_void,
    args: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let tag = user as usize;
    let text = CStr::from_ptr(args).to_string_lossy();
    let reply = format!("{tag}:{text}");
    let b = reply.as_bytes();
    let n = b.len().min(cap as usize - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, n);
    *out.add(n) = 0;
    b.len() as c_longlong
}

fn take_output(raw: *mut c_char) -> String {
    let s = take(raw);
    let v: serde_json::Value = serde_json::from_str(&s).unwrap_or_else(|e| panic!("结果不是 JSON：{e}，原文：{s}"));
    v["output"].as_str().unwrap_or_default().to_string()
}

fn run_of(h: *mut c_void) -> String {
    let trigger = CString::new("main").unwrap();
    take_output(crate::api::sdk::NebulaHostRunResult(h, trigger.as_ptr()))
}

/// **P2.1 的核心用例**：两个会话注册同名类，各查各的实现，互不覆盖。
#[test]
fn two_sessions_with_same_class_are_isolated() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h1 = NebulaHostCreate(std::ptr::null());
    let h2 = NebulaHostCreate(std::ptr::null());
    let cls = CString::new("世界").unwrap();
    let method = CString::new("回声").unwrap();
    assert_eq!(
        NebulaHostRegisterMethod(
            h1,
            cls.as_ptr(),
            method.as_ptr(),
            Some(tagged),
            std::ptr::without_provenance_mut(1),
        ),
        1
    );
    assert_eq!(
        NebulaHostRegisterMethod(
            h2,
            cls.as_ptr(),
            method.as_ptr(),
            Some(tagged),
            std::ptr::without_provenance_mut(2),
        ),
        1
    );

    let path = CString::new("iso.n").unwrap();
    let text = CString::new("\n[f]main\n$世界.回声 你好$\n").unwrap();
    assert_eq!(NebulaHostCompile(h1, path.as_ptr(), text.as_ptr()), 1);
    assert_eq!(NebulaHostCompile(h2, path.as_ptr(), text.as_ptr()), 1);

    assert_eq!(run_of(h1), "1:[\"你好\"]");
    assert_eq!(run_of(h2), "2:[\"你好\"]");
    // 交错再跑一次，确认不是“最后一次注册赢”
    assert_eq!(run_of(h1), "1:[\"你好\"]");

    NebulaHostDestroy(h1);
    NebulaHostDestroy(h2);
}

/// 会话的类不写全局表：注册期间全局变量表与注入类表都不该出现它。
#[test]
fn session_classes_never_touch_global_tables() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    let world = CString::new("隔离世界").unwrap();
    let bag = CString::new("隔离背包").unwrap();
    let echo_name = CString::new("回声").unwrap();
    let count_name = CString::new("数量").unwrap();
    assert_eq!(
        NebulaHostRegisterMethod(h, world.as_ptr(), echo_name.as_ptr(), Some(echo), std::ptr::null_mut()),
        1
    );
    assert_eq!(
        NebulaHostRegisterMethod(h, bag.as_ptr(), count_name.as_ptr(), Some(echo), std::ptr::null_mut()),
        1
    );

    assert!(crate::runtime::core::value::get_global_var("隔离世界").is_none(), "会话类不应进全局变量");
    assert!(crate::runtime::core::value::get_global_var("隔离背包").is_none(), "会话类不应进全局变量");
    let names: Vec<String> = crate::runtime::dict::imports::injected_classes()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(!names.iter().any(|n| n == "隔离世界" || n == "隔离背包"), "{names:?}");

    // 但会话作用域内必须能看见并调用
    let path = CString::new("scope.n").unwrap();
    let text = CString::new("\n[f]main\n$隔离世界.回声 你好$\n").unwrap();
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);
    assert!(run_of(h).contains("ECHO"), "会话作用域内应能调到注入方法");

    NebulaHostDestroy(h);
}

/// 缓冲复用后，短结果不能带出上一次的长结果尾巴。
#[test]
fn callback_buffer_reuse_does_not_leak_stale_bytes() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    let cls = CString::new("复用世界").unwrap();
    let name = CString::new("回声").unwrap();
    assert_eq!(
        NebulaHostRegisterMethod(h, cls.as_ptr(), name.as_ptr(), Some(echo), std::ptr::null_mut()),
        1
    );
    let session = unsafe { &*(h as *const HostSession) };
    let f = session.classes.get("复用世界").unwrap().get("回声").unwrap();

    let call = |arg: &str| {
        let mut d = crate::runtime::core::inputs::DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(vec!["回声".to_string(), arg.to_string()]),
            Arc::new(SingleValue::new()),
        );
        crate::runtime::core::value::convert::any_to_string(&f(&mut d).unwrap())
    };

    let long = call(&"x".repeat(4000));
    assert!(long.len() > 4000, "第一次应是长结果");
    let short = call("短");
    assert_eq!(short, "ECHO:[\"短\"]", "复用缓冲不能带出上一次的残留");
    // 交错跑，确保缓冲是复用的而不是每次新分配（新分配也不会错，但这条守住语义）
    let long_again = call(&"y".repeat(4000));
    assert!(long_again.starts_with("ECHO:[\"yyy"), "长结果仍完整");
    NebulaHostDestroy(h);
}

/// 手工测量用（默认不跑）：
/// `cargo test -p nebula --release --lib host_callback_alloc_overhead -- --ignored --nocapture`
///
/// 只隔离“结果缓冲”这一项：新旧两条路径喂同一个回调、同一份参数，
/// 差别仅在于每次都 `vec![0u8; cap]` 还是复用线程缓冲。
#[test]
#[ignore = "手工性能测量，不进常规回归"]
fn host_callback_alloc_overhead() {
    use std::hint::black_box;
    use std::time::Instant;

    const CAP: usize = 64 * 1024;
    const N: usize = 20_000;
    let cargs = CString::new("[\"你好\"]").unwrap();
    let user = 7usize;

    // 预热，避免第一次 TLS 初始化算进来
    for _ in 0..100 {
        black_box(invoke_host(echo, user, cargs.as_c_str(), CAP));
    }

    let t0 = Instant::now();
    for _ in 0..N {
        black_box(invoke_host(echo, user, cargs.as_c_str(), CAP));
    }
    let reused = t0.elapsed();

    let t1 = Instant::now();
    for _ in 0..N {
        let mut out = vec![0u8; CAP];
        let written = unsafe {
            echo(
                user as *mut c_void,
                cargs.as_ptr(),
                out.as_mut_ptr() as *mut c_char,
                CAP as c_longlong,
            )
        };
        black_box(take_reply(&out, written, CAP));
    }
    let fresh = t1.elapsed();

    println!(
        "callback x{N}: reuse {:?} ({:.0} ns/call), fresh {:?} ({:.0} ns/call), saved {:.0} ns/call",
        reused,
        reused.as_nanos() as f64 / N as f64,
        fresh,
        fresh.as_nanos() as f64 / N as f64,
        (fresh.as_nanos() as f64 - reused.as_nanos() as f64) / N as f64
    );
}

/// 注销单个方法后类仍在；注销最后一个方法后整类从会话里消失。
#[test]
fn unregister_drops_method_then_empty_class() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    let cls = CString::new("注销世界").unwrap();
    let a = CString::new("甲").unwrap();
    let b = CString::new("乙").unwrap();
    assert_eq!(
        NebulaHostRegisterMethod(h, cls.as_ptr(), a.as_ptr(), Some(echo), std::ptr::null_mut()),
        1
    );
    assert_eq!(
        NebulaHostRegisterMethod(h, cls.as_ptr(), b.as_ptr(), Some(echo), std::ptr::null_mut()),
        1
    );

    assert_eq!(NebulaHostUnregisterMethod(h, cls.as_ptr(), a.as_ptr()), 1);
    {
        let s = unsafe { &*(h as *const HostSession) };
        let methods = s.classes.get("注销世界").expect("类应仍在");
        assert!(methods.contains_key("乙") && !methods.contains_key("甲"));
        assert!(s.runtime.contains_key("注销世界"), "运行期实例应同步更新");
    }

    assert_eq!(NebulaHostUnregisterMethod(h, cls.as_ptr(), b.as_ptr()), 1);
    {
        let s = unsafe { &*(h as *const HostSession) };
        assert!(!s.classes.contains_key("注销世界"));
        assert!(!s.runtime.contains_key("注销世界"));
    }
    assert_eq!(
        NebulaHostUnregisterMethod(h, cls.as_ptr(), a.as_ptr()),
        -1,
        "不存在的类应返回 -1"
    );
    NebulaHostDestroy(h);
}

fn take_json_obj(raw: *mut c_char) -> serde_json::Value {
    let s = take(raw);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("结果不是 JSON：{e}，原文：{s}"))
}

fn take(raw: *mut c_char) -> String {
    assert!(!raw.is_null(), "返回空指针");
    let s = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
    crate::api::ffi::NebulaFreeString(raw);
    s
}

/// 事件分发：payload 注入事件帧；未知事件返回空串；坏 payload 返回 NULL。
#[test]
fn dispatch_runs_event_with_payload_and_lists_triggers() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    let path = CString::new("evt.n").unwrap();
    let text = CString::new("\n[事件]自定义\n你好%名字%\n\n[事件]无参\nOK\n").unwrap();
    assert_eq!(NebulaHostCompile(h, path.as_ptr(), text.as_ptr()), 1);

    let triggers = take(NebulaHostEventTriggers(h));
    assert_eq!(triggers, "[\"无参\",\"自定义\"]", "事件名应按字典序去重");

    let event = CString::new("自定义").unwrap();
    let payload = CString::new("{\"名字\":\"小明\"}").unwrap();
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostDispatchResult(h, event.as_ptr(), payload.as_ptr())),
        "你好小明"
    );

    // 未知事件：仍是合法调用，返回空串
    let unknown = CString::new("不存在").unwrap();
    let unknown_res = take_json_obj(crate::api::sdk::NebulaHostDispatchResult(
        h,
        unknown.as_ptr(),
        payload.as_ptr(),
    ));
    assert_eq!(unknown_res["status"], "ok");
    assert_eq!(unknown_res["output"], "");

    // 坏 payload（数组不是对象）：返回 invalid，让宿主能区分“没输出”和“调用失败”
    let bad = CString::new("[1,2]").unwrap();
    let bad_res = take_json_obj(crate::api::sdk::NebulaHostDispatchResult(h, event.as_ptr(), bad.as_ptr()));
    assert_eq!(bad_res["status"], "invalid");

    NebulaHostDestroy(h);
}

/// 注册表：装载/列出/运行/单插件分发/卸载/诊断。
#[test]
fn plugin_registry_roundtrip() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());

    let alpha = CString::new("alpha").unwrap();
    let beta = CString::new("beta").unwrap();
    let alpha_path = CString::new("pkg/alpha/main.n").unwrap();
    let beta_path = CString::new("pkg/beta/main.n").unwrap();
    let alpha_text =
        CString::new("\n[f]主\n插件甲\n\n[事件]自定义\n甲收到%名字%\n").unwrap();
    let beta_text = CString::new("\n[f]主\n插件乙\n").unwrap();
    assert_eq!(
        NebulaHostLoadPlugin(h, alpha.as_ptr(), alpha_path.as_ptr(), alpha_text.as_ptr()),
        1
    );
    assert_eq!(
        NebulaHostLoadPlugin(h, beta.as_ptr(), beta_path.as_ptr(), beta_text.as_ptr()),
        1
    );

    // 列表按 id 排序，并带规模指标（解析 JSON，别比字符串 —— 键序不是契约）
    let listed_json: serde_json::Value =
        serde_json::from_str(&take(NebulaHostListPlugins(h))).unwrap();
    let arr = listed_json.as_array().expect("列表应是数组");
    assert_eq!(arr.len(), 2, "{listed_json}");
    assert_eq!(arr[0]["id"], "alpha");
    assert_eq!(arr[0]["entries"], 2, "alpha 有一个函数词条 + 一个事件词条");
    assert_eq!(arr[0]["events"], 1, "alpha 声明了一个事件");
    assert_eq!(arr[1]["id"], "beta");
    assert_eq!(arr[1]["entries"], 1);
    assert_eq!(arr[1]["events"], 0);

    let main = CString::new("主").unwrap();
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostRunPluginResult(h, alpha.as_ptr(), main.as_ptr())),
        "插件甲"
    );
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostRunPluginResult(h, beta.as_ptr(), main.as_ptr())),
        "插件乙"
    );

    let event = CString::new("自定义").unwrap();
    let payload = CString::new("{\"名字\":\"小明\"}").unwrap();
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostDispatchPluginResult(
            h,
            alpha.as_ptr(),
            event.as_ptr(),
            payload.as_ptr()
        )),
        "甲收到小明"
    );
    // 每插件事件表：宿主用它做分发过滤
    assert_eq!(
        take(NebulaHostPluginEventTriggers(h, alpha.as_ptr())),
        "[\"自定义\"]"
    );
    assert_eq!(
        take(NebulaHostPluginEventTriggers(h, beta.as_ptr())),
        "[]",
        "没声明事件的插件应返回空数组"
    );

    // 插件诊断：坏词库要能查到
    let broken = CString::new("broken").unwrap();
    let broken_path = CString::new("pkg/broken/main.n").unwrap();
    let broken_text = CString::new("\n[f]主\n$未闭合\n").unwrap();
    assert_eq!(
        NebulaHostLoadPlugin(h, broken.as_ptr(), broken_path.as_ptr(), broken_text.as_ptr()),
        1
    );
    let diags = take(NebulaHostPluginDiagnostics(h, broken.as_ptr()));
    assert!(diags.len() > 2, "坏插件应有诊断：{diags}");

    // 卸载
    assert_eq!(NebulaHostUnloadPlugin(h, beta.as_ptr()), 1);
    assert_eq!(NebulaHostUnloadPlugin(h, beta.as_ptr()), -1, "重复卸载应返回 -1");
    let removed = take_json_obj(crate::api::sdk::NebulaHostRunPluginResult(
        h,
        beta.as_ptr(),
        main.as_ptr(),
    ));
    assert_eq!(removed["status"], "invalid", "已卸载插件的运行应返回 invalid");
    let listed = take(NebulaHostListPlugins(h));
    assert!(listed.contains("alpha") && !listed.contains("beta"), "{listed}");

    NebulaHostDestroy(h);
}

/// 热重载：沿用 id/path 重编新源码，事件与触发词立刻用新版本，代次递增。
#[test]
fn reload_plugin_swaps_code_and_bumps_epoch() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    let id = CString::new("alpha").unwrap();
    let path = CString::new("pkg/alpha/main.n").unwrap();
    let v1 = CString::new("\n[f]主\n一号\n\n[事件]自定义\n旧版%名字%\n").unwrap();
    let main = CString::new("主").unwrap();
    let event = CString::new("自定义").unwrap();
    let payload = CString::new("{\"名字\":\"小明\"}").unwrap();

    assert_eq!(NebulaHostLoadPlugin(h, id.as_ptr(), path.as_ptr(), v1.as_ptr()), 1);
    assert_eq!(NebulaHostEpoch(h), 1);
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostRunPluginResult(h, id.as_ptr(), main.as_ptr())),
        "一号"
    );
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostDispatchPluginResult(
            h,
            id.as_ptr(),
            event.as_ptr(),
            payload.as_ptr()
        )),
        "旧版小明"
    );

    let v2 = CString::new("\n[f]主\n二号\n\n[事件]自定义\n新版%名字%\n").unwrap();
    assert_eq!(NebulaHostReloadPlugin(h, id.as_ptr(), v2.as_ptr()), 1);
    assert_eq!(NebulaHostEpoch(h), 2, "重载应让代次 +1");
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostRunPluginResult(h, id.as_ptr(), main.as_ptr())),
        "二号"
    );
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostDispatchPluginResult(
            h,
            id.as_ptr(),
            event.as_ptr(),
            payload.as_ptr()
        )),
        "新版小明"
    );

    // 重载不存在的插件：失败且不动代次
    let missing = CString::new("nope").unwrap();
    assert_eq!(NebulaHostReloadPlugin(h, missing.as_ptr(), v2.as_ptr()), -1);
    assert_eq!(NebulaHostEpoch(h), 2);

    NebulaHostDestroy(h);
    assert_eq!(NebulaHostEpoch(std::ptr::null_mut()), -1, "坏句柄返回 -1");
}

/// 两个会话可以装载同名插件，各跑各的。
#[test]
fn plugin_registries_are_session_scoped() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h1 = NebulaHostCreate(std::ptr::null());
    let h2 = NebulaHostCreate(std::ptr::null());
    let id = CString::new("same").unwrap();
    let path = CString::new("pkg/same/main.n").unwrap();
    let text1 = CString::new("\n[f]主\n一号\n").unwrap();
    let text2 = CString::new("\n[f]主\n二号\n").unwrap();
    assert_eq!(NebulaHostLoadPlugin(h1, id.as_ptr(), path.as_ptr(), text1.as_ptr()), 1);
    assert_eq!(NebulaHostLoadPlugin(h2, id.as_ptr(), path.as_ptr(), text2.as_ptr()), 1);

    let main = CString::new("主").unwrap();
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostRunPluginResult(h1, id.as_ptr(), main.as_ptr())),
        "一号"
    );
    assert_eq!(
        take_output(crate::api::sdk::NebulaHostRunPluginResult(h2, id.as_ptr(), main.as_ptr())),
        "二号"
    );
    NebulaHostDestroy(h1);
    NebulaHostDestroy(h2);
}

/// 跨插件聚合分发：只跑订了该事件的插件，输出按 id 排序。
#[test]
fn dispatch_all_filters_by_event_and_aggregates() {
    let _g = HOST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = NebulaHostCreate(std::ptr::null());
    // 两个插件订阅自定义事件，一个不订阅
    let alpha = CString::new("alpha").unwrap();
    let gamma = CString::new("gamma").unwrap();
    let beta = CString::new("beta").unwrap();
    let ap = CString::new("pkg/alpha/main.n").unwrap();
    let gp = CString::new("pkg/gamma/main.n").unwrap();
    let bp = CString::new("pkg/beta/main.n").unwrap();
    let at = CString::new("\n[f]主\n甲\n\n[事件]自定义\n甲收到%名字%\n").unwrap();
    let gt = CString::new("\n[f]主\n丙\n\n[事件]自定义\n丙收到%名字%\n").unwrap();
    let bt = CString::new("\n[f]主\n乙\n").unwrap();
    assert_eq!(NebulaHostLoadPlugin(h, alpha.as_ptr(), ap.as_ptr(), at.as_ptr()), 1);
    assert_eq!(NebulaHostLoadPlugin(h, beta.as_ptr(), bp.as_ptr(), bt.as_ptr()), 1);
    assert_eq!(NebulaHostLoadPlugin(h, gamma.as_ptr(), gp.as_ptr(), gt.as_ptr()), 1);

    let event = CString::new("自定义").unwrap();
    let payload = CString::new("{\"名字\":\"小明\"}").unwrap();
    let raw = take(NebulaHostDispatchAll(h, event.as_ptr(), payload.as_ptr()));
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let outs = v["outputs"].as_array().expect("outputs 应是数组");
    assert_eq!(outs.len(), 2, "beta 没订这个事件，不该出现：{raw}");
    assert_eq!(outs[0]["id"], "alpha");
    assert_eq!(outs[0]["text"], "甲收到小明");
    assert_eq!(outs[1]["id"], "gamma");
    assert_eq!(outs[1]["text"], "丙收到小明");
    assert_eq!(v["epoch"], 3);

    // 坏 payload：整体失败，不返回半截结果
    let bad = CString::new("[1,2]").unwrap();
    assert!(NebulaHostDispatchAll(h, event.as_ptr(), bad.as_ptr()).is_null());

    NebulaHostDestroy(h);
}
