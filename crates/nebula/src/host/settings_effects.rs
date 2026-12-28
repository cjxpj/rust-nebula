//! 宿主配置项的运行时副作用应用：由全局变量写入后调用（任何写入口都会触发）。

use crate::host::logger::{Format, Level};
use crate::host::settings;

/// 日志配置变化后同步更新已初始化的日志器。
fn apply_log_setting(key: &str) {
    match key {
        "LOG_LEVEL" => {
            if let Some(level) = Level::parse(&settings::log_level()) {
                crate::host::logger::set_level(level);
            }
        }
        "LOG_FORMAT" => {
            if let Some(format) = Format::parse(&settings::log_format()) {
                crate::host::logger::set_format(format);
            }
        }
        "LOG_STDOUT" => {
            crate::host::logger::set_stdout(settings::log_stdout());
        }
        "LOG_FILE" => match settings::log_file() {
            Some(path) if !path.trim().is_empty() => {
                let _ = crate::host::logger::set_file(
                    std::path::Path::new(&path),
                    settings::log_max_bytes(),
                    settings::log_max_files(),
                );
            }
            _ => crate::host::logger::close_file(),
        },
        "LOG_MAX_BYTES" | "LOG_MAX_FILES" => {
            if let Some(path) = crate::host::logger::current_file() {
                let _ = crate::host::logger::set_file(
                    &path,
                    settings::log_max_bytes(),
                    settings::log_max_files(),
                );
            }
        }
        _ => {}
    }
}

/// 应用配置修改后的运行时副作用（重建能力策略 / 沙箱 / 缓存 / 池 / 日志等）。
pub fn apply_runtime_side_effects(name: &str) {
    let key = name.trim().to_ascii_uppercase();
    match key.as_str() {
        "CAPABILITY_MODE" | "CAPABILITY_POLICY" => {
            let _ = crate::security::capability::install_from_settings();
        }
        "DISABLE_SANDBOX" | "ALLOW_PATHS" | "ALLOW_NET" => {
            crate::security::sandbox::apply_global_from_runtime();
        }
        "MEM_TRACK_ALLOCS" => {
            crate::base::memtrack::set_enabled(settings::mem_track_allocs());
        }
        "DIC_CACHE_MEM" => {
            // 关闭时立即释放已驻留的编译产物，不再占用内存；重新开启后从空开始积累。
            crate::runtime::dict::compile_cache::set_config(Default::default());
            if !settings::dic_cache_mem_enabled() {
                crate::runtime::dict::compile_cache::clear();
            }
        }
        k if k.starts_with("DIC_CACHE_") => {
            crate::runtime::dict::compile_cache::set_config(Default::default());
        }
        k if k.starts_with("LOG_") => apply_log_setting(k),
        "POOL_MAX_WORKERS" | "POOL_QUEUE_CAPACITY" => {
            crate::runtime::state::pool::refresh_global_from_settings();
        }
        "EXECUTOR_POOL_SIZE" | "EXECUTOR_POOL_IDLE_MS" | "EXECUTOR_POOL_ACQUIRE_MS" => {
            #[cfg(not(target_arch = "wasm32"))]
            crate::extension::worker_client::refresh_pool_config();
        }
        "HTTP2_ENABLED" => {
            #[cfg(not(target_arch = "wasm32"))]
            for server in crate::net::http::all() {
                if let Some(tls) = server.tls_state() {
                    tls.refresh();
                }
            }
        }
        "ALLOW_EXTENSIONS" => {
            crate::runtime::dict::runner::refresh_loaded_extensions();
        }
        "CONFIG_SCHEMA" | "CONFIG_STRICT" => {
            // 配置校验只发生在读取这份配置的时刻：修改后立即按新规则复核配置目录。
            let dir = crate::base::paths::app_dir_path();
            if let Err(e) = crate::base::config::validate_startup(&dir) {
                crate::host::logger::log(
                    Level::Error,
                    "config",
                    &e,
                    &[],
                );
            }
        }
        "INSTALL_SIGNAL_HANDLERS" => {
            #[cfg(not(target_arch = "wasm32"))]
            if settings::install_signal_handlers() {
                let _ = crate::host::shutdown::install_signal_handlers();
            }
        }
        _ => {}
    }
}
