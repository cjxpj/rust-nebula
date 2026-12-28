//! 游戏模组宿主最小示例（headless，不依赖完整 Minecraft / 游戏服务端）。
//!
//! 以 Java FFM 实践为蓝本：宿主注册 `世界.广播` 宿主方法，插件用 `[事件]玩家死亡`
//! 事件回调调用它，宿主通过 `NebulaHostDispatchAll` 聚合分发并收集事件输出。
//!
//! 运行：`cargo run --manifest-path examples/ffi/game-mod/Cargo.toml`

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_longlong, c_void};
use std::sync::{Arc, Mutex};

use nebula::api::ffi::NebulaFreeString;
use nebula::api::sdk::{
    NebulaClose, NebulaHostCompile, NebulaHostCreate, NebulaHostDestroy,
    NebulaHostDiagnostics, NebulaHostDispatchAll, NebulaHostDispatchPluginResult,
    NebulaHostDispatchResult, NebulaHostEpoch, NebulaHostEventTriggers, NebulaHostLoadPlugin,
    NebulaHostPluginEventTriggers, NebulaHostRegisterMethod, NebulaInit,
};

const PLUGIN_DROP: &str = "[事件]玩家死亡\n$世界.广播 掉落:%玩家%$\n";
const PLUGIN_ACHIEVE: &str = "[事件]玩家死亡\n$世界.广播 成就:%玩家%$\n";
const MAIN_SCRIPT: &str = "[事件]玩家死亡\n$世界.广播 主:%玩家%$\n";

fn cs(s: &str) -> CString {
    CString::new(s).expect("字符串不应包含 NUL")
}

fn take(raw: *mut c_char) -> String {
    assert!(!raw.is_null(), "ABI 返回空指针");
    let s = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
    NebulaFreeString(raw);
    s
}

/// 按 snprintf 约定写回调结果。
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

/// 宿主能力：世界.广播。收到脚本侧广播后记录到宿主日志，并返回确认文本。
unsafe extern "C" fn world_broadcast(
    user: *mut c_void,
    args_json: *const c_char,
    out: *mut c_char,
    cap: c_longlong,
) -> c_longlong {
    let log = &*(user as *const Mutex<Vec<String>>);
    let args: Vec<String> =
        serde_json::from_str(&CStr::from_ptr(args_json).to_string_lossy()).unwrap_or_default();
    let message = args.first().cloned().unwrap_or_default();
    log.lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(message.clone());
    write_reply(out, cap, &format!("已广播:{message}"))
}

