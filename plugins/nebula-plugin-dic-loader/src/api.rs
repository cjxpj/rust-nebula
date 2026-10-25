//! 库管理的面板 API（注册到控制面板 `OpuiRegistry`）。

use nebula_engine::{ApiRequest, ApiResponse};

use crate::loader;

/// 处理面板 API 调用。
pub fn handle(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        // 已引入的库列表（字段名沿用旧约定，前端据此并入左侧导航）
        "pkg_imported" => ApiResponse::ok(loader::list_json()),
        // 重新登记全部已引入的库（刷新路由 / 接口映射 / 列表）
        "pkg_reload" => ApiResponse::ok(loader::reload_all()),
        // 库管理：已安装的库列表
        "pkg_list" => ApiResponse::ok(crate::package::list_json()),
        // 库管理：按 np 命令从 GitHub 拉入（或覆盖更新）一个库
        //   np -g <url> → 全局 `<应用数据目录>/pkg`
        //   np <url>    → 当前目录
        // 兼容旧参数 `url`（无 `np` 前缀时默认全局安装）。
        "pkg_install" => {
            let command = {
                let c = str_of(req, "command");
                if c.is_empty() {
                    str_of(req, "url")
                } else {
                    c
                }
            };
            if command.trim().is_empty() {
                return err("缺少 url");
            }
            let (spec, scope) = match crate::package::parse_np_command(&command) {
                Ok(v) => v,
                Err(e) => return err(e),
            };
            let global = scope.unwrap_or(true);
            let result = if global {
                crate::package::install(&spec)
            } else {
                crate::package::install_local(&spec)
            };
            match result {
                Ok(v) => ApiResponse::ok(v),
                Err(e) => err(e),
            }
        }
        // 库管理：删除一个库
        "pkg_remove" => {
            let name = str_of(req, "name");
            if name.is_empty() {
                return err("缺少 name");
            }
            let force = req
                .data
                .get("force")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match crate::package::remove(&name, force) {
                Ok(v) => ApiResponse::ok(v),
                Err(e) => err(e),
            }
        }
        _ => err("未知的类型"),
    }
}

fn str_of(req: &ApiRequest, key: &str) -> String {
    req.data
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn err(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::ok(serde_json::json!({ "status": "error", "error": msg.into() }))
}
