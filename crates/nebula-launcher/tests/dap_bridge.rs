//! 面板 WS→DAP 桥的端到端测试：spawn 真正的 `--dap-stdio` 宿主，
//! 覆盖「启动会话 → 断点命中 → 取暂停现场变量树 → 继续 → 停止」。

use std::fs;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const PROGRAM: &str = "\n问候:你好\n\n[f]main\n甲:1\n乙:%甲%\n你好，%乙%\n";
const BREAK_LINE: i64 = 6;

fn hex_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.as_bytes() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn call(action: &str, mut payload: Value) -> Value {
    payload["action"] = json!(action);
    nebula::builtins::debug_session::handle(&hex_encode(&payload.to_string()))
}

#[test]
fn bridge_captures_live_scopes_at_breakpoint() {
    nebula::init();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let root = std::env::temp_dir().join(format!("nebula-bridge-{}-{stamp}", std::process::id()));
    let private = root.join("private");
    fs::create_dir_all(&private).expect("建临时目录");
    nebula::base::paths::set_app_dir_force(&root.to_string_lossy());
    fs::write(private.join("probe.n"), PROGRAM).expect("写调试词库");
    nebula::builtins::debug_session::set_adapter_exe(env!("CARGO_BIN_EXE_nebula-launcher"));

    let started = call("start", json!({
        "path": "private/probe.n",
        "content": PROGRAM,
        "trigger": "main",
        "breakpoints": [BREAK_LINE],
        "stopOnEntry": false,
    }));
    assert_eq!(started["ok"], json!(true), "启动失败：{started}");
    let program = started["program"].as_str().unwrap_or("").to_string();

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stopped = false;
    while Instant::now() < deadline {
        let polled = call("poll", json!({}));
        let events = polled["events"].as_array().cloned().unwrap_or_default();
        if events.iter().any(|e| e["event"] == "stopped") {
            stopped = true;
            break;
        }
        if polled["finished"] == json!(true) {
            panic!("调试会话在断点前就结束了：{polled}");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(stopped, "没有收到 stopped 事件");

    let scopes = call("scopes", json!({}));
    assert_eq!(scopes["ok"], json!(true), "scopes 失败：{scopes}");
    assert_eq!(scopes["line"], json!(BREAK_LINE), "暂停行不对：{scopes}");
    let empty_scopes: Vec<Value> = Vec::new();
    let names: Vec<&str> = scopes["scopes"]
        .as_array()
        .unwrap_or(&empty_scopes)
        .iter()
        .filter_map(|scope| scope["name"].as_str())
        .collect();
    assert!(names.contains(&"main"), "函数作用域应以函数名分组：{names:?}");
    // 词库顶层变量属于文件作用域，调试器不再把它和函数内变量混成「全局」
    assert!(
        names.contains(&"文件作用域变量"),
        "缺少文件作用域：{names:?}"
    );
    // 侧栏「调用堆栈」直接吃 scopes 返回的 frames，必须带名字与行号
    let frames = scopes["frames"].as_array().cloned().unwrap_or_default();
    assert!(!frames.is_empty(), "缺少栈帧：{scopes}");
    assert!(
        frames.iter().any(|frame| frame["name"] == json!("main")),
        "栈帧应包含触发词 main：{scopes}"
    );
    assert_eq!(
        frames.iter().map(|f| f["line"].clone()).next(),
        Some(json!(BREAK_LINE)),
        "栈帧行号不对：{scopes}"
    );
    let picked = call("scopes", json!({ "frameId": frames[0]["id"].clone() }));
    assert_eq!(picked["frameId"], frames[0]["id"], "选中帧应回传：{picked}");
    assert_eq!(picked["line"], json!(BREAK_LINE), "选中帧行号不对：{picked}");
    let rendered = scopes.to_string();
    assert!(
        rendered.contains("甲") || rendered.contains("乙"),
        "暂停现场应带变量值：{rendered}"
    );

    let continued = call("continue", json!({}));
    assert_eq!(continued["ok"], json!(true), "continue 失败：{continued}");
    let stopped_reply = call("stop", json!({}));
    assert_eq!(stopped_reply["ok"], json!(true), "stop 失败：{stopped_reply}");
    assert!(
        !std::path::Path::new(&program).exists(),
        "临时词库应被清理：{program}"
    );

    let _ = fs::remove_dir_all(&root);
}
