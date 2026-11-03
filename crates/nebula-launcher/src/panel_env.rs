//! 面板运行时变量：把启动器侧的编译期配置暴露成词库可读的系统变量。
//!
//! 管理面板的 WS 端点已迁到词库（`pkg/管理面板/WS/main.n`），词库读不到启动器常量，
//! 因此宿主启动时把口令与快捷登录码写进系统变量，词库用 `%面板口令%` / `%快捷登录码%` 读取。
//! 只做「注入」，不含任何面板业务逻辑。

use nebula::value::{set_system_var, Value};

/// 面板口令系统变量名（未设置口令时为空串）。
pub const VAR_PASSWORD: &str = "面板口令";
/// 快捷登录码系统变量名（每次启动重新生成）。
pub const VAR_QUICK_TOKEN: &str = "快捷登录码";

/// 编译期配置的面板口令；None / 空串表示未设置。
pub fn panel_password() -> Option<&'static str> {
    crate::settings::PANEL_PASSWORD
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 写入面板运行时变量；可重复调用（幂等）。必须在 `start.n` 之前执行，
/// 词库侧 `[广播函数]服务器启动` 才能读到。
pub fn install() {
    set_system_var(
        VAR_PASSWORD,
        Value::Str(panel_password().unwrap_or("").to_string()),
    );
    // 本次进程启动时生成快捷登录码，供 start.n 打印 `WebUI：…?key=` 打开即登录。
    let token = nebula::httpd::ensure_quick_token();
    set_system_var(VAR_QUICK_TOKEN, Value::Str(token));
}
