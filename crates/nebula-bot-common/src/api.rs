//! 机器人插件「面板 live API」的通用处理函数工厂。
//!
//! 各机器人插件都注册同样三种 live API（沙箱运行 / 状态查询 / 重载连接），
//! 差别只在被调用的具体函数，故用工厂统一请求解析与响应包装。

use nebula_engine::{ApiHandler, ApiRequest, ApiResponse};
use serde_json::Value as Json;

/// 沙箱运行接口：入参取 `data`（缺失时取整个请求体），运行失败返回 400。
pub fn sandbox_handler(run: fn(&Json) -> Result<Json, String>) -> ApiHandler {
    std::sync::Arc::new(move |req: &ApiRequest| {
        let data = req
            .data
            .get("data")
            .cloned()
            .unwrap_or_else(|| req.data.clone());
        match run(&data) {
            Ok(v) => ApiResponse::ok(v),
            Err(e) => ApiResponse::error(400, e),
        }
    })
}

/// 状态查询接口：`report()` 的返回值即响应体。
pub fn status_handler(report: fn() -> Json) -> ApiHandler {
    std::sync::Arc::new(move |_req: &ApiRequest| ApiResponse::ok(report()))
}

/// 重载接口：执行 `reload()` 后返回 `{"status":"ok"}`。
pub fn reload_handler(reload: fn()) -> ApiHandler {
    std::sync::Arc::new(move |_req: &ApiRequest| {
        reload();
        ApiResponse::ok(serde_json::json!({ "status": "ok" }))
    })
}
