//! HTTP/WebSocket 请求响应类型与路由表。
//!
//! 引擎与宿主只通过这里交换请求；插件体系已移除，路由由词库库在启动时登记。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub remote_addr: String,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(body: impl Into<String>) -> Self {
        HttpResponse {
            status: 200,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: body.into().into_bytes(),
        }
    }
    pub fn html(body: impl Into<String>) -> Self {
        HttpResponse {
            status: 200,
            content_type: "text/html; charset=utf-8".to_string(),
            body: body.into().into_bytes(),
        }
    }
    pub fn json(body: serde_json::Value) -> Self {
        HttpResponse {
            status: 200,
            content_type: "application/json; charset=utf-8".to_string(),
            body: serde_json::to_vec(&body).unwrap_or_default(),
        }
    }
    pub fn not_found() -> Self {
        HttpResponse {
            status: 404,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: b"not found".to_vec(),
        }
    }
}

pub type HttpHandler = Arc<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

pub type WsHandler = Arc<dyn Fn(crate::ws::WsConn, &HttpRequest) + Send + Sync>;

#[derive(Default)]
pub struct RouteRegistry {
    routes: Mutex<Vec<(String, String, HttpHandler)>>,
    ws_routes: Mutex<Vec<(String, WsHandler)>>,
}

impl RouteRegistry {
    pub fn register(&self, method: &str, path: &str, handler: HttpHandler) {
        self.routes
            .lock()
            .unwrap()
            .push((method.to_uppercase(), path.to_string(), handler));
    }

    /// 注册 WebSocket 路由（按路径匹配，与 HTTP 方法无关）。
    pub fn register_ws(&self, path: &str, handler: WsHandler) {
        self.ws_routes
            .lock()
            .unwrap()
            .push((path.to_string(), handler));
    }

    /// 注销一个 HTTP 路由（精确匹配方法 + 路径，忽略大小写；method 传 * 仅匹配通配注册）。
    pub fn unregister(&self, method: &str, path: &str) {
        let method = method.to_uppercase();
        self.routes
            .lock()
            .unwrap()
            .retain(|(m, p, _)| !(*m == method && p == path));
    }

    /// 注销一个 WebSocket 路由（精确匹配路径）。
    pub fn unregister_ws(&self, path: &str) {
        self.ws_routes.lock().unwrap().retain(|(p, _)| p != path);
    }

    /// 查找 WebSocket 路由：精确匹配优先，其次前缀匹配（路径以 * 结尾）。
    pub fn find_ws(&self, path: &str) -> Option<WsHandler> {
        let routes = self.ws_routes.lock().unwrap();
        for (p, h) in routes.iter() {
            if p == path {
                return Some(h.clone());
            }
        }
        for (p, h) in routes.iter() {
            if let Some(prefix) = p.strip_suffix('*') {
                if path.starts_with(prefix) {
                    return Some(h.clone());
                }
            }
        }
        None
    }

    /// 查找匹配的路由：先精确匹配，再前缀匹配（路径以 * 结尾视为前缀）。
    pub fn find(&self, method: &str, path: &str) -> Option<HttpHandler> {
        let routes = self.routes.lock().unwrap();
        let method = method.to_uppercase();
        for (m, p, h) in routes.iter() {
            if *m == method || m == "*" {
                if p == path {
                    return Some(h.clone());
                }
            }
        }
        for (m, p, h) in routes.iter() {
            if *m == method || m == "*" {
                if let Some(prefix) = p.strip_suffix('*') {
                    if path.starts_with(prefix) {
                        return Some(h.clone());
                    }
                }
            }
        }
        None
    }

    pub fn list(&self) -> Vec<(String, String)> {
        self.routes
            .lock()
            .unwrap()
            .iter()
            .map(|(m, p, _)| (m.clone(), p.clone()))
            .collect()
    }
}
