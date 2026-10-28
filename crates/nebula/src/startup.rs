//! 启动词库执行入口，以及启动器在默认文件就绪后的库载入。
//!
//! 库清单解析、`pkg/` 同步与安装属于独立库管理器 `nebula-pkg` / `np`；引擎只保留
//! 「显式执行 start.n」与「按清单载入启动库」两步。start.n 负责设置工作目录并启动服务器，
//! 启动器随后加载默认文件，再调用 [`boot_libraries`] 导入 `启动 = true` 的库并广播。

use std::path::Path;

use crate::error::{EngineError, Result};
use crate::value::Value;

/// 显式执行启动词库（设置工作目录 / 启动服务器都在其中完成）。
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

/// 启动配置校验：默认只告警，`NEBULA_CONFIG_STRICT` 打开后发现问题即中止启动。
fn check_startup_config() -> Result<()> {
    let strict = std::env::var("NEBULA_CONFIG_STRICT")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    let dir = crate::layout::app_dir_path();
    let check = crate::config::validate_startup(&dir, strict).map_err(EngineError::new)?;
    if check.skipped || check.issues.is_empty() {
        return Ok(());
    }
    let detail = issue_summary(&check.issues);
    if strict {
        return Err(EngineError::new(format!("启动配置校验失败：{detail}")));
    }
    let schema = check
        .schema_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    crate::logger::log(
        crate::logger::Level::Warn,
        "startup",
        &format!(
            "启动配置校验发现 {} 项问题（schema：{}）：{detail}",
            check.issues.len(),
            schema
        ),
        &[],
    );
    Ok(())
}

/// 错误/告警最多展示 5 条明细，其余只报数量。
fn issue_summary(issues: &[crate::config::SchemaIssue]) -> String {
    let mut out = String::new();
    for (i, issue) in issues.iter().take(5).enumerate() {
        if i > 0 {
            out.push_str("；");
        }
        out.push_str(&format!(
            "{} {}（预期：{}，实际：{}）",
            issue.path, issue.rule, issue.expected, issue.actual
        ));
    }
    if issues.len() > 5 {
        out.push_str(&format!("；另有 {} 项未显示", issues.len() - 5));
    }
    out
}

/// 载入启动器选出的库：逐个 `$引入`，执行各库 `[f]初始化`，再广播 `服务器启动`。
///
/// 调用时机必须在 `start.n` 执行完毕、默认文件已落到工作目录之后，这样库初始化里
/// 读取的 `private/...` / `public/...` 才是最终工作目录里的内容。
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
