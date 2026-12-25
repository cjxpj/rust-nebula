//! 面板自动化应用的宿主生命周期：装配引擎、同步词库库、执行启动文件夹。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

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

fn pkg_source(program_dir: Option<&Path>) -> Option<PathBuf> {
    // pkg 由启动器直接从内嵌资源释放到运行目录（programDir）；运行时 pkg 根与它相同。
    // 这里只接受外部宿主显式提供的、不同于运行时 pkg 根的来源，避免旧目录反向往回覆盖。
    let target = nebula::base::paths::pkg_root();
    let src = program_dir?.join("pkg");
    (src.exists() && src != target).then_some(src)
}

/// 创建引擎并同步词库库。
pub fn create(cfg_json: &str) -> HostResult {
    let cfg: serde_json::Value =
        serde_json::from_str(cfg_json.trim()).unwrap_or_else(|_| serde_json::json!({}));
    // 工作目录由启动器切换；默认文件（private / public 等）由启动器在
    // 启动词库执行完毕之后统一加载，宿主 create / run 不碰默认文件。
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
        nebula::net::http::set_default_listen(addr);
    }
    if let Some(cache) = cfg.get("dicCache").and_then(|v| v.as_bool()) {
        nebula::runtime::dict::runner::set_disk_cache(Some(cache));
    }

    {
        let guard = state().lock().unwrap();
        if guard.is_some() {
            return Err("引擎已创建，请勿重复调用".to_string());
        }
    }

    if !program_dir.is_empty() {
        nebula::base::paths::set_program_dir(&program_dir);
    }
    let program_path = if program_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&program_dir))
    };
    let pkg_src = pkg_source(program_path.as_deref());
    let mut synced = Vec::new();
    if let Some(src) = pkg_src.as_deref() {
        synced = crate::pkg::sync_packages(src, &nebula::base::paths::pkg_root());
    }

    let engine = Engine::new(EngineConfig {
        log_dir,
        debug,
    });
    *state().lock().unwrap() = Some(HostState { engine });
    Ok(serde_json::json!({
        "syncedPackages": synced,
        "pkgRoot": nebula::base::paths::pkg_root().to_string_lossy(),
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
    Ok(serde_json::json!({ "running": true }))
}

/// 执行单个词库文件（显式调用；启动器默认走 [run_start_dir]）。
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

/// 执行启动文件夹（库形式启动：目录下全部 .n 合并执行 `main`）。
pub fn run_start_dir(path: &str) -> HostResult {
    let path = path.trim();
    if path.is_empty() {
        return Err("启动文件夹路径为空".to_string());
    }
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return Err("宿主状态锁已损坏".to_string()),
    };
    let Some(s) = guard.as_mut() else {
        return Err("引擎尚未创建".to_string());
    };
    match s.engine.run_start_dir(Path::new(path)) {
        Ok(out) => Ok(serde_json::json!({
            "startup": path,
            "output": out,
        })),
        Err(e) => Err(format!("启动文件夹执行失败：{}", e)),
    }
}

/// 执行内嵌字节码启动产物（字节码编译模式）：不读源码，直接执行已编译的启动词库。
pub fn run_start_shared(
    path: &str,
    data: std::sync::Arc<nebula::runtime::core::model::BuildValue>,
) -> HostResult {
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
    match s.engine.run_start_shared(path, data) {
        Ok(out) => Ok(serde_json::json!({
            "startup": path,
            "output": out,
        })),
        Err(e) => Err(format!("启动词库执行失败：{}", e)),
    }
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

/// 完整停机：关闭 HTTP 监听并执行全部停机钩子（数据库、连接池、文件锁、日志、
/// 临时目录等）。正常退出前调用；信号退出由引擎自身的信号线程处理。
pub fn shutdown() -> HostResult {
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return Err("宿主状态锁已损坏".to_string()),
    };
    let Some(s) = guard.as_mut() else {
        return Ok(serde_json::json!({ "stopped": false }));
    };
    let timeout = Duration::from_millis(nebula::host::settings::shutdown_drain_ms());
    s.engine
        .shutdown(timeout)
        .map(|report| {
            serde_json::json!({
                "stopped": true,
                "hooks": report.executed(),
            })
        })
        .map_err(|e| format!("停机失败：{e}"))
}

/// 是否有 HTTP 服务在监听（启动器据此判断是否退出）。
pub fn serving() -> bool {
    std::panic::catch_unwind(|| nebula::net::http::all().iter().any(|s| s.is_running()))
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
        let app = data_root.clone();
        let pkg = base.join("pkg");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&data_root).unwrap();
        std::fs::create_dir_all(pkg.join("演示库")).unwrap();
        std::fs::write(
            pkg.join("演示库").join("nebula.ini"),
            "名称 = 演示库\n版本 = 1.0.0\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("演示库").join("main.n"),
            "\n[f]初始化\n$写文件 %库目录%/lib_init.txt 1$\n配:$读配置 private/system/config/演示.yaml 值 未读到$\n$写文件 %库目录%/config_seen.txt %配%$\n\n[广播函数]服务器启动 服务器\n$写文件 %库目录%/started.txt 1$\n",
        )
        .unwrap();
        // 工作目录里已有核心 private/system（缺各库配置文件），默认文件只校验、不再补写。
        std::fs::create_dir_all(app.join("private/system")).unwrap();
        std::fs::write(app.join("private/system/router.n"), "用户路由\n").unwrap();
        let defaults = pkg.join("初始化/资源/默认");
        std::fs::create_dir_all(defaults.join("private/system/config")).unwrap();
        std::fs::create_dir_all(defaults.join("public")).unwrap();
        std::fs::write(
            defaults.join("private/system/config/演示.yaml"),
            "值: 工作目录生效\n",
        )
        .unwrap();
        std::fs::write(defaults.join("public/index.wn"), "首页\n").unwrap();

        let start = base.join("start.n");
        std::fs::write(
            &start,
            "$引入 演示库$\n\n[f]初始化\n$写文件 start_init.txt 1$\n\n[f]main\n广播 $服务器启动 指针$\n应用已启动\n",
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

        // 启动器只执行启动词库；库由 start.n 自己 `$引入` 并广播。
        let started = run_start(&start.to_string_lossy()).expect("run_start");
        assert_eq!(
            started["startup"],
            serde_json::json!(start.to_string_lossy()),
            "{started}"
        );
        assert!(
            app.join("start_init.txt").is_file(),
            "启动词库应落在数据目录"
        );
        assert_eq!(
            std::env::current_dir().unwrap().canonicalize().unwrap(),
            data_root.canonicalize().unwrap(),
            "启动词库不应切换进程 cwd"
        );
        assert!(
            pkg.join("演示库").join("lib_init.txt").is_file(),
            "start.n 的 `$引入` 应执行库初始化"
        );
        assert_eq!(
            std::fs::read_to_string(pkg.join("演示库/config_seen.txt")).unwrap(),
            "未读到",
            "库初始化早于默认文件：不应依赖 private/ 里的模板文件"
        );
        for _ in 0..200 {
            if pkg.join("演示库").join("started.txt").is_file() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            pkg.join("演示库").join("started.txt").is_file(),
            "start.n 的 `广播 $服务器启动` 应广播到引入库"
        );

        // 已初始化但缺默认文件：直接报错，不生成、不覆盖。
        let err = crate::defaults::load_defaults().expect_err("缺默认文件应报错");
        assert!(err.contains("private/system/config/演示.yaml"), "{err}");
        assert!(err.contains("public/index.wn"), "{err}");
        assert!(
            !app.join("private/system/config/演示.yaml").exists(),
            "缺文件不应被生成：{err}"
        );
        assert!(
            !app.join("public/index.wn").exists(),
            "缺文件不应被生成：{err}"
        );
        assert_eq!(
            std::fs::read_to_string(app.join("private/system/router.n")).unwrap(),
            "用户路由\n",
            "用户已有文件不应被覆盖"
        );

        // 补全后再次校验：通过且保留用户内容。
        std::fs::create_dir_all(app.join("public")).unwrap();
        std::fs::create_dir_all(app.join("private/system/config")).unwrap();
        std::fs::write(app.join("private/system/config/演示.yaml"), "值: 用户配置\n").unwrap();
        std::fs::write(app.join("public/index.wn"), "用户首页\n").unwrap();
        let report = crate::defaults::load_defaults().expect("默认文件校验失败");
        assert_eq!(
            report.working_dir,
            app.to_string_lossy(),
            "默认文件应落在启动器数据目录"
        );
        assert_eq!(
            std::fs::read_to_string(app.join("public/index.wn")).unwrap(),
            "用户首页\n"
        );

        stop().expect("stop");
        let _ = std::env::set_current_dir(&old);
        let _ = std::fs::remove_dir_all(&base);
    }
}
