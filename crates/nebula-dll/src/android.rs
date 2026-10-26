use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use nebula_engine::{Engine, EngineConfig};
use serde_json::json;

static STARTED: AtomicBool = AtomicBool::new(false);
static RUNTIME_INFO: Mutex<Option<String>> = Mutex::new(None);

/// 启动全部插件与 HTTP 服务。
#[no_mangle]
pub extern "C" fn NebulaRun(cfg_json: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    crate::guard(|| {
        if STARTED.load(Ordering::SeqCst) {
            if let Some(info) = RUNTIME_INFO.lock().ok().and_then(|g| g.clone()) {
                return info;
            }
        }

        let raw = unsafe { crate::cstr(cfg_json) };
        let cfg: serde_json::Value = serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));
        let app_dir = cfg
            .get("appDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if app_dir.is_empty() {
            return crate::err_env("NebulaRun 缺少 appDir");
        }
        let listen = cfg
            .get("listen")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "127.0.0.1:8080".to_string());

        std::env::set_var("NEBULA_APP_DIR", &app_dir);
        std::env::set_var("NEBULA_HTTP_LISTEN", &listen);
        let _ = std::fs::create_dir_all(&app_dir);
        let _ = std::env::set_current_dir(&app_dir);
        if let Ok(mut g) = crate::app_dir().lock() {
            *g = app_dir.clone();
        }

        let config = EngineConfig {
            data_dir: app_dir.clone(),
            log_dir: String::new(),
            debug: crate::debug_flag().load(Ordering::SeqCst),
        };
        let mut engine = Box::new(Engine::new(config));
        for p in plugin_list() {
            engine.add_plugin(p);
        }
        if let Err(e) = engine.run() {
            return crate::err_env(format!("启动失败：{}", e));
        }
        let _alive: &'static Engine = Box::leak(engine);

        let info = crate::ok_env(json!({ "listen": listen, "opuiUrl": "/nebula" }));
        STARTED.store(true, Ordering::SeqCst);
        if let Ok(mut g) = RUNTIME_INFO.lock() {
            *g = Some(info.clone());
        }
        info
    })
}

/// 控制面板访问路径，固定 /nebula。
#[no_mangle]
pub extern "C" fn NebulaGetOpuiUrl() -> *mut std::os::raw::c_char {
    crate::guard(|| crate::ok_env(json!("/nebula")))
}

/// 插件清单（与 crates/nebula-host/src/plugins.rs 一致；依赖拓扑由引擎解析）。
fn plugin_list() -> Vec<Box<dyn nebula_engine::Plugin>> {
    vec![
        Box::new(nebula_plugin_opui::OpuiPlugin::new()),
        Box::new(nebula_plugin_dic_build::DicBuildPlugin::new()),
        Box::new(nebula_plugin_cloudtool::CloudToolPlugin::new()),
        Box::new(nebula_plugin_dic_loader::DicLoaderPlugin::new()),
    ]
}
