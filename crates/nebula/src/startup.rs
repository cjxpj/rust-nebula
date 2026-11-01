//! 启动词库执行入口，以及启动器在默认文件就绪后的库载入。
//!
//! 库清单解析、`pkg/` 同步与安装属于独立库管理器 `nebula-pkg` / `np`；引擎只保留
//! 「显式执行 start.n」与「按清单载入启动库」两步。start.n 负责设置数据目录与各路径系统变量、启动服务器，
//! 启动器随后加载默认文件，再调用 [`boot_libraries`] 导入 `启动 = true` 的库并广播。

use std::path::Path;

use crate::error::{EngineError, Result};
use crate::value::Value;

/// 显式执行启动词库（设置数据目录 / 启动服务器都在其中完成）。
pub fn run_start(path: &Path) -> Result<String> {
    let dic = crate::runner::NebulaDic::from_file(&path.to_string_lossy())?;
    check_startup_config()?;
    crate::broadcast::clear();
    crate::broadcast::register_from_dic(&dic);
    dic.val
        .root()
        .set("版本", Value::Str(crate::VERSION.to_string()));
    crate::value::system_var().set_raw("版本", Value::Str(crate::VERSION.to_string()));
    Ok(crate::runner::dic_run(&dic, "main"))
}

/// 启动配置校验：schema 路径与严格模式均来自 `settings.rs`，默认只告警。
fn check_startup_config() -> Result<()> {
    let dir = crate::layout::app_dir_path();
    crate::config::validate_startup(&dir).map_err(EngineError::new)?;
    Ok(())
}

/// 载入启动器选出的库：逐个 `$引入`，执行各库 `[f]初始化`，再广播 `服务器启动`。
///
/// 调用时机必须在 `start.n` 执行完毕、默认文件已落到数据目录之后，这样库初始化里
/// 读取的 `private/...` / `public/...` 才是最终数据目录里的内容。
pub fn boot_libraries(libs: &[String], server_addr: &str) -> Result<String> {
    if libs.is_empty() {
        return Ok(String::new());
    }
    let mut src = String::new();
    for lib in libs {
        if !safe_lib_name(lib) {
            return Err(EngineError::new(format!("非法的库名：{lib}")));
        }
        src.push_str("_:$引入 ");
        src.push_str(lib);
        src.push_str("$\n");
    }
    src.push_str("\n[f]main\n$@服务器启动 %服务器指针%$\n");
    crate::value::system_var().set_raw("服务器指针", Value::Str(server_addr.trim().to_string()));
    let dic = crate::runner::NebulaDic::from_text("库管理.n", &src);
    crate::broadcast::register_from_dic(&dic);
    Ok(crate::runner::dic_run(&dic, "main"))
}

/// 库全名只允许 `作者/库名` 或裸名，禁止路径逃逸与命令注入。
fn safe_lib_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && !seg.contains(['\\', ':', '*', '?', '"', '<', '>', '|', '$', '%'])
                && !seg.chars().any(|c| c.is_whitespace() || c.is_control())
        })
}
