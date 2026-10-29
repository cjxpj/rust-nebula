//! HTTP/WebSocket 请求响应类型与路由表。
//!
//! 引擎与宿主只通过这里交换请求；插件体系已移除，路由由词库库在启动时登记。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    /// 路径参数（如路由 `/users/:id` 匹配后的 id）；未命中参数路由时为空。
    pub params: HashMap<String, String>,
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

/// WebSocket 路由命中结果：处理器、路径参数、声明的子协议与压缩开关。
#[derive(Clone)]
pub struct WsRouteMatch {
    pub handler: WsHandler,
    pub params: HashMap<String, String>,
    pub protocols: Vec<String>,
    /// 该路由是否允许协商 permessage-deflate（创建时默认跟随 settings::WS_DEFLATE）。
    pub allow_deflate: bool,
}

#[derive(Default)]
pub struct RouteRegistry {
    routes: Mutex<Vec<(String, String, HttpHandler)>>,
    ws_routes: Mutex<Vec<(String, WsHandler, Vec<String>, bool)>>,
}

impl RouteRegistry {
    pub fn register(&self, method: &str, path: &str, handler: HttpHandler) {
        // 注册点捕获当前能力作用域：请求线程重新进入，跨线程也不丢策略（只收窄，不放宽）。
        let scope = crate::capability::ScopeSnapshot::capture();
        let handler: HttpHandler = Arc::new(move |req: &HttpRequest| {
            let _scope = scope.enter();
            handler(req)
        });
        self.routes
            .lock()
            .unwrap()
            .push((method.to_uppercase(), path.to_string(), handler));
    }

    /// 注册 WebSocket 路由（按路径匹配，与 HTTP 方法无关）。
    pub fn register_ws(&self, path: &str, handler: WsHandler) {
        self.register_ws_with_protocols(path, handler, Vec::new());
    }

    /// 注册 WebSocket 路由并声明支持的子协议（按声明顺序的优先级选择）。
    /// 压缩开关默认跟随 `settings::WS_DEFLATE`，需要单路由覆盖时用 `register_ws_full`。
    pub fn register_ws_with_protocols(
        &self,
        path: &str,
        handler: WsHandler,
        protocols: Vec<String>,
    ) {
        self.register_ws_full(path, handler, protocols, crate::settings::WS_DEFLATE);
    }

    /// 注册 WebSocket 路由，显式指定是否允许协商 permessage-deflate。
    pub fn register_ws_full(
        &self,
        path: &str,
        handler: WsHandler,
        protocols: Vec<String>,
        allow_deflate: bool,
    ) {
        // 与 HTTP 路由一致：注册点捕获能力作用域，握手线程重新进入。
        let scope = crate::capability::ScopeSnapshot::capture();
        let handler: WsHandler = Arc::new(move |conn: crate::ws::WsConn, req: &HttpRequest| {
            let _scope = scope.enter();
            handler(conn, req)
        });
        self.ws_routes
            .lock()
            .unwrap()
            .push((path.to_string(), handler, protocols, allow_deflate));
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
        self.ws_routes
            .lock()
            .unwrap()
            .retain(|(p, _, _, _)| p != path);
    }

    /// 查找 WebSocket 路由：精确匹配优先，其次参数路由，最后前缀匹配。
    pub fn find_ws(&self, path: &str) -> Option<WsHandler> {
        self.find_ws_route(path).map(|m| m.handler)
    }

    /// 查找 WebSocket 路由并返回路径参数（保留旧接口）。
    pub fn find_ws_with_params(&self, path: &str) -> Option<(WsHandler, HashMap<String, String>)> {
        self.find_ws_route(path).map(|m| (m.handler, m.params))
    }

    /// 查找 WebSocket 路由，附带路径参数与声明的子协议。
    pub fn find_ws_route(&self, path: &str) -> Option<WsRouteMatch> {
        let routes = self.ws_routes.lock().unwrap();
        let make = |(_, h, p, d): &(String, WsHandler, Vec<String>, bool), params| WsRouteMatch {
            handler: h.clone(),
            params,
            protocols: p.clone(),
            allow_deflate: *d,
        };
        for entry in routes.iter() {
            if entry.0 == path {
                return Some(make(entry, HashMap::new()));
            }
        }
        for entry in routes.iter() {
            if entry.0.contains(':') && !entry.0.ends_with('*') {
                if let Some(params) = match_pattern(&entry.0, path) {
                    return Some(make(entry, params));
                }
            }
        }
        for entry in routes.iter() {
            if entry.0.ends_with('*') {
                if let Some(params) = match_pattern(&entry.0, path) {
                    return Some(make(entry, params));
                }
            }
        }
        None
    }

    /// 查找匹配的路由：精确匹配优先，其次参数路由（:name），最后通配（* 结尾）。
    pub fn find(&self, method: &str, path: &str) -> Option<HttpHandler> {
        self.find_with_params(method, path).map(|(h, _)| h)
    }

