//! HTTP/WebSocket 请求响应类型与路由表。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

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

pub type WsHandler = Arc<dyn Fn(crate::net::ws::WsConn, &HttpRequest) + Send + Sync>;

/// WebSocket 路由命中结果：处理器、路径参数、声明的子协议与压缩开关。
#[derive(Clone)]
pub struct WsRouteMatch {
    pub handler: WsHandler,
    pub params: HashMap<String, String>,
    pub protocols: Vec<String>,
    /// 该路由是否允许协商 permessage-deflate；未显式覆盖时实时跟随 `WS_DEFLATE`。
    pub allow_deflate: bool,
}

/// 一条 HTTP 路由：方法、路径、处理器，以及注册它的库归属（`None` = 引擎/宿主直接注册）。
struct HttpRoute {
    method: String,
    path: String,
    handler: HttpHandler,
    owner: Option<String>,
}

/// 一条 WebSocket 路由：路径、处理器、子协议、压缩开关与库归属。
struct WsRoute {
    path: String,
    handler: WsHandler,
    protocols: Vec<String>,
    /// None 表示跟随全局开关；Some 表示路由级显式覆盖。
    allow_deflate: Option<bool>,
    owner: Option<String>,
}

#[derive(Default)]
pub struct RouteRegistry {
    // 读多写少：查找只持读锁，注册 / 注销 / 列表才拿写锁，避免并发请求互相排队。
    routes: RwLock<Vec<HttpRoute>>,
    ws_routes: RwLock<Vec<WsRoute>>,
}

impl RouteRegistry {
    pub fn register(&self, method: &str, path: &str, handler: HttpHandler) {
        self.register_owned(method, path, handler, None);
    }

    /// 注册 HTTP 路由并记录库归属；`owner` 供 `unregister_owner` 在卸载库时按库清理。
    pub fn register_owned(
        &self,
        method: &str,
        path: &str,
        handler: HttpHandler,
        owner: Option<&str>,
    ) {
        // 注册点捕获当前能力作用域：请求线程重新进入，跨线程也不丢策略（只收窄，不放宽）。
        let scope = crate::security::capability::ScopeSnapshot::capture();
        let handler: HttpHandler = Arc::new(move |req: &HttpRequest| {
            let _scope = scope.enter();
            handler(req)
        });
        self.routes.write().unwrap().push(HttpRoute {
            method: method.to_uppercase(),
            path: path.to_string(),
            handler,
            owner: owner.map(str::to_string),
        });
    }

    /// 注册 WebSocket 路由（按路径匹配，与 HTTP 方法无关）。
    pub fn register_ws(&self, path: &str, handler: WsHandler) {
        self.register_ws_with_protocols(path, handler, Vec::new());
    }

    /// 注册 WebSocket 路由并声明支持的子协议（按声明顺序的优先级选择）。
    /// 压缩开关默认实时跟随全局变量 `WS_DEFLATE`，需要单路由覆盖时用 `register_ws_full`。
    pub fn register_ws_with_protocols(
        &self,
        path: &str,
        handler: WsHandler,
        protocols: Vec<String>,
    ) {
        self.register_ws_owned_with(path, handler, protocols, None, None);
    }

    /// 注册 WebSocket 路由，显式指定是否允许协商 permessage-deflate。
    pub fn register_ws_full(
        &self,
        path: &str,
        handler: WsHandler,
        protocols: Vec<String>,
        allow_deflate: bool,
    ) {
        self.register_ws_owned(path, handler, protocols, allow_deflate, None);
    }

    /// 注册 WebSocket 路由并记录库归属；`owner` 供 `unregister_owner` 按库清理。
    pub fn register_ws_owned(
        &self,
        path: &str,
        handler: WsHandler,
        protocols: Vec<String>,
        allow_deflate: bool,
        owner: Option<&str>,
    ) {
        self.register_ws_owned_with(path, handler, protocols, Some(allow_deflate), owner);
    }

    /// 注册 WebSocket 路由；`allow_deflate` 为 None 时实时跟随全局 `WS_DEFLATE`。
    pub fn register_ws_owned_with(
        &self,
        path: &str,
        handler: WsHandler,
        protocols: Vec<String>,
        allow_deflate: Option<bool>,
        owner: Option<&str>,
    ) {
        // 与 HTTP 路由一致：注册点捕获能力作用域，握手线程重新进入。
        let scope = crate::security::capability::ScopeSnapshot::capture();
        let handler: WsHandler = Arc::new(move |conn: crate::net::ws::WsConn, req: &HttpRequest| {
            let _scope = scope.enter();
            handler(conn, req)
        });
        self.ws_routes.write().unwrap().push(WsRoute {
            path: path.to_string(),
            handler,
            protocols,
            allow_deflate,
            owner: owner.map(str::to_string),
        });
    }

    /// 注销一个 HTTP 路由（精确匹配方法 + 路径，忽略大小写；method 传 * 仅匹配通配注册）。
    pub fn unregister(&self, method: &str, path: &str) {
        let method = method.to_uppercase();
        self.routes
            .write()
            .unwrap()
            .retain(|r| !(r.method == method && r.path == path));
    }

    /// 注销一个 WebSocket 路由（精确匹配路径）。
    pub fn unregister_ws(&self, path: &str) {
        self.ws_routes.write().unwrap().retain(|r| r.path != path);
    }

