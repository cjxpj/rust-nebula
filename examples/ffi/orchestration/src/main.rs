//! 中文编排层示例：Rust 宿主提供粗粒度业务能力，Nebula 脚本负责流程、分支、
//! 重试、回滚与事件日志；同时演示热重载（`epoch`）、结构化错误与多会话隔离。
//!
//! 运行：`cargo run --manifest-path examples/ffi/orchestration/Cargo.toml`

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_longlong, c_void};
use std::sync::{Arc, Mutex};

use nebula::api::ffi::NebulaFreeString;
use nebula::api::sdk::{
    NebulaAbiInfo, NebulaClose, NebulaHostCompile, NebulaHostCreate, NebulaHostDestroy,
    NebulaHostDiagnostics, NebulaHostDispatchPluginResult, NebulaHostDispatchResult,
    NebulaHostEpoch, NebulaHostLoadPlugin, NebulaHostRegisterMethod, NebulaHostReloadPlugin,
    NebulaHostRunPluginResult, NebulaHostRunResult, NebulaHostSetMethodCaps, NebulaInit,
};

/// 一个租户 / 会话的宿主业务状态：宿主保留真实数据与持久化，Nebula 只做编排。
struct HostState {
    tenant: String,
    stock: Mutex<i32>,
    query_attempts: Mutex<i32>,
    notifications: Mutex<Vec<String>>,
}

fn cs(s: &str) -> CString {
    CString::new(s).expect("字符串不应包含 NUL")
}

fn take(raw: *mut c_char) -> String {
    assert!(!raw.is_null(), "ABI 返回空指针");
    let s = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
    NebulaFreeString(raw);
    s
}

fn take_json(raw: *mut c_char) -> serde_json::Value {
    serde_json::from_str(&take(raw)).expect("应返回合法 JSON")
}

fn check(cond: bool, msg: &str) {
    if !cond {
        eprintln!("orchestration 断言失败：{msg}");
        std::process::exit(1);
    }
}

fn parse_args(args_json: &str) -> Vec<String> {
    serde_json::from_str(args_json).unwrap_or_default()
}

/// 按 snprintf 约定写回调结果：返回完整所需长度，放不下由引擎判为显式溢出。
fn write_reply(out: *mut c_char, cap: c_longlong, reply: &str) -> c_longlong {
    let cap = cap.max(0) as usize;
    if cap == 0 {
        return -1;
    }
    let bytes = reply.as_bytes();
    let n = bytes.len().min(cap - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, n);
        *out.add(n) = 0;
    }
    bytes.len() as c_longlong
}

/// 宿主能力：订单.查询。第一次故意返回「繁忙」让脚本走重试路径。
unsafe extern "C" fn query_order(
    user: *mut c_void,
    args_json: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let state = &*(user as *const HostState);
    let args = parse_args(CStr::from_ptr(args_json).to_string_lossy().as_ref());
    let attempt = {
        let mut g = state.query_attempts.lock().unwrap_or_else(|e| e.into_inner());
        *g += 1;
        *g
    };
    let reply = if attempt == 1 {
        "繁忙".to_string()
    } else {
        let product = args.get(1).cloned().unwrap_or_default();
        let qty = args.get(2).cloned().unwrap_or_default();
        format!("订单:{product}x{qty}")
    };
    write_reply(out, cap, &reply)
}

/// 宿主能力：库存.扣减。库存不足时返回「不足」，由脚本决定回滚与报错。
unsafe extern "C" fn deduct_stock(
    user: *mut c_void,
    args_json: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let state = &*(user as *const HostState);
    let args = parse_args(CStr::from_ptr(args_json).to_string_lossy().as_ref());
    let qty: i32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let reply = {
        let mut stock = state.stock.lock().unwrap_or_else(|e| e.into_inner());
        if qty >= 0 && qty <= *stock {
            *stock -= qty;
            format!("已扣减:{qty}")
        } else {
            "不足".to_string()
        }
    };
    write_reply(out, cap, &reply)
}

/// 宿主能力：通知.发送。宿主拥有真实通知渠道，这里记录到内存供断言。
unsafe extern "C" fn send_notify(
    user: *mut c_void,
    args_json: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let state = &*(user as *const HostState);
    let args = parse_args(CStr::from_ptr(args_json).to_string_lossy().as_ref());
    let customer = args.first().cloned().unwrap_or_default();
    let text = args.get(1).cloned().unwrap_or_default();
    state
        .notifications
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(format!("{}->{customer}:{text}", state.tenant));
    write_reply(out, cap, "已通知")
}

