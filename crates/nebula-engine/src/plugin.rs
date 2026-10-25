//! 插件框架：引擎库对外暴露的插件接口与注册表。
//!
//! 设计要点（对应需求「引擎单独拆出来，控制面板这些做为插件在启动时候引入引擎库后遍历插件列表」）：
//!   - 引擎以库（crate）形式提供，宿主只依赖 `nebula-engine`；
//!   - 宿主在 `main` 中维护一份插件列表 `Vec<Box<dyn Plugin>>`；
//!   - 启动时按列表顺序遍历：先 `init`（注册函数/接口/路由），再 `start`；
//!   - 控制面板（OPUI）、HTTP 服务、机器人等均以插件形式实现。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::error::Result;

/// 插件上下文：插件通过它向引擎注册能力、读取配置。
pub struct PluginContext<'a> {
    pub env: &'a crate::engine::PluginEnv,
}

/// 插件元信息。
#[derive(Debug, Clone)]
pub struct PluginMeta {
    pub name: &'static str,
    pub version: &'static str,
    pub description: &'static str,
}

impl PluginMeta {
    pub const fn new(name: &'static str, version: &'static str, description: &'static str) -> Self {
        PluginMeta {
            name,
            version,
            description,
        }
    }
}

/// 插件菜单分组（由插件自定义，前端按「已加载插件」渲染左侧导航）。
#[derive(Debug, Clone, Copy)]
pub struct MenuGroup {
    /// 分组标识（前端用 `ElSubMenu` 的 index）。
    pub id: &'static str,
    /// 显示标题。
    pub title: &'static str,
    /// 图标名（前端解析，可为空）。
    pub icon: &'static str,
    /// 顶级排序权重（越小越靠前）。
    pub order: i32,
}

impl MenuGroup {
    pub const fn new(
        id: &'static str,
        title: &'static str,
        icon: &'static str,
        order: i32,
    ) -> Self {
        MenuGroup {
            id,
            title,
            icon,
            order,
        }
    }
}

/// 插件菜单项（由插件自定义）。
#[derive(Debug, Clone, Copy)]
pub struct MenuItem {
    /// 页面标识（前端 `viewMap` 的键）。
    pub id: &'static str,
    /// 显示标题。
    pub title: &'static str,
    /// 图标名（前端解析，可为空）。
    pub icon: &'static str,
    /// 所属分组 id；空串表示顶级菜单项。
    pub group: &'static str,
    /// 同一层级内的排序权重（越小越靠前）。
    pub order: i32,
    /// 显示条件键（前端识别，如 `compile_ready`）；空串表示始终显示。
    pub when: &'static str,
}

impl MenuItem {
    pub const fn new(
        id: &'static str,
        title: &'static str,
        icon: &'static str,
        group: &'static str,
        order: i32,
        when: &'static str,
    ) -> Self {
        MenuItem {
            id,
            title,
            icon,
            group,
            order,
            when,
        }
    }
}

/// 插件接口。所有功能模块（控制面板、HTTP 服务、机器人等）实现该 trait。
pub trait Plugin: Send + Sync {
    /// 插件元信息。
    fn meta(&self) -> PluginMeta;

    /// 声明式依赖：本插件依赖的其它插件名（`PluginMeta::name`）。
    /// 引擎据此做拓扑排序（被依赖者先 `init` / `start`），缺失依赖或成环时报错。默认无依赖。
    fn dependencies(&self) -> &[&'static str] {
        &[]
    }

    /// 插件自定义的菜单分组（前端按已加载插件渲染）。默认无。
    fn menu_groups(&self) -> &[MenuGroup] {
        &[]
    }

    /// 插件自定义的菜单项（前端按已加载插件渲染）。默认无。
    fn menu_items(&self) -> &[MenuItem] {
        &[]
    }

    /// 初始化：向引擎注册字典函数、控制面板 API、HTTP 路由等。
    /// 按插件依赖拓扑序调用，可在此读取配置。
    fn init(&self, ctx: &PluginContext) -> Result<()>;

    /// 启动：引擎就绪后调用（如监听端口、建立连接）。默认空实现。
    fn start(&self, _ctx: &PluginContext) -> Result<()> {
        Ok(())
    }

    /// 停止：进程退出前调用，按插件列表逆序。默认空实现。
    fn stop(&self, _ctx: &PluginContext) -> Result<()> {
        Ok(())
    }
}

// ===================== 控制面板（OPUI）API 注册表 =====================

/// 控制面板 API 请求。请求体形如 `{"type":"xxx","data":{...}}`。
#[derive(Debug, Clone)]
pub struct ApiRequest {
    pub type_name: String,
    pub data: serde_json::Value,
    pub remote_addr: String,
    pub headers: HashMap<String, String>,
}

/// 控制面板 API 响应。
#[derive(Debug, Clone)]
pub struct ApiResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

impl ApiResponse {
    pub fn ok(body: serde_json::Value) -> Self {
        ApiResponse { status: 200, body }
    }
    pub fn error(status: u16, msg: impl Into<String>) -> Self {
        ApiResponse {
            status,
            body: serde_json::json!({ "status": "error", "error": msg.into() }),
        }
    }
}

pub type ApiHandler = Arc<dyn Fn(&ApiRequest) -> ApiResponse + Send + Sync>;

// ===================== HTTP 路由注册表 =====================

/// HTTP 请求。
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub remote_addr: String,
}

/// HTTP 响应。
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

