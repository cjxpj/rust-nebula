//! 运行监听插件库：初始化、广播登记面板事件、开关落盘与数据接口。

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

static SERIAL: Mutex<()> = Mutex::new(());

fn prepare(tag: &str) -> (PathBuf, PathBuf) {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = std::env::temp_dir().join(format!("nebula-monitor-plugin-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private/system/config")).unwrap();
    let src = assets.join("pkg").join("运行监听");
    let dst = app.join("pkg").join("运行监听");
    copy_dir(&src, &dst);
    nebula::layout::set_program_dir(&app.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();
    (assets, app)
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

#[test]
fn runtime_monitor_plugin_events_and_config() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    nebula::monitor::set_enabled(false);
    nebula::broadcast::clear();
    let (_assets, app) = prepare("events");

    let main = app.join("pkg/运行监听/main.n");
    let dic = nebula::NebulaDic::from_file(&main.to_string_lossy()).expect("加载 运行监听 失败");
    let out = nebula::runner::dic_run(&dic, "main");
    assert!(out.trim().is_empty(), "初始化不应输出内容：{out}");

    let reg = nebula::broadcast::register_from_dic(&dic);
    assert!(reg > 0, "应登记 [广播函数]服务器启动");
    let sent = nebula::broadcast::emit("服务器启动", &nebula::Value::Str("-".into()));
    assert!(sent > 0, "服务器启动 应触发广播");

    let mut ready = false;
    for _ in 0..80 {
        if !nebula::runtime_bus::emit("monitor_status", &serde_json::json!({})).is_empty() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(ready, "monitor_status 未注册到事件总线");

    let ev = |name: &str, data: serde_json::Value| -> serde_json::Value {
        let outs = nebula::runtime_bus::emit(name, &data);
        assert_eq!(outs.len(), 1, "{name} 应返回一个响应：{outs:?}");
        outs[0].clone()
    };

    let st = ev("monitor_status", serde_json::json!({}));
    assert_eq!(st["enabled"], false, "{st}");

    let on = ev("monitor_save", serde_json::json!({"enabled": true}));
    assert_eq!(on["enabled"], true, "{on}");
    assert!(nebula::monitor::active());
    let saved = std::fs::read_to_string(app.join("private/system/config/运行监听.json")).unwrap();
    assert!(saved.contains("true"), "开关应落盘：{saved}");

    let data = ev("monitor_data", serde_json::json!({}));
    assert_eq!(data["enabled"], true, "{data}");
    assert!(data["summary"].is_object(), "{data}");
    assert!(data["runs"].is_array(), "{data}");

    let cleared = ev("monitor_clear", serde_json::json!({}));
    assert_eq!(cleared["ok"], true, "{cleared}");

    let off = ev("monitor_save", serde_json::json!({"enabled": false}));
    assert_eq!(off["enabled"], false, "{off}");
    assert!(!nebula::monitor::active());

    // 重新广播服务器启动：按落盘配置恢复监听（此时配置为关闭，保持关闭）。
    nebula::broadcast::emit("服务器启动", &nebula::Value::Str("-".into()));
    std::thread::sleep(Duration::from_millis(80));
    assert!(!nebula::monitor::active());

    let _ = std::fs::remove_dir_all(&app);
}
