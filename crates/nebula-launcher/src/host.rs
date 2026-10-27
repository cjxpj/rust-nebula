//! 宿主生命周期：静态链接进启动器（`nebula-launcher`），也可编译为
//! `nebula_host` 动态库单独分发。只装配引擎与同步词库库，不加载任何 Rust 插件，
//! 也不查找 / 复制启动词库——`start.n` 由启动器在 [run] 之后显式传给 [run_start]。
//!
//! Rust 侧直接用 [create] / [run] / [run_start] / [stop] / [serving]；
//! 动态库侧导出 `NebulaHostCreate` / `NebulaHostRun` / `NebulaHostRunStart` /
//! `NebulaHostStop` / `NebulaHostServing` / `NebulaFreeString`。

use std::ffi::{c_char, c_int, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nebula_engine::{Engine, EngineConfig};

/// 宿主操作结果：成功为返回数据，失败为错误信息。
pub type HostResult = Result<serde_json::Value, String>;

struct HostState {
    engine: Engine,
}

static STATE: Mutex<Option<HostState>> = Mutex::new(None);

fn state() -> &'static Mutex<Option<HostState>> {
    &STATE
}

fn ok_env(data: serde_json::Value) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": true, "data": data }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

fn err_env(msg: impl Into<String>) -> String {
    serde_json::to_string(&serde_json::json!({ "ok": false, "error": msg.into() }))
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"结果序列化失败\"}".to_string())
}

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

fn to_cstring(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => c.into_raw(),
        Err(e) => {
            let cleaned: Vec<u8> = e.into_vec().into_iter().filter(|b| *b != 0).collect();
            CString::new(cleaned)
                .unwrap_or_else(|_| CString::new("").expect("empty"))
                .into_raw()
        }
    }
}

fn guard<F: FnOnce() -> String>(f: F) -> *mut c_char {
    let out = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(s) => s,
        Err(_) => err_env("内部异常：panic 已被捕获"),
    };
    to_cstring(out)
}

/// 把 Rust 侧结果包成宿主信封。
fn envelope(r: HostResult) -> String {
    match r {
        Ok(data) => ok_env(data),
        Err(msg) => err_env(msg),
    }
}

/// 解析路径来源：当前目录 → 可执行文件附近的仓库 / 运行时目录。
fn first_existing(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|p| p.exists())
}

fn pkg_source(program_dir: Option<&Path>) -> Option<PathBuf> {
    let mut c = Vec::new();
    if let Some(dir) = program_dir {
        c.push(dir.join("pkg"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        c.push(cwd.join("pkg"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            c.push(dir.join("pkg"));
            if let Some(parent) = dir.parent() {
                if let Some(root) = parent.parent() {
                    c.push(root.join("pkg"));
                }
            }
        }
    }
    first_existing(c)
}

/// 创建引擎并同步词库库。
#[no_mangle]
pub extern "C" fn NebulaHostCreate(cfg_json: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(cfg_json) };
        envelope(create(&raw))
    })
}

/// 创建引擎并同步库（Rust 侧入口，启动器静态链接时直接调用）。
pub fn create(cfg_json: &str) -> HostResult {
    let cfg: serde_json::Value =
        serde_json::from_str(cfg_json.trim()).unwrap_or_else(|_| serde_json::json!({}));
    // 工作目录由启动器切换；默认文件（start.n / private / public 等）不由宿主释放，
    // 统一由启动词库在 `$设置工作目录` 之后调用 `pkg/初始化` 检测并加载。
    if std::env::current_dir().map_or(true, |d| d.as_os_str().is_empty()) {
        return Err("无法确定工作目录".to_string());
    }
    let log_dir = cfg
        .get("logDir")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let debug = cfg.get("debug").and_then(|v| v.as_bool()).unwrap_or(false);
    let program_dir = cfg
        .get("programDir")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if let Some(addr) = cfg.get("listen").and_then(|v| v.as_str()) {
        nebula_engine::httpd::set_default_listen(addr);
    }
    if let Some(cache) = cfg.get("dicCache").and_then(|v| v.as_bool()) {
        nebula_engine::runner::set_dic_cache(Some(cache));
    }

    {
        let guard = state().lock().unwrap();
        if guard.is_some() {
            return Err("引擎已创建，请勿重复调用".to_string());
        }
    }

    if !program_dir.is_empty() {
        nebula_engine::layout::set_program_dir(&program_dir);
    }
    let program_path = if program_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&program_dir))
    };
    let pkg_src = pkg_source(program_path.as_deref());
    let mut synced = Vec::new();
    if let Some(src) = pkg_src.as_deref() {
        synced = nebula_engine::startup::sync_packages(src, &nebula_engine::layout::pkg_root());
    }

    let engine = Engine::new(EngineConfig {
        data_dir: String::new(),
        log_dir,
        debug,
    });
    *state().lock().unwrap() = Some(HostState { engine });
    Ok(serde_json::json!({
        "syncedPackages": synced,
        "pkgRoot": nebula_engine::layout::pkg_root().to_string_lossy(),
    }))
}

/// 启动引擎运行环境（不执行启动词库）。
#[no_mangle]
pub extern "C" fn NebulaHostRun() -> *mut c_char {
    guard(|| envelope(run()))
}