fn run() -> Result<(), String> {
    take(NebulaInit(cs("{\"debug\":false}").as_ptr()));

    let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log_ptr = Arc::as_ptr(&log) as *mut c_void;

    let h = NebulaHostCreate(std::ptr::null());
    if h.is_null() {
        return Err("NebulaHostCreate 失败".to_string());
    }
    let cls = cs("世界");
    let method = cs("广播");
    if NebulaHostRegisterMethod(h, cls.as_ptr(), method.as_ptr(), Some(world_broadcast), log_ptr) != 1 {
        NebulaHostDestroy(h);
        return Err("注册 世界.广播 失败".to_string());
    }

    // 装载两个模组插件：都订阅 [事件]玩家死亡。
    let path_drop = cs("pkg/掉落/main.n");
    let path_achieve = cs("pkg/成就/main.n");
    let id_drop = cs("掉落");
    let id_achieve = cs("成就");
    let src_drop = cs(PLUGIN_DROP);
    let src_achieve = cs(PLUGIN_ACHIEVE);
    if NebulaHostLoadPlugin(h, id_drop.as_ptr(), path_drop.as_ptr(), src_drop.as_ptr()) != 1
        || NebulaHostLoadPlugin(h, id_achieve.as_ptr(), path_achieve.as_ptr(), src_achieve.as_ptr()) != 1
    {
        NebulaHostDestroy(h);
        return Err("装载插件失败".to_string());
    }
    if NebulaHostEpoch(h) != 2 {
        NebulaHostDestroy(h);
        return Err("两个插件装载后 epoch 应为 2".to_string());
    }

    let main_path = cs("pkg/main.n");
    let main_src = cs(MAIN_SCRIPT);
    if NebulaHostCompile(h, main_path.as_ptr(), main_src.as_ptr()) != 1 {
        NebulaHostDestroy(h);
        return Err("编译主词库失败".to_string());
    }
    let diags = take(NebulaHostDiagnostics(h));
    if diags.contains("\"level\":\"error\"") {
        NebulaHostDestroy(h);
        return Err(format!("主词库有 error 诊断：{diags}"));
    }

    // 事件声明查询：主词库与插件都应声明了「玩家死亡」。
    let main_events = take(NebulaHostEventTriggers(h));
    if main_events != "[\"玩家死亡\"]" {
        NebulaHostDestroy(h);
        return Err(format!("主词库事件名不符：{main_events}"));
    }
    let drop_events = take(NebulaHostPluginEventTriggers(h, id_drop.as_ptr()));
    if drop_events != "[\"玩家死亡\"]" {
        NebulaHostDestroy(h);
        return Err(format!("掉落插件事件名不符：{drop_events}"));
    }

    // 聚合分发：只跑订阅了该事件的插件，按 id 排序收集输出。
    let event = cs("玩家死亡");
    let payload = cs("{\"玩家\":\"Steve\"}");
    let all = take(NebulaHostDispatchAll(h, event.as_ptr(), payload.as_ptr()));
    let parsed: serde_json::Value =
        serde_json::from_str(&all).map_err(|e| format!("DispatchAll 结果不是 JSON：{e}"))?;
    let outputs = parsed["outputs"].as_array().cloned().unwrap_or_default();
    if outputs.len() != 2 {
        NebulaHostDestroy(h);
        return Err(format!("DispatchAll 应聚合 2 个插件输出：{all}"));
    }
    if parsed["epoch"] != 2 {
        NebulaHostDestroy(h);
        return Err(format!("DispatchAll 应携带 epoch=2：{all}"));
    }
    let ids: Vec<String> = outputs
        .iter()
        .filter_map(|o| o["id"].as_str().map(str::to_string))
        .collect();
    if !ids.iter().any(|id| id == "掉落") || !ids.iter().any(|id| id == "成就") {
        NebulaHostDestroy(h);
        return Err(format!("DispatchAll 输出插件 id 不符：{all}"));
    }
    for o in &outputs {
        let text = o["text"].as_str().unwrap_or_default();
        if !text.contains("已广播") || !text.contains("Steve") {
            NebulaHostDestroy(h);
            return Err(format!("插件输出应来自 世界.广播 回调：{o}"));
        }
    }

    // 单插件事件回调（结构化结果）。
    let one = take(NebulaHostDispatchPluginResult(
        h,
        id_achieve.as_ptr(),
        event.as_ptr(),
        payload.as_ptr(),
    ));
    if !one.contains("\"ok\":true") || !one.contains("已广播:成就:Steve") {
        NebulaHostDestroy(h);
        return Err(format!("单插件事件回调结果不符：{one}"));
    }

    // 主词库自身的事件回调（结构化结果）。
    let main_dispatch = take(NebulaHostDispatchResult(h, event.as_ptr(), payload.as_ptr()));
    if !main_dispatch.contains("\"ok\":true") || !main_dispatch.contains("已广播:主:Steve") {
        NebulaHostDestroy(h);
        return Err(format!("主词库事件回调结果不符：{main_dispatch}"));
    }

    // 宿主日志应收到三次广播：两个插件 + 主词库。
    let recorded = log.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for expect in ["掉落:Steve", "成就:Steve", "主:Steve"] {
        if !recorded.iter().any(|r| r == expect) {
            NebulaHostDestroy(h);
            return Err(format!("宿主未记录广播 {expect}：{recorded:?}"));
        }
    }
    println!("宿主广播日志：{recorded:?}");
    println!("DispatchAll: {all}");

    NebulaHostDestroy(h);
    take(NebulaClose());
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("game-mod 失败：{e}");
        std::process::exit(1);
    }
    println!("game-mod OK");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// headless 测试：不启动任何游戏服务端，直接跑宿主方法 + 事件回调 + DispatchAll。
    #[test]
    fn headless_mod_dispatch_all() {
        run().expect("headless 模组示例应通过");
    }
}
