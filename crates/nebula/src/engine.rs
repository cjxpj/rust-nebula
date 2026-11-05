use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::error::Result;
use crate::http_types::RouteRegistry;

#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub data_dir: String,
    pub log_dir: String,
    pub debug: bool,
}

/// 引擎生命周期：准备运行环境与路由分派；库的引入与启动由 `start.n` 驱动。
///
/// [Engine::run] 只做引擎级准备；[Engine::run_start] 显式执行启动词库，
/// 由启动词库 `变量:$引入` 各库；库在 `[广播函数]服务器启动` 读取系统变量 `服务器` 注册路由。
pub struct Engine {
    config: EngineConfig,
    started: bool,
}

impl Engine {
    /// 新建引擎并注册内置字典函数。
    pub fn new(config: EngineConfig) -> Engine {
        crate::init();
        Engine {
            config,
            started: false,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn http(&self) -> Arc<RouteRegistry> {
        crate::httpd::routes()
    }

    /// 启动引擎：冻结数据目录并登记 `lib/` 自动引入；不自动引入任何库。
    pub fn run(&mut self) -> Result<()> {
        if self.started {
            return Ok(());
        }
        let base = if self.config.data_dir.trim().is_empty() {
            std::path::PathBuf::from(crate::layout::app_dir())
        } else {
            std::path::PathBuf::from(self.config.data_dir.trim())
        };
        if !self.config.data_dir.trim().is_empty() {
            crate::layout::freeze_app_dir(&base.to_string_lossy());
            // 数据目录就是运行工作目录：`$写文件 private/...` 等相对路径必须落在
            // <数据目录>/private，而不是进程启动时的任意 cwd。
            std::fs::create_dir_all(&base)?;
            std::env::set_current_dir(&base)?;
        }
        // 默认启用进程级沙箱：数据目录是唯一可写区，内网/回环网络默认拒绝。
        // 宿主可在 crates/nebula/src/settings.rs 用 ALLOW_PATHS / ALLOW_NET 追加白名单；
        // 直接调用 dic_run 的嵌入式用法不受影响（它们不经过 Engine）。
        let mut sb = crate::sandbox::Sandbox::default();
        sb.enable();
        sb.allow_paths.push(base.to_string_lossy().to_string());
        // 程序目录下的 pkg/ 是库的安装根：库初始化与升级会写 `%库目录%`。
        // 数据目录与程序目录分离时，只放行数据目录会让所有库初始化失败。
        let pkg_root = crate::layout::pkg_root();
        if !pkg_root.as_os_str().is_empty() {
            sb.allow_paths.push(pkg_root.to_string_lossy().to_string());
        }
        for p in crate::settings::ALLOW_PATHS.iter().map(|p| p.trim()) {
            if !p.is_empty() {
                sb.allow_paths.push(p.to_string());
            }
        }
        for h in crate::settings::ALLOW_NET.iter().map(|h| h.trim()) {
            if !h.is_empty() {
                sb.allow_net.push(h.to_string());
            }
        }
        if !crate::settings::DISABLE_SANDBOX {
            crate::sandbox::set_sandbox(sb);
        }
        // 资源级能力策略：宿主策略文件优先，其次数据目录下的 nebula.ini [能力] 段。
        // 加载失败只告警：Enforce 的失败关闭由空策略兜底，不能静默退回宽松模式。
        if let Err(e) = crate::capability::install_from_settings() {
            log_tag_err("能力", &format!("能力策略加载失败：{}", e));
        }
        let lib_root = base.join(crate::layout::LIB_DIR_NAME);
        if let Err(e) = crate::imports::add_auto_import_dir(&lib_root, "lib") {
            log_line(&format!("[库] 自动引入库登记失败：{}", e));
        }
        // 信号处理只安装一次；失败只告警，不影响引擎启动（嵌入式宿主可自行
        // 调用 Engine::shutdown 完成同样的停机流程）。
        if crate::settings::INSTALL_SIGNAL_HANDLERS {
            if let Err(e) = crate::shutdown::install_signal_handlers() {
                log_tag_err("停机", &format!("信号处理安装失败：{}", e));
            }
        }
        self.started = true;
        Ok(())
    }

    /// 显式执行启动词库（应用级启动，与库启动分离）。
    pub fn run_start(&self, path: &Path) -> Result<String> {
        let out = crate::startup::run_start(path)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 显式执行启动文件夹（库形式启动）：目录下全部 .n 合并成一个启动词库后执行 `main`。
    pub fn run_start_dir(&self, dir: &Path) -> Result<String> {
        let out = crate::startup::run_start_dir(dir)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 默认文件就绪后载入启动库：导入、执行各库初始化、广播 `服务器启动`。
    pub fn boot_libraries(&self, libs: &[String], server_addr: &str) -> Result<String> {
        let out = crate::startup::boot_libraries(libs, server_addr)?;
        if !out.trim().is_empty() {
            log_line(out.trim_end());
        }
        Ok(out)
    }

    /// 停机：先按 timeout 排空 HTTP 在途请求，再按优先级执行全部停机钩子
    /// （含内置钩子：数据库、全局数据库、定时任务线程、扩展库、临时目录、
    /// 日志与审计）。可重复调用：第一次之后钩子已执行完，返回空报告。
    ///
    /// 与 [Engine::stop] 的区别：stop 只关闭库扩展，保留给旧调用方；
    /// 新代码应在退出前调用 shutdown。
    pub fn shutdown(&mut self, timeout: Duration) -> Result<crate::shutdown::Report> {
        if let Err(e) = crate::shutdown::register_builtins() {
            log_tag_err("停机", &format!("内置停机钩子注册失败：{}", e));
        }
        self.started = false;
        if !crate::httpd::shutdown_and_drain(timeout) {
            log_tag_err("停机", "HTTP 未在排空预算内结束，强制继续");
        }
        Ok(crate::shutdown::run_all(crate::shutdown::HOOK_TIMEOUT))
    }

    /// 停止引擎：关闭全部库扩展。
    pub fn stop(&mut self) -> Result<()> {
        if !self.started {
            return Ok(());
        }
        self.started = false;
        crate::extloader::close_all();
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
