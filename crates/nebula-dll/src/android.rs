//! Android 专用启动入口（仅在 `--features full` 下编译）。
//!
//! 等价于 `nebula-host` 的 `main`：构造插件列表 → 逐个 `init` / `start`。
//! `opui` 插件在 `start` 阶段会释放内嵌的启动模板、运行 `start.n`（拉起 `:8080` HTTP
//! 服务器）、注册 `/nebula` 控制面板路由。桌面宿主用常驻 `loop` 保持进程；这里把引擎
//! **泄漏**以求常驻（应用生命周期即引擎生命周期）。
//!
//! 导出：
//!   - `NebulaRun(cfgJSON)`   启动插件与服务，`cfgJSON` 形如 `{"appDir":"...","listen":"127.0.0.1:8080"}`
//!   - `NebulaGetOpuiUrl()`   控制面板访问路径（固定 `/nebula`）

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use nebula_engine::{Engine, EngineConfig};
use serde_json::json;

/// 是否已启动（幂等保护：重复调用直接回读结果）。
static STARTED: AtomicBool = AtomicBool::new(false);
/// 最近一次启动结果信封（供重复调用回读）。
static RUNTIME_INFO: Mutex<Option<String>> = Mutex::new(None);

/// 启动全部插件与 HTTP 服务。
///
/// # Safety
/// `cfg_json` 若非空，必须是有效的、以 NUL 结尾的 C 字符串。
#[no_mangle]
pub extern "C" fn NebulaRun(cfg_json: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    crate::guard(|| {
        // 幂等：已启动则回读既有结果。
        if STARTED.load(Ordering::SeqCst) {
            if let Some(info) = RUNTIME_INFO.lock().ok().and_then(|g| g.clone()) {
                return info;
            }
        }

        let raw = unsafe { crate::cstr(cfg_json) };
        let cfg: serde_json::Value =
            serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));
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

        // 环境变量与工作目录：opui 的启动编排据此释放并运行 `start.n`。
        std::env::set_var("NEBULA_APP_DIR", &app_dir);
        std::env::set_var("NEBULA_HTTP_LISTEN", &listen);
        let _ = std::fs::create_dir_all(&app_dir);
        let _ = std::env::set_current_dir(&app_dir);
        // 同步 DLL 的 appDir（供 `NebulaGetAppDir` 读取）。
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
        // 常驻：泄漏引擎，保持插件与其注册表存活（路由表是进程级全局，服务器已在运行）。
        let _alive: &'static Engine = Box::leak(engine);

        let info = crate::ok_env(json!({ "listen": listen, "opuiUrl": "/nebula" }));
        STARTED.store(true, Ordering::SeqCst);
        if let Ok(mut g) = RUNTIME_INFO.lock() {
            *g = Some(info.clone());
        }
        info
    })
}

/// 控制面板访问路径，固定 `/nebula`。
#[no_mangle]
pub extern "C" fn NebulaGetOpuiUrl() -> *mut std::os::raw::c_char {
    crate::guard(|| crate::ok_env(json!("/nebula")))
}

/// 插件清单（与 `crates/nebula-host/src/plugins.rs` 一致；依赖拓扑由引擎解析）。
fn plugin_list() -> Vec<Box<dyn nebula_engine::Plugin>> {
    vec![
        Box::new(nebula_plugin_opui::OpuiPlugin::new()),
        Box::new(nebula_plugin_opui_server::OpuiServerPlugin::new()),
        Box::new(nebula_plugin_dic_build::DicBuildPlugin::new()),
        Box::new(nebula_plugin_cloudtool::CloudToolPlugin::new()),
        Box::new(nebula_plugin_http::HttpPlugin::new()),
        Box::new(nebula_plugin_system::SystemPlugin::new()),
        Box::new(nebula_plugin_bot_qq::QqBotPlugin::new()),
        Box::new(nebula_plugin_bot_feishu::FeiShuBotPlugin::new()),
        Box::new(nebula_plugin_bot_yunhu::YunHuBotPlugin::new()),
        Box::new(nebula_plugin_bot_secluded::SecludedBotPlugin::new()),
    ]
}
