//! 面板自动化应用的宿主生命周期：装配引擎、同步词库库、执行 `start.n`。
//!
//! 这里是 `nebula-launcher`（应用侧）而不是语言 SDK 的一部分：
//! 语言能力全部来自 [`nebula`]，本模块只负责进程级编排，不导出 C ABI。
//!
//! 顺序固定为 [`create`] → [`run`] → [`run_start`]；`run` 只准备运行环境，
//! 启动词库由启动器随后显式交给 [`run_start`]，宿主不查找、不复制 `start.n`。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nebula::{Engine, EngineConfig};

/// 宿主操作结果：成功为返回数据，失败为错误信息。
pub type HostResult = Result<serde_json::Value, String>;

struct HostState {
    engine: Engine,
}

static STATE: Mutex<Option<HostState>> = Mutex::new(None);

fn state() -> &'static Mutex<Option<HostState>> {
    &STATE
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
pub fn create(cfg_json: &str) -> HostResult {
    let cfg: serde_json::Value =
        serde_json::from_str(cfg_json.trim()).unwrap_or_else(|_| serde_json::json!({}));
    // 工作目录由启动器切换；默认文件（start.n / private / public 等）由启动器在
    // 启动词库执行完毕、数据目录系统变量生效之后统一加载，宿主 create / run 不碰默认文件。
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
        nebula::httpd::set_default_listen(addr);
    }
    if let Some(cache) = cfg.get("dicCache").and_then(|v| v.as_bool()) {
        nebula::runner::set_dic_cache(Some(cache));
    }

    {
        let guard = state().lock().unwrap();
        if guard.is_some() {
            return Err("引擎已创建，请勿重复调用".to_string());
        }
    }

    if !program_dir.is_empty() {
        nebula::layout::set_program_dir(&program_dir);
    }
    let program_path = if program_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&program_dir))
    };
    let pkg_src = pkg_source(program_path.as_deref());
    let mut synced = Vec::new();
    if let Some(src) = pkg_src.as_deref() {
        synced = nebula_pkg::sync_packages(src, &nebula::layout::pkg_root());
    }
    // 给带 `模块` 的内置 / 已安装库补 lock，运行时的模块路径引入才能离线解析。
    let locked = nebula_pkg::ensure_lock(&nebula::layout::pkg_root()).unwrap_or(0);

    let engine = Engine::new(EngineConfig {
        data_dir: String::new(),
        log_dir,
        debug,
    });
    *state().lock().unwrap() = Some(HostState { engine });
    Ok(serde_json::json!({
        "syncedPackages": synced,
        "lockedPackages": locked,
        "pkgRoot": nebula::layout::pkg_root().to_string_lossy(),
    }))
}

/// 启动引擎运行环境（不执行启动词库）。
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
    // 面板 WS 接口必须早于 start.n 注册，这样 `$创建服务器 :8080$` 建好的服务器
    // 才能在同一张全局路由表上找到 /nebula 端点。
    crate::panel_api::install();
    Ok(serde_json::json!({ "running": true }))
}

/// 执行启动词库（由启动器显式加载 `<运行时目录>/start.n`）。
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

/// 默认文件就绪后载入启动库（`启动 = true`），并广播核心服务器地址。
pub fn boot_libraries() -> HostResult {
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return Err("宿主状态锁已损坏".to_string()),
    };
    let Some(s) = guard.as_mut() else {
        return Err("引擎尚未创建".to_string());
    };
    let report = crate::libraries::boot_auto_libraries(&s.engine)?;
    Ok(report.json())
}

