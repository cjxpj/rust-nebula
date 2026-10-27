//! 启动库载入：在 `start.n` 与默认文件就绪后，按 `nebula.ini` 的 `启动 = true` 载入库。
//!
//! 这是运行期的「库管理」阶段：先有最终工作目录与 private/public，再执行库
//! `[f]初始化`，最后把核心服务器地址广播给全部 `[广播函数]服务器启动`。

use serde_json::json;

#[derive(Debug, Clone, Default)]
pub struct BootReport {
    pub libs: Vec<String>,
    pub server: String,
    pub output: String,
}

impl BootReport {
    pub fn json(&self) -> serde_json::Value {
        json!({
            "status": "ok",
            "libs": self.libs,
            "count": self.libs.len(),
            "server": self.server,
            "output": self.output,
        })
    }
}

/// 扫描应用 vendor 与程序目录 `pkg/`，载入并启动所有标记 `启动 = true` 的库。
/// vendor 同名库优先（Python venv 式隔离）。
pub fn boot_auto_libraries(engine: &nebula::Engine) -> Result<BootReport, String> {
    let mut libs = nebula_pkg::autostart(&nebula::layout::vendor_root());
    for lib in nebula_pkg::autostart(&nebula::layout::pkg_root()) {
        if !libs.contains(&lib) {
            libs.push(lib);
        }
    }
    if libs.is_empty() {
        return Ok(BootReport::default());
    }
    let server = nebula::httpd::core_server()
        .or_else(|| nebula::httpd::all().into_iter().next())
        .map(|s| s.addr())
        .unwrap_or_default();
    let output = engine
        .boot_libraries(&libs, &server)
        .map_err(|e| format!("启动库载入失败：{e}"))?;
    Ok(BootReport {
        libs,
        server,
        output,
    })
}
