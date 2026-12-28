use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::base::error::Result;
use crate::net::http::types::RouteRegistry;
use crate::runtime::core::value::ErrorValue;

/// 宿主层未捕获错误回调类型：只观察 / 上报，不改变返回值语义。
pub type UncaughtErrorHandler = Arc<dyn Fn(&ErrorValue) + Send + Sync>;

/// 引擎配置：宿主可注册未捕获错误回调（进程级保存，供各执行边界上报）。
#[derive(Clone)]
pub struct EngineConfig {
    pub log_dir: String,
    pub debug: bool,
    /// 未捕获错误回调（词条 / 请求 / 回调 / 任务到达宿主边界仍未捕获时调用一次）。
    pub on_uncaught: Option<UncaughtErrorHandler>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            log_dir: String::new(),
            debug: false,
            on_uncaught: None,
        }
    }
}

impl std::fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineConfig")
            .field("log_dir", &self.log_dir)
            .field("debug", &self.debug)
            .field("on_uncaught", &self.on_uncaught.is_some())
            .finish()
    }
}

/// 进程级未捕获错误回调槽：由 `Engine::new` 写入配置里的回调。
static UNCAUGHT_HANDLER: OnceLock<Mutex<Option<UncaughtErrorHandler>>> = OnceLock::new();

/// 登记宿主未捕获错误回调（`None` 清除）。
pub fn set_uncaught_handler(handler: Option<UncaughtErrorHandler>) {
    let slot = UNCAUGHT_HANDLER.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = handler;
}

/// 通知宿主一次未捕获错误；回调 panic 被隔离，不影响语言执行。
pub fn notify_uncaught(ev: &ErrorValue) {
    let handler = UNCAUGHT_HANDLER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(h) = handler {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(ev)));
    }
}

/// 引擎生命周期：准备运行环境与路由分派；库的引入与启动由 `start.n` 驱动。
///
/// [Engine::run] 只做引擎级准备；[Engine::run_start] 显式执行启动词库，
/// 由启动词库 `变量:$引入` 各库；库在 `[广播函数]服务器启动 服务器` 里用 `%服务器%` 注册路由。
pub struct Engine {
    config: EngineConfig,
    started: bool,
}

impl Engine {
    /// 新建引擎并注册内置字典函数。
    pub fn new(config: EngineConfig) -> Engine {
        crate::init();
        set_uncaught_handler(config.on_uncaught.clone());
        Engine {
            config,
            started: false,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn http(&self) -> Arc<RouteRegistry> {
        crate::net::http::routes()
    }

    /// 启动引擎：以当前工作目录为数据目录，释放内置库并把 `lib/` 全部按本地文件登记为自动引入。
    pub fn run(&mut self) -> Result<()> {
        if self.started {
            return Ok(());
        }
        let base = std::path::PathBuf::from(crate::base::paths::app_dir());
        // 全局沙箱默认关闭：沙箱只由词库按需启用（全局变量 / 执行器一键隔离）。
        crate::security::sandbox::apply_global_from_runtime();
        // 资源级能力策略：宿主策略文件优先，其次数据目录下的 nebula.ini [能力] 段。
        // 加载失败只告警：Enforce 的失败关闭由空策略兜底，不能静默退回宽松模式。
        if let Err(e) = crate::security::capability::install_from_settings() {
            log_tag_err("能力", &format!("能力策略加载失败：{}", e));
        }
        let lib_root = base.join(crate::base::paths::LIB_DIR_NAME);
        // 内置库缺失的文件先释放到 <数据目录>/lib，随后清掉内嵌登记、全部按本地文件加载。
        if let Err(e) =
            crate::runtime::dict::imports::refresh_auto_import_dir(crate::base::paths::LIB_DIR_NAME, &lib_root)
        {
            log_line(&format!("[库] 自动引入库登记失败：{}", e));
        }
        // 信号处理只安装一次；失败只告警，不影响引擎启动（嵌入式宿主可自行
        // 调用 Engine::shutdown 完成同样的停机流程）。
        if crate::host::settings::install_signal_handlers() {
            if let Err(e) = crate::host::shutdown::install_signal_handlers() {
                log_tag_err("停机", &format!("信号处理安装失败：{}", e));
            }
        }
        self.started = true;
        Ok(())
    }

    /// 显式执行启动词库（应用级启动，与库启动分离）。
    pub fn run_start(&self, path: &Path) -> Result<String> {
        let out = crate::runtime::dict::startup::run_start(path)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 显式执行启动文件夹（库形式启动）：目录下全部 .n 合并成一个启动词库后执行 `main`。
    pub fn run_start_dir(&self, dir: &Path) -> Result<String> {
        let out = crate::runtime::dict::startup::run_start_dir(dir)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 执行内嵌字节码启动产物（字节码编译模式）：不读源码，直接执行已编译的启动词库。
    pub fn run_start_shared(
        &self,
        path: &str,
        data: std::sync::Arc<crate::runtime::core::model::BuildValue>,
    ) -> Result<String> {
        let out = crate::runtime::dict::startup::run_start_shared(path, data)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 默认文件就绪后载入启动库：导入、执行各库初始化、广播 `服务器启动`。
    pub fn boot_libraries(&self, libs: &[String], server_addr: &str) -> Result<String> {
        let out = crate::runtime::dict::startup::boot_libraries(libs, server_addr)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 停机：先按 timeout 排空 HTTP 在途请求，再按优先级执行全部停机钩子
    /// （含内置钩子：数据库、定时任务线程、扩展库、临时目录、
    /// 日志）。可重复调用：第一次之后钩子已执行完，返回空报告。
    ///
    /// 与 [Engine::stop] 的区别：stop 只关闭库扩展；退出前应调用 shutdown。
    pub fn shutdown(&mut self, timeout: Duration) -> Result<crate::host::shutdown::Report> {
        if let Err(e) = crate::host::shutdown::register_builtins() {
            log_tag_err("停机", &format!("内置停机钩子注册失败：{}", e));
        }
        self.started = false;
        if !crate::net::http::shutdown_and_drain(timeout) {
            log_tag_err("停机", "HTTP 未在排空预算内结束，强制继续");
        }
        Ok(crate::host::shutdown::run_all(crate::host::shutdown::HOOK_TIMEOUT))
    }

    /// 停止引擎：关闭全部库扩展。
    pub fn stop(&mut self) -> Result<()> {
        if !self.started {
            return Ok(());
        }
        self.started = false;
        crate::extension::extloader::close_all();
        Ok(())
    }

}

/// 统一日志入口：输出 [标签] 信息。
pub fn log_tag(tag: &str, msg: &str) {
    println!("[{}] {}", tag, msg);
}

/// 统一错误入口：输出 [标签] 信息 到 stderr。
pub fn log_tag_err(tag: &str, msg: &str) {
    eprintln!("[{}] {}", tag, msg);
}

fn log_line(msg: &str) {
    println!("{}", msg);
}