    /// 查找匹配的路由并返回路径参数。
    ///
    /// 优先级：精确路径 > 参数路由（如 `/users/:id`）> 通配路由（如 `/files/*`）。
    /// HEAD 请求在没有显式 HEAD 路由时回退到 GET 路由，由响应层丢弃正文。
    pub fn find_with_params(
        &self,
        method: &str,
        path: &str,
    ) -> Option<(HttpHandler, HashMap<String, String>)> {
        let routes = self.routes.lock().unwrap();
        let method = method.to_ascii_uppercase();
        if let Some(hit) = find_in(&routes, &method, path) {
            return Some(hit);
        }
        if method == "HEAD" {
            return find_in(&routes, "GET", path);
        }
        None
    }

    /// 当前路径允许的请求方法（用于 405 的 Allow 与自动 OPTIONS）。
    /// 返回空表示没有路由匹配该路径；返回 `*` 表示存在方法通配路由。
    pub fn allowed_methods(&self, path: &str) -> Vec<String> {
        let routes = self.routes.lock().unwrap();
        let mut out: Vec<String> = Vec::new();
        for (m, p, _) in routes.iter() {
            if match_pattern(p, path).is_none() {
                continue;
            }
            if m == "*" {
                return vec!["*".to_string()];
            }
            out.push(m.clone());
        }
        if out.is_empty() {
            return out;
        }
        if out.iter().any(|m| m == "GET") && !out.iter().any(|m| m == "HEAD") {
            out.push("HEAD".to_string());
        }
        if !out.iter().any(|m| m == "OPTIONS") {
            out.push("OPTIONS".to_string());
        }
        out.sort();
        out.dedup();
        out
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

fn method_matches(route_method: &str, want: &str) -> bool {
    route_method == "*" || route_method.eq_ignore_ascii_case(want)
}

fn find_in(
    routes: &[(String, String, HttpHandler)],
    method: &str,
    path: &str,
) -> Option<(HttpHandler, HashMap<String, String>)> {
    for (m, p, h) in routes {
        if method_matches(m, method) && p == path {
            return Some((h.clone(), HashMap::new()));
        }
    }
    for (m, p, h) in routes {
        if method_matches(m, method) && p.contains(':') && !p.ends_with('*') {
            if let Some(params) = match_pattern(p, path) {
                return Some((h.clone(), params));
            }
        }
    }
    for (m, p, h) in routes {
        if method_matches(m, method) && p.ends_with('*') {
            if let Some(params) = match_pattern(p, path) {
                return Some((h.clone(), params));
            }
        }
    }
    None
}

/// 路由模式匹配：支持 `:name` 单段参数与末尾 `*` 通配。
/// 通配捕获的剩余路径放在键 `*` 中。
fn match_pattern(pattern: &str, path: &str) -> Option<HashMap<String, String>> {
    if let Some(prefix) = pattern.strip_suffix('*') {
        if path.starts_with(prefix) {
            let mut params = HashMap::new();
            params.insert("*".to_string(), path[prefix.len()..].to_string());
            return Some(params);
        }
        return None;
    }
    let ps: Vec<&str> = pattern.split('/').collect();
    let xs: Vec<&str> = path.split('/').collect();
    if ps.len() != xs.len() {
        return None;
    }
    let mut params = HashMap::new();
    for (pat, got) in ps.iter().zip(xs.iter()) {
        if let Some(name) = pat.strip_prefix(':') {
            if name.is_empty() || got.is_empty() {
                return None;
            }
            params.insert(name.to_string(), (*got).to_string());
        } else if pat != got {
            return None;
        }
    }
    Some(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handler(label: &'static str) -> HttpHandler {
        Arc::new(move |_req: &HttpRequest| HttpResponse::text(label))
    }

    #[test]
    fn route_matching_prefers_exact_then_params_then_wildcard() {
        let r = RouteRegistry::default();
        r.register("GET", "/users/:id", handler("param"));
        r.register("GET", "/users/me", handler("exact"));
        r.register("GET", "/files/*", handler("wild"));
        r.register("POST", "/users/:id", handler("post"));

        let (_, p) = r.find_with_params("GET", "/users/me").unwrap();
        assert!(p.is_empty());
        let (_, p) = r.find_with_params("GET", "/users/42").unwrap();
        assert_eq!(p.get("id").map(String::as_str), Some("42"));
        let (_, p) = r.find_with_params("GET", "/files/a/b.txt").unwrap();
        assert_eq!(p.get("*").map(String::as_str), Some("a/b.txt"));
        assert!(r.find_with_params("DELETE", "/users/42").is_none());
    }

    #[test]
    fn allowed_methods_shape_allow_header() {
        let r = RouteRegistry::default();
        assert!(r.allowed_methods("/x").is_empty());
        r.register("GET", "/x", handler("get"));
        r.register("POST", "/x", handler("post"));
        assert_eq!(
            r.allowed_methods("/x"),
            vec!["GET", "HEAD", "OPTIONS", "POST"]
        );
        r.register("*", "/any", handler("any"));
        assert_eq!(r.allowed_methods("/any"), vec!["*"]);
    }

    #[test]
    fn head_falls_back_to_get() {
        let r = RouteRegistry::default();
        r.register("GET", "/page", handler("page"));
        assert!(r.find("HEAD", "/page").is_some());
    }
}