/// 多租户隔离演示：同一个类「租户」的方法「名称」，各会话返回自己的租户名。
unsafe extern "C" fn tenant_name(
    user: *mut c_void,
    _args_json: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let name = CStr::from_ptr(user as *const c_char)
        .to_string_lossy()
        .into_owned();
    write_reply(out, cap, &name)
}

fn main() {
    // 0) 版本握手。
    let abi = take_json(NebulaAbiInfo());
    check(abi["ok"] == true, "AbiInfo 应成功");
    check(
        abi["data"]["abiVersion"].as_u64().unwrap_or(0) >= 11,
        "需要 ABI v11 的结构化结果符号",
    );
    println!(
        "abiVersion={} hostAbiVersion={} engine={}",
        abi["data"]["abiVersion"], abi["data"]["hostAbiVersion"], abi["data"]["engineVersion"]
    );
    take(NebulaInit(cs("{\"debug\":false}").as_ptr()));

    // 1) 宿主状态与会话：暴露 订单.查询 / 库存.扣减 / 通知.发送。
    let state = Arc::new(HostState {
        tenant: "零售租户".to_string(),
        stock: Mutex::new(5),
        query_attempts: Mutex::new(0),
        notifications: Mutex::new(Vec::new()),
    });
    let user = Arc::as_ptr(&state) as *mut c_void;
    let h = NebulaHostCreate(std::ptr::null());
    check(!h.is_null(), "NebulaHostCreate 失败");

    let cls_order = cs("订单");
    let cls_stock = cs("库存");
    let cls_notify = cs("通知");
    check(
        NebulaHostRegisterMethod(
            h,
            cls_order.as_ptr(),
            cs("查询").as_ptr(),
            Some(query_order),
            user,
        ) == 1,
        "注册 订单.查询 失败",
    );
    check(
        NebulaHostRegisterMethod(
            h,
            cls_stock.as_ptr(),
            cs("扣减").as_ptr(),
            Some(deduct_stock),
            user,
        ) == 1,
        "注册 库存.扣减 失败",
    );
    check(
        NebulaHostRegisterMethod(
            h,
            cls_notify.as_ptr(),
            cs("发送").as_ptr(),
            Some(send_notify),
            user,
        ) == 1,
        "注册 通知.发送 失败",
    );
    // 能力声明（元数据，供宿主策略放行；这里演示 API 可用）。
    check(
        NebulaHostSetMethodCaps(h, cls_order.as_ptr(), cs("查询").as_ptr(), cs("[\"db.read\"]").as_ptr())
            == 1,
        "声明方法能力失败",
    );

    // 2) 编译编排脚本，先看诊断。
    let order_path = cs("scripts/order.n");
    let order_src = cs(include_str!("../scripts/order.n"));
    check(
        NebulaHostCompile(h, order_path.as_ptr(), order_src.as_ptr()) == 1,
        "Compile 失败",
    );
    let diags = take(NebulaHostDiagnostics(h));
    println!("diagnostics: {diags}");
    check(!diags.contains("\"level\":\"error\""), "脚本编译不应有 error 诊断");

    // 3) 成功路径：校验 → 重试 订单.查询 → 分支 → 库存.扣减 → 通知 → 完成。
    let ok = take_json(NebulaHostRunResult(h, cs("main").as_ptr()));
    println!("main result: {ok}");
    check(ok["ok"] == true && ok["status"] == "ok", "main 应成功");
    let out = ok["output"].as_str().unwrap_or_default();
    check(out.contains("已发货"), "main 输出应包含完成标记");
    check(
        state.notifications.lock().unwrap().iter().any(|n| n.contains("已发货:咖啡x2")),
        "宿主应收到已发货通知",
    );
    check(*state.stock.lock().unwrap() == 3, "库存应扣减到 3");

    // 4) 失败 / 回滚路径：库存不足 → 脚本回滚通知 → 结构化业务错误。
    let bad = take_json(NebulaHostRunResult(h, cs("大单").as_ptr()));
    println!("大单 result: {bad}");
    check(bad["ok"] == false && bad["status"] == "error", "大单应返回脚本错误");
    check(bad["error_info"]["类型"] == "业务", "错误类型应为业务");
    check(bad["error_info"]["信息"] == "库存不足", "错误信息应为库存不足");
    check(
        state.notifications.lock().unwrap().iter().any(|n| n.contains("回滚:库存不足")),
        "失败路径应发送回滚通知",
    );
    check(*state.stock.lock().unwrap() == 3, "失败时库存不应被扣减");

    // 5) 事件日志：宿主主动分发事件，脚本事件体调用宿主能力。
    let ev = take_json(NebulaHostDispatchResult(
        h,
        cs("订单已发货").as_ptr(),
        cs("{\"客户\":\"王五\",\"订单\":\"A200\"}").as_ptr(),
    ));
    println!("dispatch result: {ev}");
    check(ev["ok"] == true, "事件分发应成功");
    check(
        state
            .notifications
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("事件:订单A200已发货")),
        "事件日志应记录到宿主通知",
    );

    // 6) 热重载 + epoch：插件装载 v1 → 重载 v2，代次递增，行为立即切换。
    let plugin_id = cs("订单规则");
    let plugin_path = cs("pkg/订单规则/main.n");
    let v1 = cs(include_str!("../scripts/rule_v1.n"));
    let v2 = cs(include_str!("../scripts/rule_v2.n"));
    check(NebulaHostLoadPlugin(h, plugin_id.as_ptr(), plugin_path.as_ptr(), v1.as_ptr()) == 1, "装载插件失败");
    check(NebulaHostEpoch(h) == 1, "装载后 epoch 应为 1");
    let p1 = take_json(NebulaHostRunPluginResult(h, plugin_id.as_ptr(), cs("规则").as_ptr()));
    check(p1["ok"] == true && p1["output"].as_str().unwrap_or("").contains("旧规则"), "v1 插件输出不符");
    check(
        NebulaHostReloadPlugin(h, plugin_id.as_ptr(), v2.as_ptr()) == 1,
        "热重载插件失败",
    );
    check(NebulaHostEpoch(h) == 2, "重载后 epoch 应为 2");
    let p2 = take_json(NebulaHostRunPluginResult(h, plugin_id.as_ptr(), cs("规则").as_ptr()));
    check(p2["ok"] == true && p2["output"].as_str().unwrap_or("").contains("新规则"), "v2 插件输出不符");
    let pv2 = take_json(NebulaHostDispatchPluginResult(
        h,
        plugin_id.as_ptr(),
        cs("下单").as_ptr(),
        cs("{\"订单\":\"A300\"}").as_ptr(),
    ));
    check(pv2["ok"] == true && pv2["output"].as_str().unwrap_or("").contains("规则v2收到A300"), "v2 事件输出不符");
    let missing = take_json(NebulaHostRunPluginResult(h, cs("不存在").as_ptr(), cs("规则").as_ptr()));
    check(missing["status"] == "invalid", "未知插件应为 invalid");

    // 7) 多会话隔离：两个会话注册同名类「租户」但实现不同，交错运行结果互不串扰。
    let name_a = cs("甲");
    let name_b = cs("乙");
    let ha = NebulaHostCreate(std::ptr::null());
    let hb = NebulaHostCreate(std::ptr::null());
    let cls_tenant = cs("租户");
    let method_name = cs("名称");
    check(
        NebulaHostRegisterMethod(
            ha,
            cls_tenant.as_ptr(),
            method_name.as_ptr(),
            Some(tenant_name),
            name_a.as_ptr() as *mut c_void,
        ) == 1,
        "注册租户甲失败",
    );
    check(
        NebulaHostRegisterMethod(
            hb,
            cls_tenant.as_ptr(),
            method_name.as_ptr(),
            Some(tenant_name),
            name_b.as_ptr() as *mut c_void,
        ) == 1,
        "注册租户乙失败",
    );
    let tenant_path = cs("scripts/tenant.n");
    let tenant_src = cs(include_str!("../scripts/tenant.n"));
    check(NebulaHostCompile(ha, tenant_path.as_ptr(), tenant_src.as_ptr()) == 1, "编译租户甲失败");
    check(NebulaHostCompile(hb, tenant_path.as_ptr(), tenant_src.as_ptr()) == 1, "编译租户乙失败");
    for round in 0..3 {
        let a = take_json(NebulaHostRunResult(ha, cs("main").as_ptr()));
        let b = take_json(NebulaHostRunResult(hb, cs("main").as_ptr()));
        check(a["output"] == "甲" && b["output"] == "乙", &format!("租户隔离失败（轮 {round}）：{a} / {b}"));
    }
    NebulaHostDestroy(ha);
    NebulaHostDestroy(hb);

    NebulaHostDestroy(h);
    take(NebulaClose());
    println!("orchestration OK");
}