    /// 注销某个库登记的全部 HTTP 与 WebSocket 路由（运行期卸载库用）。
    ///
    /// 只清带相同 owner 的条目：引擎 / 宿主直接注册的路由（owner 为 `None`）与其它库
    /// 的路由不受影响。空 owner 不匹配任何条目，避免误清无归属路由。
    pub fn unregister_owner(&self, owner: &str) {
        if owner.is_empty() {
            return;
        }
        self.routes
            .write()
            .unwrap()
            .retain(|r| r.owner.as_deref() != Some(owner));
        self.ws_routes
            .write()
            .unwrap()
            .retain(|r| r.owner.as_deref() != Some(owner));
    }

    /// 查找 WebSocket 路由：精确匹配优先，其次参数路由，最后前缀匹配。
    pub fn find_ws(&self, path: &str) -> Option<WsHandler> {
        self.find_ws_route(path).map(|m| m.handler)
    }

    /// 查找 WebSocket 路由，附带路径参数与声明的子协议。
    pub fn find_ws_route(&self, path: &str) -> Option<WsRouteMatch> {
        let routes = self.ws_routes.read().unwrap();
        let make = |entry: &WsRoute, params| WsRouteMatch {
            handler: entry.handler.clone(),
            params,
            protocols: entry.protocols.clone(),
            // 未显式覆盖时允许路由协商，最终是否压缩由握手时的全局 WS_DEFLATE 决定。
            allow_deflate: entry.allow_deflate.unwrap_or(true),
        };
        for entry in routes.iter() {
            if entry.path == path {
                return Some(make(entry, HashMap::new()));
            }
        }
        for entry in routes.iter() {
            if entry.path.contains(':') && !entry.path.ends_with('*') {
                if let Some(params) = match_pattern(&entry.path, path) {
                    return Some(make(entry, params));
                }
            }
        }
        for entry in routes.iter() {
            if entry.path.ends_with('*') {
                if let Some(params) = match_pattern(&entry.path, path) {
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
        let routes = self.routes.read().unwrap();
        if let Some(hit) = find_in(&routes, method, path) {
            return Some(hit);
        }
        // 方法比较本身就是忽略大小写，HEAD 回退不必先分配一份大写副本。
        if method.eq_ignore_ascii_case("HEAD") {
            return find_in(&routes, "GET", path);
        }
        None
    }

    /// 当前路径允许的请求方法（用于 405 的 Allow 与自动 OPTIONS）。
    /// 返回空表示没有路由匹配该路径；返回 `*` 表示存在方法通配路由。
    pub fn allowed_methods(&self, path: &str) -> Vec<String> {
        let routes = self.routes.read().unwrap();
        let mut out: Vec<String> = Vec::new();
        for r in routes.iter() {
            if match_pattern(&r.path, path).is_none() {
                continue;
            }
            if r.method == "*" {
                return vec!["*".to_string()];
            }
            out.push(r.method.clone());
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
            .read()
            .unwrap()
            .iter()
            .map(|r| (r.method.clone(), r.path.clone()))
            .collect()
    }
}

fn method_matches(route_method: &str, want: &str) -> bool {
    route_method == "*" || route_method.eq_ignore_ascii_case(want)
}

fn find_in(
    routes: &[HttpRoute],
    method: &str,
    path: &str,
) -> Option<(HttpHandler, HashMap<String, String>)> {
    for r in routes {
        if method_matches(&r.method, method) && r.path == path {
            return Some((r.handler.clone(), HashMap::new()));
        }
    }
    for r in routes {
        if method_matches(&r.method, method) && r.path.contains(':') && !r.path.ends_with('*') {
            if let Some(params) = match_pattern(&r.path, path) {
                return Some((r.handler.clone(), params));
            }
        }
    }
    for r in routes {
        if method_matches(&r.method, method) && r.path.ends_with('*') {
            if let Some(params) = match_pattern(&r.path, path) {
                return Some((r.handler.clone(), params));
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

    fn ws_handler() -> WsHandler {
        Arc::new(move |_conn: crate::net::ws::WsConn, _req: &HttpRequest| {})
    }

    #[test]
    fn unregister_owner_removes_only_owned_http_and_ws_routes() {
        let r = RouteRegistry::default();
        r.register("GET", "/engine", handler("engine"));
        r.register_owned("GET", "/a", handler("a"), Some("LibA"));
        r.register_owned("GET", "/b", handler("b"), Some("LibB"));
        r.register_ws_owned("/ws-a", ws_handler(), Vec::new(), false, Some("LibA"));
        r.register_ws_owned("/ws-b", ws_handler(), Vec::new(), false, Some("LibB"));

        r.unregister_owner("LibA");
        assert!(r.find("GET", "/a").is_none(), "LibA 的 HTTP 路由应被清掉");
        assert!(r.find_ws("/ws-a").is_none(), "LibA 的 WS 路由应被清掉");
        assert!(r.find("GET", "/b").is_some(), "其它库的路由不受影响");
        assert!(r.find_ws("/ws-b").is_some(), "其它库的 WS 路由不受影响");
        assert!(r.find("GET", "/engine").is_some(), "无归属路由不受影响");

        // 空 owner 不应误清无归属路由。
        r.unregister_owner("");
        assert!(r.find("GET", "/engine").is_some());
        assert!(r.find("GET", "/b").is_some());
    }
}