/// WebSocket 处理函数：完成握手后由 HTTP 服务端调用，参数为已连接的 `WsConn` 与原始请求。
pub type WsHandler = Arc<dyn Fn(crate::ws::WsConn, &HttpRequest) + Send + Sync>;

/// 控制面板 API 分派表：type -> handler。
#[derive(Default)]
pub struct OpuiRegistry {
    handlers: Mutex<HashMap<String, ApiHandler>>,
}

impl OpuiRegistry {
    pub fn register(&self, types: &[&str], handler: ApiHandler) {
        let mut map = self.handlers.lock().unwrap();
        for t in types {
            map.insert((*t).to_string(), handler.clone());
        }
    }

    pub fn get(&self, type_name: &str) -> Option<ApiHandler> {
        self.handlers.lock().unwrap().get(type_name).cloned()
    }

    pub fn types(&self) -> Vec<String> {
        self.handlers.lock().unwrap().keys().cloned().collect()
    }
}

// ===================== 插件注册表 =====================

/// 已加载插件的公开信息（供控制面板 / 前端查询）。
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub dependencies: Vec<String>,
}

/// 插件注册表：启动时由引擎按解析出的拓扑序填充，插件可在 `init` / `start` 中读取
/// （如控制面板注册 `list_plugins` 供前端渲染左侧菜单）。
#[derive(Default)]
pub struct PluginRegistry {
    plugins: Mutex<Vec<PluginInfo>>,
    groups: Mutex<Vec<MenuGroup>>,
    items: Mutex<Vec<MenuItem>>,
}

impl PluginRegistry {
    /// 登记一条插件信息；同名插件原位覆盖（动态插件可先于引擎启动登记）。
    pub fn push_plugin(&self, info: PluginInfo) {
        let mut list = self.plugins.lock().unwrap();
        if let Some(existing) = list.iter_mut().find(|p| p.name == info.name) {
            *existing = info;
        } else {
            list.push(info);
        }
    }

    /// 登记插件贡献的菜单：分组与菜单项均按 id 去重（重复登记时原位覆盖）。
    pub fn push_menus(&self, groups: Vec<MenuGroup>, items: Vec<MenuItem>) {
        let mut g = self.groups.lock().unwrap();
        for group in groups {
            if let Some(existing) = g.iter_mut().find(|x| x.id == group.id) {
                *existing = group;
            } else {
                g.push(group);
            }
        }
        let mut it = self.items.lock().unwrap();
        for item in items {
            if let Some(existing) = it.iter_mut().find(|x| x.id == item.id) {
                *existing = item;
            } else {
                it.push(item);
            }
        }
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.plugins.lock().unwrap().clone()
    }

    pub fn menu_groups(&self) -> Vec<MenuGroup> {
        self.groups.lock().unwrap().clone()
    }

    pub fn menu_items(&self) -> Vec<MenuItem> {
        self.items.lock().unwrap().clone()
    }

    /// 序列化为前端可直接使用的 JSON：`{ plugins, groups, items }`。
    pub fn to_json(&self) -> serde_json::Value {
        let plugins: Vec<serde_json::Value> = self
            .plugins()
            .into_iter()
            .map(|p| {
                serde_json::json!({
                    "name": p.name,
                    "version": p.version,
                    "description": p.description,
                    "dependencies": p.dependencies,
                })
            })
            .collect();
        let groups: Vec<serde_json::Value> = self
            .menu_groups()
            .into_iter()
            .map(|g| {
                serde_json::json!({
                    "id": g.id,
                    "title": g.title,
                    "icon": g.icon,
                    "order": g.order,
                })
            })
            .collect();
        let items: Vec<serde_json::Value> = self
            .menu_items()
            .into_iter()
            .map(|i| {
                serde_json::json!({
                    "id": i.id,
                    "title": i.title,
                    "icon": i.icon,
                    "group": i.group,
                    "order": i.order,
                    "when": i.when,
                })
            })
            .collect();
        serde_json::json!({ "plugins": plugins, "groups": groups, "items": items })
    }
}

/// HTTP 路由表。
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

    /// 注销一个 HTTP 路由（精确匹配方法 + 路径，忽略大小写；`method` 传 `*` 仅匹配通配注册）。
    /// 供 `服务器.关闭` / `创建WS 设置访问路径` 等在重建路由前移除旧注册。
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

    /// 查找 WebSocket 路由：精确匹配优先，其次前缀匹配（路径以 `*` 结尾）。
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

    /// 查找匹配的路由：先精确匹配，再前缀匹配（路径以 `*` 结尾视为前缀）。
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

// ===================== 全局字典函数注册表 =====================

/// 全局内置函数注册表（进程级单例）。
///
/// `l` 为最多参数个数，`unlimited` 为无上限开关（为真时忽略 `l`）。
pub fn register_dic_func(
    name: &str,
    l: u32,
    unlimited: bool,
    func: impl Fn(&mut crate::inputs::DicInputs) -> Result<crate::value::Value> + Send + Sync + 'static,
) {
    crate::funcs::register(name, l, unlimited, func);
}

/// 便捷宏：批量注册字典函数。用法：`register_funcs! { "名字" => 2 => false => |d| {...}, ... }`
#[macro_export]
macro_rules! register_funcs {
    ($($name:literal => $l:literal => $unlimited:literal => $f:expr),* $(,)?) => {{
        $(
            $crate::plugin::register_dic_func($name, $l, $unlimited, $f);
        )*
    }};
}