/// 启动引擎运行环境（Rust 侧入口）；启动词库由启动器随后调用 [run_start]。
pub fn run() -> HostResult {
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return Err("宿主状态锁已损坏".to_string()),
    };
    let Some(s) = guard.as_mut() else {
        return Err("引擎尚未创建".to_string());
    };
    if let Err(e) = s.engine.run() {
        return Err(e.to_string());
    }
    Ok(serde_json::json!({ "running": true }))
}

/// 执行启动词库（由启动器显式加载 `<运行时目录>/start.n`）。
#[no_mangle]
pub extern "C" fn NebulaHostRunStart(path: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(path) };
        envelope(run_start(&raw))
    })
}

/// 执行启动词库（Rust 侧入口）。
pub fn run_start(path: &str) -> HostResult {
    let path = path.trim();
    if path.is_empty() {
        return Err("启动词库路径为空".to_string());
    }
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return Err("宿主状态锁已损坏".to_string()),
    };
    let Some(s) = guard.as_mut() else {
        return Err("引擎尚未创建".to_string());
    };
    match s.engine.run_start(Path::new(path)) {
        Ok(out) => Ok(serde_json::json!({
            "startup": path,
            "output": out,
        })),
        Err(e) => Err(format!("启动词库执行失败：{}", e)),
    }
}

#[no_mangle]
pub extern "C" fn NebulaHostStop() -> *mut c_char {
    guard(|| envelope(stop()))
}

/// 停止引擎（Rust 侧入口）。
pub fn stop() -> HostResult {
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return Err("宿主状态锁已损坏".to_string()),
    };
    let Some(s) = guard.as_mut() else {
        return Ok(serde_json::json!({ "stopped": false }));
    };
    s.engine
        .stop()
        .map(|_| serde_json::json!({ "stopped": true }))
        .map_err(|e| format!("停止失败：{}", e))
}

/// 是否有 HTTP 服务在监听（启动器据此判断是否退出）。
#[no_mangle]
pub extern "C" fn NebulaHostServing() -> c_int {
    serving() as c_int
}

/// 是否有 HTTP 服务在监听（Rust 侧入口）。
pub fn serving() -> bool {
    std::panic::catch_unwind(|| nebula_engine::httpd::all().iter().any(|s| s.is_running()))
        .unwrap_or(false)
}

/// 释放本库返回的 C 字符串。
#[no_mangle]
pub extern "C" fn NebulaFreeString(s: *mut c_char) {
    if !s.is_null() {
        unsafe {
            drop(CString::from_raw(s));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_app(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_host_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn run_then_launcher_start_dic() {
        let base = temp_app("run");
        let app = base.join("NebulaData");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(pkg.join("演示库")).unwrap();
        std::fs::write(
            pkg.join("演示库").join("nebula.ini"),
            "名称 = 演示库\n版本 = 1.0.0\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("演示库").join("main.n"),
            "\n[公开函数]启动\n$写文件 %库目录%/started.txt 1$\n",
        )
        .unwrap();
        let start = base.join("start.n");
        std::fs::write(
            &start,
            "库:$引入 演示库$\n\n[f]main\n$库.启动$\n应用已启动\n",
        )
        .unwrap();

        let cfg = serde_json::json!({
            "programDir": base.to_string_lossy(),
        });
        let old = std::env::current_dir().unwrap();
        std::env::set_current_dir(&app).unwrap();
        let c = CString::new(cfg.to_string()).unwrap();
        let create_ptr = NebulaHostCreate(c.as_ptr());
        let out = unsafe { CStr::from_ptr(create_ptr) }
            .to_string_lossy()
            .into_owned();
        NebulaFreeString(create_ptr);
        let env: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(env["ok"], serde_json::json!(true), "{out}");

        // 宿主只启动运行环境：不查找、不执行 start.n。
        let run_ptr = NebulaHostRun();
        let run_out = unsafe { CStr::from_ptr(run_ptr) }
            .to_string_lossy()
            .into_owned();
        NebulaFreeString(run_ptr);
        let env: serde_json::Value = serde_json::from_str(&run_out).unwrap();
        assert_eq!(env["ok"], serde_json::json!(true), "{run_out}");
        assert!(
            !pkg.join("演示库").join("started.txt").exists(),
            "宿主 run 不应执行启动词库"
        );

        // 启动器显式加载启动词库。
        let start_arg = CString::new(start.to_string_lossy().to_string()).unwrap();
        let start_ptr = NebulaHostRunStart(start_arg.as_ptr());
        let start_out = unsafe { CStr::from_ptr(start_ptr) }
            .to_string_lossy()
            .into_owned();
        NebulaFreeString(start_ptr);
        let env: serde_json::Value = serde_json::from_str(&start_out).unwrap();
        assert_eq!(env["ok"], serde_json::json!(true), "{start_out}");
        assert_eq!(
            env["data"]["startup"],
            serde_json::json!(start.to_string_lossy()),
            "{start_out}"
        );
        assert!(
            pkg.join("演示库").join("started.txt").is_file(),
            "启动词库应引入库并调用其启动函数"
        );

        let stop_ptr = NebulaHostStop();
        NebulaFreeString(stop_ptr);
        let _ = std::env::set_current_dir(&old);
        let _ = std::fs::remove_dir_all(&base);
    }
}
