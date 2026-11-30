use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::{Engine, EngineConfig};
use serde_json::json;

static STARTED: AtomicBool = AtomicBool::new(false);
static RUNTIME_INFO: Mutex<Option<String>> = Mutex::new(None);

/// 启动词库库与 HTTP 服务（Android 入口）。
#[no_mangle]
pub extern "C" fn NebulaRun(cfg_json: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    crate::ffi::guard(|| {
        if STARTED.load(Ordering::SeqCst) {
            if let Some(info) = RUNTIME_INFO.lock().ok().and_then(|g| g.clone()) {
                return info;
            }
        }

        let raw = unsafe { crate::ffi::cstr(cfg_json) };
        let cfg: serde_json::Value = serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));
        let app_dir = cfg
            .get("appDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if app_dir.is_empty() {
            return crate::ffi::err_env("NebulaRun 缺少 appDir");
        }
        let listen = cfg
            .get("listen")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "127.0.0.1:8080".to_string());

        let _ = std::fs::create_dir_all(&app_dir);
        if let Err(e) = std::env::set_current_dir(&app_dir) {
            return crate::ffi::err_env(format!("切换工作目录失败：{e}"));
        }
        // 平台下发数据目录：锁定后 `$设置工作目录` 不再覆盖。
        crate::layout::lock_app_dir(&app_dir);
        crate::httpd::set_default_listen(&listen);
        if let Ok(mut g) = super::app_dir().lock() {
            *g = app_dir.clone();
        }
        // Android 端 pkg/ 与 start.n 都在 appDir 下。
        crate::layout::set_program_dir(&app_dir);

        let config = EngineConfig {
            log_dir: String::new(),
            debug: super::debug_flag().load(Ordering::SeqCst),
        };
        let mut engine = Box::new(Engine::new(config));
        if let Err(e) = engine.run() {
            return crate::ffi::err_env(format!("启动失败：{}", e));
        }
        // 与桌面启动器一致：优先执行 `<appDir>/start/` 目录（合并目录下全部 .n 后跑 main）。
        // 启动词库的 [f]初始化 会 $创建服务器$ + .启动()，[f]main 广播服务器启动给面板库挂路由。
        // 没有 start/ 时回退到单个 start.n；错误必须回传，否则宿主只能看到 ok 却白屏。
        let root = std::path::Path::new(&app_dir);
        let start_dir = root.join("start");
        let boot = if start_dir.is_dir() {
            engine.run_start_dir(&start_dir)
        } else {
            let file = root.join("start.n");
            if file.is_file() {
                engine.run_start(&file)
            } else {
                Ok(String::new())
            }
        };
        if let Err(e) = boot {
            return crate::ffi::err_env(format!("启动词库执行失败：{e}"));
        }
        let _alive: &'static Engine = Box::leak(engine);

        let info = crate::ffi::ok_env(json!({ "listen": listen, "opuiUrl": "/nebula" }));
        STARTED.store(true, Ordering::SeqCst);
        if let Ok(mut g) = RUNTIME_INFO.lock() {
            *g = Some(info.clone());
        }
        info
    })
}

/// 应用根路径（控制面板已移除，Android 壳可加载根路径）。
#[no_mangle]
pub extern "C" fn NebulaGetOpuiUrl() -> *mut std::os::raw::c_char {
    crate::ffi::guard(|| crate::ffi::ok_env(json!("/nebula")))
}