/// 停止引擎。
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
pub fn serving() -> bool {
    std::panic::catch_unwind(|| nebula::httpd::all().iter().any(|s| s.is_running()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_app(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_test_{}_{}_{}",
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
        let data_root = base.join("data");
        let app = data_root.join("NebulaData");
        let pkg = base.join("pkg");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&data_root).unwrap();
        std::fs::create_dir_all(pkg.join("演示库")).unwrap();
        std::fs::write(
            pkg.join("演示库").join("nebula.ini"),
            "名称 = 演示库\n版本 = 1.0.0\n启动 = true\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("演示库").join("main.n"),
            "\n[f]初始化\n$写文件 %库目录%/lib_init.txt 1$\n配:$读配置 private/system/config.yaml 演示.值 未读到$\n$写文件 %库目录%/config_seen.txt %配%$\n\n[广播函数]服务器启动 服务器\n$写文件 %库目录%/started.txt 1$\n",
        )
        .unwrap();
        // 工作目录里已有 private/system（缺 config.yaml），默认文件必须按文件补齐，而不是整目录跳过。
        std::fs::create_dir_all(app.join("private/system")).unwrap();
        std::fs::write(app.join("private/system/router.n"), "用户路由\n").unwrap();
        let defaults = pkg.join("cjxpj/初始化/资源/默认");
        std::fs::create_dir_all(defaults.join("private/system")).unwrap();
        std::fs::create_dir_all(defaults.join("public")).unwrap();
        std::fs::write(
            defaults.join("private/system/config.yaml"),
            "演示:\n  值: 工作目录生效\n",
        )
        .unwrap();
        std::fs::write(defaults.join("public/index.wn"), "首页\n").unwrap();

        let start = base.join("start.n");
        std::fs::write(
            &start,
            "\n[f]初始化\n$设置系统变量 数据目录 NebulaData$\n$写文件 start_init.txt 1$\n\n[f]main\n应用已启动\n",
        )
        .unwrap();

        let cfg = serde_json::json!({
            "programDir": base.to_string_lossy(),
        });
        let old = std::env::current_dir().unwrap();
        std::env::set_current_dir(&data_root).unwrap();
        let created = create(&cfg.to_string()).expect("create");
        assert!(created["syncedPackages"].is_array(), "{created}");

        // 宿主只启动运行环境：不查找、不执行 start.n。
        run().expect("run");
        assert!(
            !pkg.join("演示库").join("started.txt").exists(),
            "宿主 run 不应执行启动词库"
        );

        // 启动器显式加载启动词库：只设置数据目录、启动服务器，不引入库。
        let started = run_start(&start.to_string_lossy()).expect("run_start");
        assert_eq!(
            started["startup"],
            serde_json::json!(start.to_string_lossy()),
            "{started}"
        );
        assert!(app.join("start_init.txt").is_file(), "数据目录应已切到 NebulaData");
        assert_eq!(
            std::env::current_dir().unwrap().canonicalize().unwrap(),
            data_root.canonicalize().unwrap(),
            "数据目录系统变量不应切换进程 cwd"
        );
        assert!(
            !pkg.join("演示库").join("started.txt").exists(),
            "库不应在 start.n 阶段加载"
        );
        assert!(
            !pkg.join("演示库").join("config_seen.txt").exists(),
            "库初始化不应在默认文件加载前执行"
        );

        // start.n 执行完毕后再加载默认文件：落在 start.n 指定的 NebulaData，已有文件保留。
        let report = crate::defaults::load_defaults().expect("默认文件加载失败");
        assert_eq!(
            report.working_dir,
            app.to_string_lossy(),
            "默认文件应落在 start.n 指定的数据目录"
        );
        assert!(app.join("private/system/config.yaml").is_file());
        assert!(app.join("public/index.wn").is_file());
        assert_eq!(
            std::fs::read_to_string(app.join("private/system/router.n")).unwrap(),
            "用户路由\n",
            "用户已有文件不应被覆盖"
        );

        // 默认文件就绪后再载入 `启动 = true` 的库：此时库初始化能读到数据目录里的 private。
        let booted = boot_libraries().expect("启动库载入失败");
        assert_eq!(booted["count"], 1, "{booted}");
        assert!(booted["libs"].to_string().contains("演示库"), "{booted}");
        for _ in 0..200 {
            if pkg.join("演示库").join("started.txt").is_file() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            std::fs::read_to_string(pkg.join("演示库/config_seen.txt")).unwrap(),
            "工作目录生效",
            "库 [f]初始化 应在默认文件加载后执行"
        );
        assert!(
            pkg.join("演示库").join("started.txt").is_file(),
            "启动库应收到服务器启动广播"
        );

        stop().expect("stop");
        let _ = std::env::set_current_dir(&old);
        let _ = std::fs::remove_dir_all(&base);
    }
}
