use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tungstenite::stream::MaybeTlsStream;
use tungstenite::WebSocket;

use crate::base::error::EngineError;
use crate::net::http::types::{HttpRequest, HttpResponse, RouteRegistry};
use crate::net::http::{self as httpd, HttpServer, WsWriter};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::dict::runner::{call_func_with_p, dic_run, dic_run_private, NebulaDic};
use crate::runtime::core::value::{Val, Value};
use crate::net::ws::{WsConn, WsError, WsMessage};
use crate::Result;

type ServerMethod = Arc<dyn Fn(&mut DicInputs, &str) -> Result<Value> + Send + Sync>;

static OBJECT_METHODS: std::sync::OnceLock<Mutex<Vec<(String, ServerMethod)>>> =
    std::sync::OnceLock::new();

fn object_methods() -> &'static Mutex<Vec<(String, ServerMethod)>> {
    OBJECT_METHODS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注册一个服务器对象扩展方法（插件在 init 阶段调用；对之后创建的服务器生效）。
/// 同名方法原地替换，避免库重载时重复堆积。
pub fn register_object_method(
    name: &str,
    f: impl Fn(&mut DicInputs, &str) -> Result<Value> + Send + Sync + 'static,
) {
    let f: ServerMethod = Arc::new(f);
    let mut list = object_methods().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = list.iter_mut().find(|(n, _)| n == name) {
        slot.1 = f;
    } else {
        list.push((name.to_string(), f));
    }
}

/// 内置函数「创建服务器」实现。
pub(crate) fn server_create(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let routes = httpd::routes();
    create_server(d, &routes)
}

/// 内置函数「创建WS」实现。
pub(crate) fn ws_create(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let routes = httpd::routes();
    create_ws(d, &routes)
}

/// 内置函数「终止服务器」实现。
pub(crate) fn stop_server(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw = d.inputs.string(1);
    let raw = raw.trim();
    let ms = if raw.is_empty() {
        0
    } else {
        raw.parse::<u64>()
            .map_err(|_| EngineError::new("终止服务器：延迟毫秒需要 0 到 300000 之间的整数"))?
    };
    if ms > 300_000 {
        return Err(EngineError::new(
            "终止服务器：延迟毫秒需要 0 到 300000 之间的整数",
        ));
    }
    if ms == 0 {
        for srv in httpd::all() {
            srv.close();
        }
    } else {
        httpd::shutdown_and_drain(Duration::from_millis(ms));
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「WS广播」实现。
pub(crate) fn ws_broadcast(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let prefix = d.inputs.string(1);
    if prefix.trim().is_empty() {
        return Err(EngineError::new("WS广播：路径前缀不能为空"));
    }
    let sent = httpd::broadcast_ws_text(prefix.trim(), &d.inputs.string(2));
    // 返回成功入队的连接数，便于调用方判断有没有页面在接收。
    Ok(Value::number((sent as i64) as f64))
}

/// 内置函数「注册路由」实现。
pub(crate) fn register_route(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    register_route_value(&httpd::routes(), d, 1)
}

/// 内置函数「取消路由」实现。
pub(crate) fn unregister_route(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    unregister_route_value(&httpd::routes(), d, 1)
}

/// 从指定服务器的路由表撤回一条 HTTP 路由（全局取消 / `服务器.取消路由` 共用）。
fn unregister_route_value(routes: &Arc<RouteRegistry>, d: &DicInputs, base: usize) -> Result<Value> {
    let method = d.inputs.string(base);
    let path = d.inputs.string(base + 1);
    if method.trim().is_empty() || path.trim().is_empty() {
        return Err(EngineError::new("取消路由：方法 / 路径 不能为空"));
    }
    routes.unregister(&method, &path);
    Ok(Value::Str(String::new()))
}

/// 把一条路由登记到指定服务器的路由表（全局注册 / `服务器.注册路由` 共用）。
/// 第三参可以是词库文件路径（配合触发词执行）或函数值 `%函数@名%`（直接调用）。
/// base 为「方法」参数下标：全局注册从 1 开始，服务器方法从 1 开始。
fn register_route_value(routes: &Arc<RouteRegistry>, d: &DicInputs, base: usize) -> Result<Value> {
    let method = d.inputs.string(base);
    let path = d.inputs.string(base + 1);
    let target = d.inputs.get_cloned(base + 2);
    let tenant_raw = d.inputs.string_default(base + 4, "");
    let owner = crate::builtins::current_lib_owner(d);
    if method.trim().is_empty() || path.trim().is_empty() {
        return Err(EngineError::new(
            "注册路由：方法 / 路径 / 词库文件 不能为空",
        ));
    }
    // 第五个参数可选：租户名。绑定在服务端路由上，请求方不能用头部改租户。
    let tenant = if tenant_raw.trim().is_empty() {
        None
    } else {
        let id = crate::security::tenant::TenantId::parse(&tenant_raw)
            .map_err(|e| EngineError::new(format!("注册路由：{e}")))?;
        crate::security::tenant::ensure(&id)
            .map_err(|e| EngineError::new(format!("注册路由：创建租户目录失败：{e}")))?;
        Some(id)
    };
    let handler: crate::net::http::types::HttpHandler = match target {
        Value::Func(func) => {
            let handler = httpd::RouteHandler {
                dic: d.dic.clone(),
                scope: d.v.clone(),
                func,
                scope_root: d.v.root(),
            };
            Arc::new(move |req: &HttpRequest| {
                crate::net::webdic::serve_with_route_func(&handler, &req.path, req)
            })
        }
        Value::Ptr(_) => {
            return Err(EngineError::new(
                "注册路由：函数值请用 `%函数@函数名%` 取得",
            ))
        }
        other => {
            // 路由词库可能被其他线程 / 进程加载，登记时就把 `@/` 展开成真实路径。
            let file = crate::builtins::expand_at_path(&crate::runtime::core::value::convert::any_to_string(&other));
            if file.trim().is_empty() {
                return Err(EngineError::new(
                    "注册路由：方法 / 路径 / 词库文件 不能为空",
                ));
            }
            let trigger = d
                .inputs
                .string_default(base + 3, crate::runtime::core::model::MAIN_TRIGGER);
            let (file2, trigger2) = (file.clone(), trigger.clone());
            Arc::new(move |req: &HttpRequest| dispatch_dic_file(&file2, &trigger2, req))
        }
    };
    routes.unregister(&method, &path);
    routes.register_owned(
        &method,
        &path,
        Arc::new(move |req: &HttpRequest| {
            let _tenant = tenant.as_ref().map(|id| crate::security::tenant::enter(id.clone()));
            if let Some(id) = tenant.as_ref() {
                if let Err(response) = crate::security::tenant::authorize_http(id, req) {
                    return response;
                }
            }
            handler(req)
        }),
        owner.as_deref(),
    );
    Ok(Value::Str(String::new()))
}

/// 把路由请求上下文写入全局变量（路由词库文件与函数值路由共用）。
pub(crate) fn inject_request_vars(g: &Val, req: &HttpRequest) {
    g.set(
        "请求租户",
        Value::Str(
            crate::security::tenant::current()
                .map(|id| id.as_str().to_string())
                .unwrap_or_default(),
        ),
    );
    g.set("请求方法", Value::Str(req.method.clone()));
    g.set("请求路径", Value::Str(req.path.clone()));
    g.set(
        "请求体",
        Value::Str(String::from_utf8_lossy(&req.body).into_owned()),
    );
    g.set("远端地址", Value::Str(req.remote_addr.clone()));
    g.set("请求参数", Value::Str(json_map(&req.query)));
    g.set("路径参数", Value::Str(json_map(&req.params)));
    g.set("请求头", Value::Str(json_map(&req.headers)));
}

/// 执行一个「路由词库」文件并合成响应：注入请求上下文全局变量，输出即响应体。
fn dispatch_dic_file(path: &str, trigger: &str, req: &HttpRequest) -> HttpResponse {
    let Ok(dic) = NebulaDic::from_file(path) else {
        // 不把绝对路径回显给客户端，详细原因只写日志。
        crate::host::logger::log(
            crate::host::logger::Level::Error,
            "httpd",
            &format!("路由词库文件缺失或无法加载：{path}"),
            &[],
        );
        let mut resp = HttpResponse::text("服务器内部错误");
        resp.status = 500;
        return resp;
    };
    let g = &dic.val.root();
    inject_request_vars(g, req);
    let out = dic_run(&dic, trigger);
    let st = crate::net::http::take_response_status();
    let hs = crate::net::http::take_response_headers();
    let status = if st == 0 { 200 } else { st };
    // 词库用 `$设置头部 Content-Type …$` 显式指定时优先采用（静态资源直出依赖它，
    // 否则 HTML / JS / CSS 会全部按 text/plain 发，nosniff 下浏览器直接拒绝执行）；
    // 未指定时再按正文首字符猜 JSON / 纯文本。
    //
    // 路由函数返回 Bytes（如 `$输出图 png$`）时，dic_run 的文本化结果是 `±img=<base64>±`
    // 信封；整段就是一个信封时必须还原成二进制，否则浏览器只会显示这串文本。
    let img = crate::runtime::core::value::convert::decode_image_marker(out.trim());
    let img_mime = img.as_ref().map(|(_, m)| *m);
    let content_type = hs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| {
            if let Some(mime) = img_mime {
                return mime.to_string();
            }
            let head = out.trim_start();
            if head.starts_with('{') || head.starts_with('[') {
                "application/json; charset=utf-8".to_string()
            } else {
                "text/plain; charset=utf-8".to_string()
            }
        });
    // `$输出静态` 等内置函数把 ETag / Content-Encoding / Vary 等写在线程响应头里；
    // 这里取走后必须放回，让外层 dispatch_inner 统一写回，否则预压缩资源会缺少
    // Content-Encoding，浏览器按明文解析 .br/.gz 字节导致前端脚本报错、页面空白。
    for (k, v) in &hs {
        crate::net::http::set_response_header(k, v);
    }
    HttpResponse {
        status,
        content_type,
        body: match img {
            Some((bytes, _)) => bytes,
            None => out.into_bytes(),
        },
    }
}

/// 把字符串映射序列化为 JSON 对象文本（用于注入 请求头 / 请求参数）。
fn json_map(m: &std::collections::HashMap<String, String>) -> String {
    serde_json::to_string(m).unwrap_or_else(|_| "{}".to_string())
}

/// 创建服务器：创建并登记服务器实例（不监听，需再调用对象方法 启动）。
fn create_server(d: &mut DicInputs, routes: &Arc<RouteRegistry>) -> Result<Value> {
    create_server_impl(d, routes)
}

fn create_server_impl(d: &mut DicInputs, routes: &Arc<RouteRegistry>) -> Result<Value> {
    let mut addr = d.inputs.string(1);
    if addr.trim().is_empty() {
        addr = default_listen_addr();
    }
    if !addr.contains(':') {
        addr = format!(":{}", addr);
    }

    let srv = httpd::create(&addr, routes.clone());

    // 只接收监听地址；代理协议、路由、SSL、上限等一律由对象方法单独设置，便于热更新。
    let local = Val::arc();
    local.set("端口地址", Value::Str(addr.clone()));
    local.set("跨域", Value::Bool(true));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    {
        let s = srv.clone();
        fn_map.insert(
            "启动".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                s.start().map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "设置路由".to_string(),
            Arc::new(move |d: &mut DicInputs| set_route(&s, d)) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "注册路由".to_string(),
            Arc::new(move |d: &mut DicInputs| register_route_value(&s.routes(), d, 1)) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "取消路由".to_string(),
            Arc::new(move |d: &mut DicInputs| unregister_route_value(&s.routes(), d, 1))
                as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "注册WS".to_string(),
            Arc::new(move |d: &mut DicInputs| register_ws_method(d, &s.routes())) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "关闭".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                s.close();
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "设置每IP连接上限".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let raw = d.inputs.string(1);
                let limit = raw.trim().parse::<usize>().map_err(|_| {
                    EngineError::new(format!(
                        "服务器.设置每IP连接上限：{} 无效，需要 0 到 {}（0 表示不限制）",
                        raw.trim(),
                        httpd::MAX_CONFIGURED_CONNS_PER_IP
                    ))
                })?;
                s.set_max_conns_per_ip(limit).map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "每IP连接上限".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Str(s.max_conns_per_ip().to_string())))
                as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "设置请求体上限".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let raw = d.inputs.string(1);
                let bytes = httpd::parse_body_limit(&raw).ok_or_else(|| {
                    EngineError::new(format!(
                        "服务器.设置请求体上限：{} 无效，需要 1 到 {} 字节（可写 512KB、1MB）",
                        raw.trim(),
                        httpd::MAX_CONFIGURED_BODY_BYTES
                    ))
                })?;
                s.set_max_body(bytes).map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "请求体上限".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Str(s.max_body().to_string()))) as NasFunc,
        );
    }

    {
        // 单一方法：无参数读回当前协议；有参数设置协议。
        // 参数写空值（空串 / null / none / nil / off / 无 / 默认 / 清除，大小写不敏感）
        // 一律归一为「无」：清空本实例策略、回退全局变量「代理协议」（未设置时回退 TRUST_PROXY）。
        let s = srv.clone();
        fn_map.insert(
            "代理协议".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                if d.inputs.is_empty() {
                    return Ok(Value::Str(s.proxy_protocol()));
                }
                let raw = d.inputs.string(1);
                let raw = raw.trim();
                let low = raw.to_ascii_lowercase();
                let is_empty_value = raw.is_empty()
                    || matches!(
                        low.as_str(),
                        "null" | "none" | "nil" | "off" | "无" | "默认" | "清除"
                    );
                if is_empty_value {
                    s.set_proxy_protocol("");
                } else {
                    s.set_proxy_protocol(raw);
                }
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "设置上限".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                let raw = d.inputs.string(2);
                s.set_limit(&name, &raw).map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "上限".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                s.limit(&name).map(Value::Str).ok_or_else(|| {
                    EngineError::new(format!(
                        "上限名称无效：{name}（可用：{}）",
                        httpd::LIMIT_NAMES.join("、")
                    ))
                })
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        let local = local.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(EngineError::new("服务器.设置变量：变量名不能为空"));
                }
                let val = any_to_string(&d.inputs.get_cloned(2));
                s.set_var(&name, &val);
                local.set(&name, Value::Str(val));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "地址".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Str(s.addr()))) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置跨域".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let cors = d.inputs.bool(1);
                local.set("跨域", Value::Bool(cors));
                httpd::set_cors(cors);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "是否运行".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(s.is_running()))) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "路由列表".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let list: Vec<serde_json::Value> = s
                    .routes()
                    .list()
                    .into_iter()
                    .map(|(method, path)| serde_json::json!({ "方法": method, "路径": path }))
                    .collect();
                Ok(Value::Str(
                    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string()),
                ))
            }) as NasFunc,
        );
    }

    // SSL：普通服务器在首次配置证书 / 协议时惰性启用；也可显式调用 启用SSL。
    {
        let s = srv.clone();
        fn_map.insert(
            "启用SSL".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                s.enable_tls();
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "是否SSL".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(s.tls_state().is_some()))) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "已加载证书".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let loaded = s.tls_state().and_then(|t| t.config()).is_some();
                Ok(Value::Bool(loaded))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "加载证书".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let cert = d.inputs.string(1);
                let key = d.inputs.string(2);
                if cert.trim().is_empty() || key.trim().is_empty() {
                    return Err(EngineError::new("服务器.加载证书：证书与私钥路径不能为空"));
                }
                // 类方法不经过 guard_call，证书/私钥读取必须在这里单独做路径校验。
                crate::security::sandbox::guard_path_arg(&cert)?;
                crate::security::sandbox::guard_path_arg(&key)?;
                s.enable_tls()
                    .load_cert(&cert, &key)
                    .map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "设置协议".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let min = d.inputs.string(1);
                let max = d.inputs.string(2);
                s.enable_tls()
                    .set_protocol(&min, &max)
                    .map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "设置客户端证书".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let ca = d.inputs.string(1);
                let mut mode = d.inputs.string(2);
                if mode.trim().is_empty() {
                    mode = "必需".to_string();
                }
                let (enabled, _) =
                    crate::net::http::tls::parse_client_mode(&mode).map_err(EngineError::new)?;
                if !ca.trim().is_empty() {
                    crate::security::sandbox::guard_path_arg(&ca)?;
                }
                if enabled {
                    if ca.trim().is_empty() {
                        return Err(EngineError::new(
                            "服务器.设置客户端证书：启用时必须提供 CA 证书路径",
                        ));
                    }
                    s.enable_tls()
                        .set_client_auth(&ca, &mode)
                        .map_err(EngineError::new)?;
                } else if let Some(state) = s.tls_state() {
                    state
                        .set_client_auth(&ca, &mode)
                        .map_err(EngineError::new)?;
                }
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "加载域名证书".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let domain = d.inputs.string(1);
                let cert = d.inputs.string(2);
                let key = d.inputs.string(3);
                if domain.trim().is_empty() || cert.trim().is_empty() || key.trim().is_empty() {
                    return Err(EngineError::new(
                        "服务器.加载域名证书：域名、证书与私钥都不能为空",
                    ));
                }
                crate::security::sandbox::guard_path_arg(&cert)?;
                crate::security::sandbox::guard_path_arg(&key)?;
                s.enable_tls()
                    .load_domain_cert(&domain, &cert, &key)
                    .map_err(EngineError::new)?;
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let s = srv.clone();
        fn_map.insert(
            "移除域名证书".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let domain = d.inputs.string(1);
                if domain.trim().is_empty() {
                    return Err(EngineError::new("服务器.移除域名证书：域名不能为空"));
                }
                if let Some(state) = s.tls_state() {
                    state
                        .remove_domain_cert(&domain)
                        .map_err(EngineError::new)?;
                }
                Ok(Value::Bool(true))
            }) as NasFunc,
        );
    }

    {
        let methods: Vec<(String, ServerMethod)> = object_methods()
            .lock()
            .unwrap()
            .iter()
            .map(|(n, f)| (n.clone(), f.clone()))
            .collect();
        for (name, f) in methods {
            let addr = addr.clone();
            fn_map.insert(
                name,
                Arc::new(move |d: &mut DicInputs| f(d, &addr)) as NasFunc,
            );
        }
    }

    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// 服务器.设置路由：注入路由函数，或登记编译产物 / 词库路径（`.n`）/ 源码文本。
fn set_route(srv: &Arc<HttpServer>, d: &mut DicInputs) -> Result<Value> {
    let value = d.inputs.get_cloned(1);
    if let Value::Func(func) = &value {
        // 路由函数按请求路径调用，返回值即响应体；来源词库与注册时的作用域一并保存。
        srv.set_route_handler(Some(httpd::RouteHandler {
            dic: d.dic.clone(),
            scope: d.v.clone(),
            func: func.clone(),
            scope_root: d.v.root(),
        }));
        return Ok(Value::Str(String::new()));
    }
    if let Value::Ptr(_) = &value {
        return Err(EngineError::new(
            "服务器.设置路由：函数值请用 `%函数@函数名%` 取得",
        ));
    }
    // 编译产物（`$编译词库$` 返回的「编译数据」或 //@资源 字节）直接登记，避免被当成源码再次编译。
    if let Some(bytes) = extract_compiled_bytes(&value) {
        srv.set_router_compiled(Some(bytes));
        return Ok(Value::Str(String::new()));
    }
    let raw = any_to_string(&value);
    if raw.trim().is_empty() {
        return Err(EngineError::new("服务器.设置路由：参数不能为空"));
    }
    // 对象方法实参统一求值成字符串，`$编译词库$` 的 Map 会退化成
    // `{"编译数据":"<base64>"}`；这里还原成编译数据，避免被当成源码再编译。
    if let Some(bytes) = compiled_from_json_text(&raw) {
        srv.set_router_compiled(Some(bytes));
        return Ok(Value::Str(String::new()));
    }
    if raw.ends_with(".n") {
        // 路径先登记：默认文件由 `pkg/初始化` 在启动词库执行完毕后加载，首个请求前就绪。
        srv.set_router_dic(Some(raw));
    } else {
        crate::runtime::dict::compiled::ensure_external_dic_allowed("从源码创建路由词库")?;
        let lines = crate::base::util::split_lines(raw.as_bytes());
        let bv = crate::lang::parser::build_dic("服务器", &lines);
        match crate::runtime::dict::imports::marshal_build_value(&bv) {
            Ok(bytes) => srv.set_router_compiled(Some(bytes)),
            Err(_) => {
                let tmp = temp_dic_path();
                std::fs::write(&tmp, raw.as_bytes())?;
                srv.set_router_dic(Some(tmp));
            }
        }
    }
    Ok(Value::Str(String::new()))
}

/// WS 会话入口：词库文件，或注册时传入的函数值（`%函数@名%`）。
#[derive(Clone)]
enum WsSession {
    File(String),
    Func(WsFuncHandler),
}

/// 函数值会话：保存注册点的词库、作用域与函数值，每条消息调用该函数。
#[derive(Clone)]
struct WsFuncHandler {
    dic: Arc<crate::runtime::core::model::BuildValue>,
    scope: crate::runtime::core::value::DicVal,
    func: Arc<crate::runtime::core::model::FuncBox>,
    /// 保持注册时作用域根的强引用：父帧只存弱引用，注册函数退出后根帧会被释放。
    scope_root: Arc<Val>,
}

struct WsState {
    path: String,
    session: WsSession,
    cors: bool,
    protocols: Vec<String>,
    /// 该路由是否允许协商 permessage-deflate；None 表示实时跟随全局变量 `WS_DEFLATE`。
    allow_deflate: Option<bool>,
    /// 注册该 WS 路由的库名；重注册（改路径 / 改子协议等）沿用原归属，供卸载库按 owner 清理。
    owner: Option<String>,
    /// 协议级自动心跳的 Ping 间隔毫秒；0 表示关闭（默认关闭）。
    hb_ms: u64,
    /// 超过该毫秒收不到任何帧即关闭连接；0 随心跳关闭。
    hb_timeout_ms: u64,
}

/// 解析 `设置心跳 间隔毫秒 [超时毫秒]`：间隔 0 关闭；超时留空或 0 时按 3 个间隔计算。
fn parse_ws_heartbeat(d: &DicInputs, func: &str) -> Result<(u64, u64)> {
    let raw = d.inputs.string(1);
    let interval = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| EngineError::new(format!("{func}：间隔需要毫秒整数（0 表示关闭）")))?;
    if interval != 0 && interval < 100 {
        return Err(EngineError::new(format!(
            "{func}：间隔最小 100 毫秒（0 表示关闭）"
        )));
    }
    if interval == 0 {
        return Ok((0, 0));
    }
    let timeout_raw = d.inputs.string(2);
    let timeout = if timeout_raw.trim().is_empty() {
        0
    } else {
        timeout_raw
            .trim()
            .parse::<u64>()
            .map_err(|_| EngineError::new(format!("{func}：超时需要毫秒整数")))?
    };
    let timeout = if timeout == 0 {
        interval.saturating_mul(3)
    } else {
        timeout.max(interval)
    };
    Ok((interval, timeout))
}

/// 解析 `$创建WS` 的可选子协议参数：列表、逗号分隔字符串或 JSON 字符串数组。
fn parse_ws_protocols(value: Value) -> Result<Vec<String>> {
    let items: Vec<String> = match value {
        Value::Null => Vec::new(),
        Value::Str(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                Vec::new()
            } else if raw.starts_with('[') {
                let parsed: serde_json::Value = serde_json::from_str(raw)
                    .map_err(|e| EngineError::new(format!("创建WS：子协议 JSON 无效：{}", e)))?;
                let serde_json::Value::Array(arr) = parsed else {
                    return Err(EngineError::new("创建WS：子协议必须是字符串数组"));
                };
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    match item {
                        serde_json::Value::String(s) => out.push(s),
                        _ => {
                            return Err(EngineError::new("创建WS：子协议必须是字符串数组"));
                        }
                    }
                }
                out
            } else {
                raw.split(',').map(|s| s.trim().to_string()).collect()
            }
        }
        Value::List(list) => list
            .iter()
            .map(|v| match v {
                Value::Str(s) => Ok(s),
                _ => Err(EngineError::new("创建WS：子协议列表只能包含字符串")),
            })
            .collect::<Result<Vec<String>>>()?,
        Value::Tuple(list) => list
            .iter()
            .map(|v| match v {
                Value::Str(s) => Ok(s.clone()),
                _ => Err(EngineError::new("创建WS：子协议列表只能包含字符串")),
            })
            .collect::<Result<Vec<String>>>()?,
        _ => {
            return Err(EngineError::new(
                "创建WS：子协议参数需要列表、逗号分隔字符串或 JSON 数组",
            ))
        }
    };
    let mut out: Vec<String> = Vec::new();
    for p in items {
        if p.is_empty() {
            continue;
        }
        if !crate::net::ws::valid_protocol_token(&p) {
            return Err(EngineError::new(format!("创建WS：子协议名称不合法：{}", p)));
        }
        if !out.iter().any(|x| x == &p) {
            out.push(p);
        }
    }
    if out.len() > 16 {
        return Err(EngineError::new("创建WS：子协议最多 16 个"));
    }
    Ok(out)
}

/// 解析 WS 会话入口参数：词库路径（字符串）或函数值（`%函数@名%`）。
fn parse_ws_session(d: &DicInputs, func: &str) -> Result<WsSession> {
    match d.inputs.get_cloned(2) {
        Value::Func(f) => Ok(WsSession::Func(WsFuncHandler {
            dic: d.dic.clone(),
            scope: d.v.clone(),
            func: f,
            scope_root: d.v.root(),
        })),
        Value::Ptr(_) => Err(EngineError::new(format!(
            "{func}：函数值请用 `%函数@函数名%` 取得"
        ))),
        _ => {
            let p = crate::builtins::expand_at_path(&d.inputs.string(2));
            if p.is_empty() {
                return Err(EngineError::new(format!("{func}：词库路径不能为空")));
            }
            Ok(WsSession::File(p))
        }
    }
}

/// 创建WS：注册一个 WebSocket 监听路径并返回 WS 对象；事件触发走词库 / 函数值执行。
fn create_ws(d: &mut DicInputs, routes: &Arc<RouteRegistry>) -> Result<Value> {
    let mut addr = d.inputs.string(1);
    if addr.is_empty() {
        return Err(EngineError::new("创建WS：访问路径不能为空"));
    }
    if !addr.starts_with('/') {
        addr = format!("/{}", addr);
    }
    let session = parse_ws_session(d, "创建WS")?;
    let cors = if d.inputs.len_ok(&["3", "4"]) {
        d.inputs.bool(3)
    } else {
        true
    };
    let protocols = parse_ws_protocols(d.inputs.get_cloned(4))?;

    // 会话词库只登记路径：默认模板由 `pkg/初始化` 加载，引擎不再按缺失自动释放。
    let owner = crate::builtins::current_lib_owner(d);
    let state = install_ws_route(routes, &addr, session, cors, protocols.clone(), owner);
    let allow_deflate = crate::host::settings::ws_deflate();

    let local = Val::arc();
    local.set("访问路径", Value::Str(addr.clone()));
    local.set("跨域", Value::Bool(cors));
    local.set("压缩", Value::Bool(allow_deflate));
    local.set(
        "子协议",
        Value::list(protocols.into_iter().map(Value::Str).collect()),
    );
    local.set("心跳间隔", Value::number(0.0));
    local.set("心跳超时", Value::number(0.0));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    {
        let st = state.clone();
        let local = local.clone();
        fn_map.insert(
            "设置跨域".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let cors = d.inputs.bool(1);
                st.lock().unwrap().cors = cors;
                local.set("跨域", Value::Bool(cors));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let st = state.clone();
        let local = local.clone();
        let routes = routes.clone();
        fn_map.insert(
            "设置子协议".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let protocols = parse_ws_protocols(d.inputs.get_cloned(1))?;
                let path = {
                    let mut guard = st.lock().unwrap();
                    guard.protocols = protocols.clone();
                    guard.path.clone()
                };
                local.set(
                    "子协议",
                    Value::list(protocols.into_iter().map(Value::Str).collect()),
                );
                routes.unregister_ws(&path);
                register_ws_route(&routes, &path, st.clone());
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let st = state.clone();
        let local = local.clone();
        let routes = routes.clone();
        fn_map.insert(
            "设置压缩".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let allow = d.inputs.bool(1);
                let path = {
                    let mut guard = st.lock().unwrap();
                    guard.allow_deflate = Some(allow);
                    guard.path.clone()
                };
                local.set("压缩", Value::Bool(allow));
                routes.unregister_ws(&path);
                register_ws_route(&routes, &path, st.clone());
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let st = state.clone();
        fn_map.insert(
            "监听".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let session = match d.inputs.get_cloned(1) {
                    Value::Func(f) => WsSession::Func(WsFuncHandler {
                        dic: d.dic.clone(),
                        scope: d.v.clone(),
                        func: f,
                        scope_root: d.v.root(),
                    }),
                    Value::Ptr(_) => {
                        return Err(EngineError::new(
                            "WS监听：函数值请用 `%函数@函数名%` 取得",
                        ))
                    }
                    _ => {
                        let p = crate::builtins::expand_at_path(&d.inputs.string(1));
                        if p.is_empty() {
                            return Err(EngineError::new("WS监听：路径不能为空"));
                        }
                        WsSession::File(p)
                    }
                };
                st.lock().unwrap().session = session;
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let st = state.clone();
        let local = local.clone();
        let routes = routes.clone();
        fn_map.insert(
            "设置访问路径".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let mut p = d.inputs.string(1);
                if p.is_empty() {
                    return Err(EngineError::new("WS设置访问路径：路径不能为空"));
                }
                if !p.starts_with('/') {
                    p = format!("/{}", p);
                }
                let old = { st.lock().unwrap().path.clone() };
                st.lock().unwrap().path = p.clone();
                if !old.is_empty() && old != p {
                    routes.unregister_ws(&old);
                }
                register_ws_route(&routes, &p, st.clone());
                local.set("访问路径", Value::Str(p));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(EngineError::new("WS设置变量：变量名不能为空"));
                }
                let val = d.inputs.get_cloned(2);
                local.set(&name, val);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let st = state.clone();
        let local = local.clone();
        fn_map.insert(
            "设置心跳".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let (interval, timeout) = parse_ws_heartbeat(d, "WS设置心跳")?;
                {
                    let mut guard = st.lock().unwrap();
                    guard.hb_ms = interval;
                    guard.hb_timeout_ms = timeout;
                }
                local.set("心跳间隔", Value::number(interval as f64));
                local.set("心跳超时", Value::number(timeout as f64));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// 构造 WS 监听状态并登记路由；`创建WS` 与 `服务器.注册WS` 共用。
/// 同路径重复登记时后登记者生效（WS 路由查找是「先注册者优先」，
/// 所以必须先摘掉旧条目，否则新的会话词库永远接管不了已有端点）。
fn install_ws_route(
    routes: &Arc<RouteRegistry>,
    path: &str,
    session: WsSession,
    cors: bool,
    protocols: Vec<String>,
    owner: Option<String>,
) -> Arc<Mutex<WsState>> {
    let state = Arc::new(Mutex::new(WsState {
        path: path.to_string(),
        session,
        cors,
        protocols,
        allow_deflate: None,
        owner,
        hb_ms: 0,
        hb_timeout_ms: 0,
    }));
    routes.unregister_ws(path);
    register_ws_route(routes, path, state.clone());
    state
}

/// `服务器.注册WS 访问路径 会话词库路径 [跨域] [子协议]`：把 WS 端点挂到服务器对象上。
/// 服务器与 `$创建WS` 共用 `httpd::routes()` 全局表，因此两者登记的路由等价。
fn register_ws_method(d: &mut DicInputs, routes: &Arc<RouteRegistry>) -> Result<Value> {
    let mut path = d.inputs.string(1).trim().to_string();
    if path.is_empty() {
        return Err(EngineError::new("服务器.注册WS：访问路径不能为空"));
    }
    if !path.starts_with('/') {
        path = format!("/{}", path);
    }
    let session = parse_ws_session(d, "服务器.注册WS")?;
    let cors = if d.inputs.len_ok(&["3", "4"]) {
        d.inputs.bool(3)
    } else {
        true
    };
    let protocols = parse_ws_protocols(d.inputs.get_cloned(4))?;
    let owner = crate::builtins::current_lib_owner(d);
    install_ws_route(routes, &path, session, cors, protocols, owner);
    Ok(Value::Str(String::new()))
}

/// 在路由表登记一个 WS 监听路径，连接建立后按当前会话入口执行词库 / 函数值。
fn register_ws_route(routes: &Arc<RouteRegistry>, path: &str, state: Arc<Mutex<WsState>>) {
    let (protocols, allow_deflate, owner) = {
        let guard = state.lock().unwrap();
        (
            guard.protocols.clone(),
            guard.allow_deflate,
            guard.owner.clone(),
        )
    };
    routes.register_ws_owned_with(
        path,
        Arc::new(move |conn: WsConn, req: &HttpRequest| {
            let session = state.lock().unwrap().session.clone();
            let writer = httpd::current_ws_writer();
            ws_serve(conn, session, req, writer, state.clone());
        }),
        protocols,
        allow_deflate,
        owner.as_deref(),
    );
}

/// 一条连接的会话执行器：词库模式持有加载后的词库，函数值模式持有回调。
struct WsSessionRun {
    dic: Option<NebulaDic>,
    func: Option<WsFuncHandler>,
}

/// WS 处理函数退出（含 panic）时停止心跳并回收写线程。
struct WsRunGuard {
    running: Arc<AtomicBool>,
    writer: Option<WsWriter>,
}

impl Drop for WsRunGuard {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(w) = &self.writer {
            w.finish();
        }
    }
}

/// WS 会话事件：读循环只收帧并投递，会话词库由独立线程按顺序执行，慢词库不再堵住读循环。
enum WsEvent {
    Connect,
    Message { text: String, typ: String },
    Disconnect { close: Option<(u16, String)> },
}

/// 构造一条连接的会话执行器：词库模式加载一次并跑初始化 / 头部，函数值模式注入 `$断开连接$`。
///
/// 会话词库按连接复用：连接建立时加载一次，之后本连接的所有消息与 [内部] 触发
/// 都跑同一个实例。加载后先跑一次「初始化 + 头部」：页面类词库每次执行都会跑，
/// 会话词库存活时间更长，更需要这份状态（`$引入` 库的模块变量、库入口 [f]初始化
/// 建的索引都在这里落地）。
fn build_ws_session(session: WsSession, writer: &Option<WsWriter>) -> WsSessionRun {
    match session {
        WsSession::File(file) => {
            let dic = NebulaDic::from_file(&file).ok();
            if let Some(d) = dic.as_ref() {
                let _ = crate::runtime::dict::runner::dic_run_script(d);
            }
            WsSessionRun { dic, func: None }
        }
        WsSession::Func(h) => {
            // 函数值模式没有词库生命周期，只按连接复制一份编译产物用于注入 `$断开连接$`。
            let mut data = (*h.dic).detached();
            inject_ws_closer(&mut data, writer);
            WsSessionRun {
                dic: None,
                func: Some(WsFuncHandler {
                    dic: Arc::new(data),
                    scope: h.scope,
                    func: h.func,
                    scope_root: h.scope_root,
                }),
            }
        }
    }
}

/// WS 连接处理：
fn ws_serve(
    mut conn: WsConn,
    session: WsSession,
    req: &HttpRequest,
    writer: Option<WsWriter>,
    state: Arc<Mutex<WsState>>,
) {
    // 连接对象每条连接只构造一次：词库用 `$ws.设置变量 名 值$` 写、`%ws.名%` 读，
    // 同一连接的多条消息共享这份状态，断开后随对象回收。
    let ws_obj = writer.as_ref().map(|w| ws_handle_object(req, w));

    let activity = Arc::new(AtomicU64::new(now_ms()));
    let running = Arc::new(AtomicBool::new(true));
    if let Some(w) = &writer {
        let w = w.clone();
        let activity = activity.clone();
        let running = running.clone();
        std::thread::spawn(move || ws_heartbeat(w, activity, running, state));
    }
    let _run_guard = WsRunGuard {
        running: running.clone(),
        writer: writer.clone(),
    };

    // 共享写句柄可用时，会话词库放到独立会话线程顺序执行：读循环只负责收帧、
    // 心跳应答与投递，词库运行 / 联网等待不再占住连接读循环。
    if let Some(worker_writer) = writer.clone() {
        let (tx, rx) = std::sync::mpsc::channel::<WsEvent>();
        let worker_req = req.clone();
        let worker_ws_obj = ws_obj.clone();
        let worker_writer2 = worker_writer.clone();
        let spawned = std::thread::Builder::new()
            .name("nebula-ws-session".to_string())
            .spawn(move || {
                struct SessionScopeGuard;
                impl Drop for SessionScopeGuard {
                    fn drop(&mut self) {
                        crate::runtime::core::value::clear_session_scope();
                    }
                }
                let _session_scope_guard = SessionScopeGuard;
                let writer_opt = Some(worker_writer2);
                let mut session = build_ws_session(session, &writer_opt);
                while let Ok(ev) = rx.recv() {
                    match ev {
                        WsEvent::Connect => {
                            let out = run_ws_private_trigger(
                                &mut session,
                                &worker_req,
                                &writer_opt,
                                worker_ws_obj.as_ref(),
                                "连接成功",
                            );
                            if !out.is_empty() {
                                if let Some(w) = &writer_opt {
                                    let _ = w.send_text(&out);
                                }
                            }
                        }
                        WsEvent::Message { text, typ } => {
                            let out = run_ws_message(
                                &mut session,
                                &worker_req,
                                &writer_opt,
                                worker_ws_obj.as_ref(),
                                &text,
                                &typ,
                            );
                            if !out.is_empty() {
                                if let Some(w) = &writer_opt {
                                    let _ = w.send_text(&out);
                                }
                            }
                        }
                        WsEvent::Disconnect { close } => {
                            let out = run_ws_private_trigger(
                                &mut session,
                                &worker_req,
                                &writer_opt,
                                worker_ws_obj.as_ref(),
                                "断开连接",
                            );
                            if !out.is_empty() {
                                if let Some(w) = &writer_opt {
                                    let _ = w.send_text(&out);
                                }
                            }
                            if let Some((code, reason)) = close {
                                if let Some(w) = &writer_opt {
                                    let _ = w.send_close_with(code, &reason);
                                }
                            }
                            break;
                        }
                    }
                }
            });
        let worker = match spawned {
            Ok(handle) => handle,
            Err(_) => return,
        };
        let _ = tx.send(WsEvent::Connect);
        loop {
            match conn.read_message() {
                Ok(None) => {
                    let _ = tx.send(WsEvent::Disconnect { close: None });
                    break;
                }
                Ok(Some(WsMessage::Close(frame))) => {
                    let (code, reason) = frame
                        .map(|f| (f.code, f.reason))
                        .unwrap_or((1000, String::new()));
                    let _ = tx.send(WsEvent::Disconnect {
                        close: Some((code, reason)),
                    });
                    break;
                }
                Ok(Some(WsMessage::Ping(p))) => {
                    activity.store(now_ms(), Ordering::SeqCst);
                    let _ = worker_writer.send_pong(&p);
                }
                Ok(Some(WsMessage::Pong(_))) => {
                    activity.store(now_ms(), Ordering::SeqCst);
                }
                Ok(Some(WsMessage::Binary(b))) => {
                    activity.store(now_ms(), Ordering::SeqCst);
                    let text = String::from_utf8_lossy(&b).to_string();
                    if tx
                        .send(WsEvent::Message {
                            text,
                            typ: "二进制消息".to_string(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(Some(WsMessage::Text(msg))) => {
                    activity.store(now_ms(), Ordering::SeqCst);
                    if tx
                        .send(WsEvent::Message {
                            text: msg,
                            typ: "文本消息".to_string(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    let close = match e {
                        WsError::Protocol { code, reason } => Some((code, reason.to_string())),
                        _ => None,
                    };
                    let _ = tx.send(WsEvent::Disconnect { close });
                    break;
                }
            }
        }
        drop(tx);
        let _ = worker.join();
        return;
    }

    struct SessionScopeGuard;
    impl Drop for SessionScopeGuard {
        fn drop(&mut self) {
            crate::runtime::core::value::clear_session_scope();
        }
    }
    let _session_scope_guard = SessionScopeGuard;
    let mut session = build_ws_session(session, &writer);

    let out = run_ws_private_trigger(&mut session, req, &writer, ws_obj.as_ref(), "连接成功");
    if !out.is_empty() {
        send_out(&mut conn, &writer, &out);
    }

    loop {
        match conn.read_message() {
            Ok(None) => {
                run_ws_private_trigger(&mut session, req, &writer, ws_obj.as_ref(), "断开连接");
                break;
            }
            Ok(Some(WsMessage::Close(frame))) => {
                run_ws_private_trigger(&mut session, req, &writer, ws_obj.as_ref(), "断开连接");
                let (code, reason) = frame
                    .map(|f| (f.code, f.reason))
                    .unwrap_or((1000, String::new()));
                close_ws(&mut conn, &writer, code, &reason);
                break;
            }
            Ok(Some(WsMessage::Ping(p))) => {
                activity.store(now_ms(), Ordering::SeqCst);
                let _ = conn.send_pong(&p);
            }
            Ok(Some(WsMessage::Pong(_))) => {
                activity.store(now_ms(), Ordering::SeqCst);
            }
            Ok(Some(WsMessage::Binary(b))) => {
                activity.store(now_ms(), Ordering::SeqCst);
                let text = String::from_utf8_lossy(&b).to_string();
                let out = run_ws_message(
                    &mut session,
                    req,
                    &writer,
                    ws_obj.as_ref(),
                    &text,
                    "二进制消息",
                );
                if !out.is_empty() {
                    send_out(&mut conn, &writer, &out);
                }
            }
            Ok(Some(WsMessage::Text(msg))) => {
                activity.store(now_ms(), Ordering::SeqCst);
                let out = run_ws_message(
                    &mut session,
                    req,
                    &writer,
                    ws_obj.as_ref(),
                    &msg,
                    "文本消息",
                );
                if !out.is_empty() {
                    send_out(&mut conn, &writer, &out);
                }
            }
            Err(e) => {
                run_ws_private_trigger(&mut session, req, &writer, ws_obj.as_ref(), "断开连接");
                if let WsError::Protocol { code, reason } = e {
                    close_ws(&mut conn, &writer, code, reason);
                }
                break;
            }
        }
    }
}

/// 以 [内部] 触发词执行会话词库，返回输出（同一连接的实例由 session 持有）。
/// 函数值模式注入 `%事件%` 调用回调，连接事件输出丢弃（消息事件才回帧）。
fn run_ws_private_trigger(
    session: &mut WsSessionRun,
    req: &HttpRequest,
    writer: &Option<WsWriter>,
    ws_obj: Option<&Value>,
    trigger: &str,
) -> String {
    if let Some(h) = session.func.as_ref() {
        inject_ws_session_vars(req, ws_obj);
        let _ = call_ws_func(h, Vec::new(), "事件", trigger);
        return String::new();
    }
    let Some(dic) = session.dic.as_mut() else {
        return String::new();
    };
    inject_ws_session_vars(req, ws_obj);
    inject_ws_closer(dic.build_mut(), writer);
    dic_run_private(dic, trigger)
}

/// 以 [函数]消息 派发一条 WS 消息：调用会话词库的全局函数 消息，实参为消息原文 （词库内 %参数1% / %括号0% 即原文），并把消息类型写入 P 的「类型」。
/// 函数值模式直接调用注册时的函数值，实参为消息原文，「类型」通过同名变量传入。
fn run_ws_message(
    session: &mut WsSessionRun,
    req: &HttpRequest,
    writer: &Option<WsWriter>,
    ws_obj: Option<&Value>,
    text: &str,
    typ: &str,
) -> String {
    // WS 回调可能跑在没有上下文作用域的连接线程：每条消息安装一个上下文，
    // 脚本内 `%当前上下文%` / 派生任务都能看到稳定的同一节点。
    let _ctx_scope = crate::runtime::state::context::enter(
        crate::runtime::state::context::current_or_root(),
    );
    inject_ws_session_vars(req, ws_obj);
    if let Some(h) = session.func.as_ref() {
        return call_ws_func(h, vec![Value::Str(text.to_string())], "类型", typ);
    }
    let Some(dic) = session.dic.as_mut() else {
        return String::new();
    };
    inject_ws_closer(dic.build_mut(), writer);
    let p = Val::arc();
    p.set("类型", Value::Str(typ.to_string()));
    p.set("事件", Value::Str("消息".to_string()));
    call_func_with_p(dic, "消息", &[text.to_string()], p)
}

/// 调用函数值会话：以注册点作用域为种子，注入消息类型后执行，返回输出文本。
fn call_ws_func(h: &WsFuncHandler, args: Vec<Value>, var: &str, value: &str) -> String {
    // WS 线程没有正在执行的词库调用，需自行计入调用层级，避免递归无上限。
    let _depth = match crate::runtime::exec::interp::enter_call_depth() {
        Ok(guard) => guard,
        Err(limit) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "websocket",
                &format!("WS 函数回调调用层级超限：{limit}"),
                &[],
            );
            return String::new();
        }
    };
    let (locals, anchor) = h.scope.scope.snapshot_locals_and_anchor();
    let scope = Val::arc();
    scope.reset(locals);
    scope.set_parent(Some(anchor));
    scope.set(var, Value::Str(value.to_string()));
    if var != "事件" {
        scope.set("事件", Value::Str("消息".to_string()));
    }
    let scope = crate::runtime::core::value::DicVal { scope };
    match crate::runtime::exec::interp::call_func_value(&h.dic, &scope, &h.func, args) {
        Ok(v) => crate::runtime::core::value::convert::any_to_string(&v),
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "websocket",
                &format!("WS 函数回调出错：{e}"),
                &[],
            );
            String::new()
        }
    }
}

/// 协议级自动心跳：按 `设置心跳` 的间隔发 Ping；超过超时收不到任何帧则关闭连接（1001）。
fn ws_heartbeat(
    w: WsWriter,
    activity: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    state: Arc<Mutex<WsState>>,
) {
    let mut next_ping: Option<u64> = None;
    while running.load(Ordering::SeqCst) {
        let hb_ms = {
            let guard = state.lock().unwrap();
            guard.hb_ms
        };
        // 未开启心跳时低频轮询，开启后按间隔提高精度。
        let tick = if hb_ms == 0 { 1000 } else { hb_ms.min(200) };
        std::thread::sleep(Duration::from_millis(tick));
        if !running.load(Ordering::SeqCst) {
            break;
        }
        let (hb_ms, timeout_ms) = {
            let guard = state.lock().unwrap();
            (guard.hb_ms, guard.hb_timeout_ms)
        };
        if hb_ms == 0 || timeout_ms == 0 {
            next_ping = None;
            continue;
        }
        let now = now_ms();
        if now.saturating_sub(activity.load(Ordering::SeqCst)) > timeout_ms {
            let _ = w.send_close_with(1001, "heartbeat timeout");
            break;
        }
        let due = *next_ping.get_or_insert(now + hb_ms);
        if now >= due {
            if w.send_ping().is_err() {
                break;
            }
            next_ping = Some(now + hb_ms);
        }
    }
}

/// 进程启动以来的单调毫秒（看门狗用；不受系统时钟回拨影响）。
fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// 回发一条文本输出（优先走共享写句柄，保证与广播写入串行化）。
fn send_out(conn: &mut WsConn, writer: &Option<WsWriter>, out: &str) {
    match writer {
        Some(w) => {
            let _ = w.send_text(out);
        }
        None => {
            let _ = conn.send_text(out);
        }
    }
}

/// 回发关闭帧并退出读循环；共享写线程会在帧写完后关闭套接字。
fn close_ws(conn: &mut WsConn, writer: &Option<WsWriter>, code: u16, reason: &str) {
    match writer {
        Some(w) => {
            let _ = w.send_close_with(code, reason);
        }
        None => {
            let _ = conn.send_close_with(code, reason);
        }
    }
}

/// 向会话词库注入 WS 上下文变量：
/// - 访问数据：连接元信息 JSON（路径 / 来源 / GET / 请求头 / IP / Host）
/// - ws：本连接的连接对象（每条连接一个实例，变量写在这里跨消息保留）
///
/// 写进线程会话作用域而不是词库根：库函数的调用帧父链只到库模块，
/// 读不到会话词库根，只有会话作用域才能在任意函数里按名字取到。
fn inject_ws_session_vars(req: &HttpRequest, ws_obj: Option<&Value>) {
    let mut vars = HashMap::new();
    vars.insert("访问数据".to_string(), Value::Str(ws_access_json(req)));
    if let Some(obj) = ws_obj {
        vars.insert("ws".to_string(), obj.clone());
    }
    crate::runtime::core::value::set_session_scope(vars);
}

/// 把 `$断开连接$` 注入会话词库（引擎内部名；服务端会话另可直接用 `$ws.断开连接$`）。
fn inject_ws_closer(dic: &mut crate::runtime::core::model::BuildValue, writer: &Option<WsWriter>) {
    let Some(w0) = writer else {
        return;
    };
    let w = w0.clone();
    let closer = |w: WsWriter| -> NasFunc {
        Arc::new(move |_d: &mut DicInputs| {
            let _ = w.send_close_with(1000, "closed by app");
            Ok(Value::Str(String::new()))
        })
    };
    dic.my_func.insert("断开连接".to_string(), closer(w));
}

/// 构造 WS 连接句柄对象（可用对象）。
fn ws_handle_object(req: &HttpRequest, writer: &WsWriter) -> Value {
    let local = Val::arc();
    local.set("访问路径", Value::Str(req.path.clone()));
    local.set("IP", Value::Str(req.remote_addr.clone()));
    local.set("ip", Value::Str(req.remote_addr.clone()));
    ws_handle_value(local, writer)
}

/// 以既有的 local 作用域构造连接句柄对象（设置变量 / 发送 / 断开连接）。
fn ws_handle_value(local: Arc<Val>, writer: &WsWriter) -> Value {
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let local = local.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.trim().is_empty() {
                    return Err(EngineError::new("ws.设置变量：变量名不能为空"));
                }
                local.set(&name, d.inputs.get_cloned(2));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let w = writer.clone();
        fn_map.insert(
            "发送".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let msg = d.inputs.string(1);
                w.send_text(&msg)
                    .map_err(|e| EngineError::new(format!("发送失败：{}", e)))?;
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let w = writer.clone();
        fn_map.insert(
            "断开连接".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = w.send_close_with(1000, "closed by app");
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 构建 WS 连接的「访问数据」JSON。
fn ws_access_json(req: &HttpRequest) -> String {
    use serde_json::{json, Map, Value as J};
    let mut m = Map::new();
    m.insert("路径".to_string(), json!(req.path));
    m.insert("来源".to_string(), json!(req.method));
    let mut q = Map::new();
    for (k, v) in &req.query {
        q.insert(k.clone(), json!(v));
    }
    m.insert("GET".to_string(), J::Object(q));
    let mut p = Map::new();
    for (k, v) in &req.params {
        p.insert(k.clone(), json!(v));
    }
    m.insert("路径参数".to_string(), J::Object(p));
    let mut h = Map::new();
    for (k, v) in &req.headers {
        h.insert(k.clone(), json!(v));
    }
    m.insert("请求头".to_string(), J::Object(h));
    m.insert("IP".to_string(), json!(req.remote_addr));
    m.insert("ip".to_string(), json!(req.remote_addr));
    m.insert(
        "Host".to_string(),
        json!(req.headers.get("host").cloned().unwrap_or_default()),
    );
    serde_json::to_string(&J::Object(m)).unwrap_or_else(|_| "{}".to_string())
}

/// 默认监听地址：宿主下发值或 127.0.0.1:8080。
fn default_listen_addr() -> String {
    crate::net::http::default_listen_addr()
}

/// 源码文本转临时词库文件路径（服务器.设置路由 传入源码时用）。
fn temp_dic_path() -> String {
    let dir = std::env::temp_dir();
    let name = format!("nebula_router_{}.n", std::process::id());
    dir.join(name).to_string_lossy().to_string()
}

fn any_to_string(v: &Value) -> String {
    crate::runtime::core::value::convert::any_to_string(v)
}

/// 从入参提取「编译数据」字节：Value::Bytes（//@资源 编译产物）或 Value::Map 的「编译数据」字段（$编译词库$ 返回值）。
fn extract_compiled_bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Bytes(b) if !b.is_empty() => Some((**b).clone()),
        Value::Map(m) => match m.get("编译数据") {
            Some(Value::Bytes(b)) if !b.is_empty() => Some((*b).clone()),
            _ => None,
        },
        _ => None,
    }
}

/// 从字符串化的 `$编译词库$` 结果（`{"编译数据":"<base64>"}`）还原编译数据。
fn compiled_from_json_text(raw: &str) -> Option<Vec<u8>> {
    let text = raw.trim();
    if !text.starts_with('{') {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(text).ok()?;
    let data = parsed.get("编译数据")?.as_str()?;
    if data.is_empty() {
        return None;
    }
    crate::base::util::base64_decode(data).filter(|b| !b.is_empty())
}

enum WsClientCmd {
    Text(String),
    Binary(Vec<u8>),
    Close,
    Ping,
}

struct WsInbox {
    q: Mutex<std::collections::VecDeque<String>>,
    cv: Condvar,
    /// 连接已关闭：等待者应立刻返回空串而不是继续阻塞到超时。
    closed: AtomicBool,
    /// 关闭代数：每次 close 在 q 锁内递增（reopen 不重置）。等待者据此识别
    /// 「被 close 唤醒后、重新拿到 q 锁前自动重连又 reopen」的竞态：此时
    /// closed 已是 false，但这次关闭通知仍应让等待返回空串而不是继续睡到超时。
    generation: AtomicU64,
}

impl WsInbox {
    fn new() -> Arc<WsInbox> {
        Arc::new(WsInbox {
            q: Mutex::new(std::collections::VecDeque::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        })
    }

    fn push(&self, msg: String) {
        // 锁毒化不 panic：等待线程以 into_inner 继续用数据，接收线程不能被毒化拖死。
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= 256 {
            q.pop_front();
        }
        q.push_back(msg);
        self.cv.notify_all();
    }

    /// 标记收件箱已关闭并唤醒全部等待者。可重复调用。
    ///
    /// 置标志必须与 wait_cancellable 的「检查 closed → 进入 wait」持同一把 q 锁，
    /// 否则通知可能落在检查之后、入 wait 之前而丢失，等待者会一直睡到超时。
    fn close(&self) {
        let _q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.store(true, Ordering::SeqCst);
        // 代数与 closed 一起在 q 锁内更新：等待者要么看到 closed=true，
        // 要么看到代数变化，不会把这次关闭通知整个丢掉。
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cv.notify_all();
    }

    /// 自动重连成功后重新打开收件箱，让后续等待恢复阻塞。
    /// 与 close 同样持锁，避免与等待者的检查交错。
    fn reopen(&self) {
        let _q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.store(false, Ordering::SeqCst);
    }

    /// 等待下一条消息：收到消息返回文本；超时或连接已关闭返回空串；
    /// 当前线程的取消令牌置位时返回「执行已取消」。
    ///
    /// 取消令牌只是原子标志，没有通知通道，因此登记了取消令牌时以 20ms 为上限
    /// 分段等待（与 quota::sleep_ms 一致），其余情况等到超时；关闭通知走 Condvar，
    /// 不做轮询忙等。
    ///
    /// 「检查 closed → 进入 wait」全程持 q 锁，close 的置位与 notify 也持同一把锁，
    /// 因此不存在「close 已通知、等待者还没睡下」的丢唤醒窗口。另用 generation
    /// 兜住 close 后立刻 reopen 的竞态（详见字段注释）。
    fn wait_cancellable(&self, timeout_ms: u64) -> std::result::Result<String, String> {
        // 锁毒化时不 panic：关闭唤醒比毒化标记更重要，继续用内部数据。
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        crate::base::cancel::check()?;
        if let Some(m) = q.pop_front() {
            return Ok(m);
        }
        if self.closed.load(Ordering::SeqCst) {
            return Ok(String::new());
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms.max(1));
        loop {
            crate::base::cancel::check()?;
            if let Some(m) = q.pop_front() {
                return Ok(m);
            }
            if self.closed.load(Ordering::SeqCst)
                || self.generation.load(Ordering::SeqCst) != generation
            {
                return Ok(String::new());
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Ok(String::new());
            }
            let step = if crate::base::cancel::active() {
                (deadline - now).min(Duration::from_millis(20))
            } else {
                deadline - now
            };
            let (g, _) = self
                .cv
                .wait_timeout(q, step)
                .unwrap_or_else(|e| e.into_inner());
            q = g;
        }
    }
}

/// 接收线程退出（含 panic）时关闭收件箱，保证等待线程被唤醒而不是永久挂起。
struct WsInboxCloseGuard(Arc<WsInbox>);

impl Drop for WsInboxCloseGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod ws_inbox_tests {
    use super::WsInbox;

    /// 锁毒化后 push/close/reopen/wait 都不能 panic，且等待仍可被关闭唤醒。
    #[test]
    fn poisoned_queue_lock_does_not_panic() {
        let inbox = WsInbox::new();
        let poison = inbox.clone();
        let _ = std::thread::spawn(move || {
            let _g = poison.q.lock().unwrap();
            panic!("poison the queue");
        })
        .join();

        inbox.push("hello".to_string());
        assert_eq!(inbox.wait_cancellable(10).expect("不应 panic"), "hello");

        inbox.close();
        assert_eq!(inbox.wait_cancellable(10).expect("不应 panic"), "");

        inbox.reopen();
        let t0 = std::time::Instant::now();
        assert_eq!(inbox.wait_cancellable(20).expect("不应 panic"), "");
        assert!(t0.elapsed() >= std::time::Duration::from_millis(10));
    }
}

#[cfg(test)]
mod access_json_tests {
    use super::ws_access_json;

    /// WS 访问数据同时提供 `IP` 与小写 `ip`，两个键都指向同一个访问者地址。
    #[test]
    fn access_json_exposes_both_ip_keys() {
        let req = crate::HttpRequest {
            method: "GET".to_string(),
            path: "/nebula".to_string(),
            params: std::collections::HashMap::new(),
            query: std::collections::HashMap::new(),
            headers: std::collections::HashMap::new(),
            body: Vec::new(),
            remote_addr: "203.0.113.9:4567".to_string(),
        };
        let j: serde_json::Value =
            serde_json::from_str(&ws_access_json(&req)).expect("访问数据应是 JSON");
        assert_eq!(j["IP"], "203.0.113.9:4567");
        assert_eq!(j["ip"], "203.0.113.9:4567");
    }
}

/// 构造带自定义请求头的客户端握手请求（headers 为 JSON 对象；解析失败则忽略）。
fn client_request(url: &str, headers: Option<&Value>) -> Result<tungstenite::http::Request<()>> {
    use tungstenite::client::IntoClientRequest;
    let mut req = url
        .into_client_request()
        .map_err(|e| EngineError::new(format!("WS连接：{}", e)))?;
    let parsed = match headers {
        Some(Value::Str(s)) if s.trim().is_empty() => None,
        Some(Value::Str(s)) => serde_json::from_str::<serde_json::Value>(s).ok(),
        Some(v @ (Value::Map(_) | Value::List(_) | Value::Tuple(_))) => {
            Some(crate::runtime::core::value::convert::value_to_json(v))
        }
        Some(v) => serde_json::from_str::<serde_json::Value>(&crate::runtime::core::value::convert::any_to_string(v)).ok(),
        None => None,
    };
    if let Some(serde_json::Value::Object(m)) = parsed {
        for (k, v) in m {
            let Some(val) = v.as_str() else { continue };
            if let (Ok(name), Ok(hv)) = (
                tungstenite::http::header::HeaderName::from_bytes(k.as_bytes()),
                tungstenite::http::header::HeaderValue::from_str(val),
            ) {
                req.headers_mut().insert(name, hv);
            }
        }
    }
    Ok(req)
}

type WsClientSocket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

/// 建立 WS 客户端连接：按对象代理策略（专用 / 跟随全局 / 直连）先走 HTTP CONNECT 隧道，再在其上做 TLS / WS 握手。
fn ws_dial(
    request: tungstenite::http::Request<()>,
    proxy_mode: &super::proxy::ProxyMode,
) -> Result<(WsClientSocket, tungstenite::handshake::client::Response)> {
    let url = request.uri().to_string();
    let proxy = super::proxy::ws_proxy_raw(proxy_mode, &url)?;
    let Some(proxy) = proxy else {
        return tungstenite::connect(request)
            .map_err(|e| EngineError::new(format!("WS连接：{}", e)));
    };
    let (host, port) = crate::security::sandbox::url_host_port(&url)
        .ok_or_else(|| EngineError::new(format!("WS连接：无法解析地址 {}", url)))?;
    let stream = ws_proxy_tunnel(&proxy, &host, port)?;
    let _ = stream.set_nodelay(true);
    let result = if url.starts_with("wss://") {
        tungstenite::client_tls_with_config(request, stream, None, None)
    } else {
        tungstenite::client::client_with_config(request, MaybeTlsStream::Plain(stream), None)
    };
    result.map_err(|e| match e {
        tungstenite::HandshakeError::Failure(f) => {
            EngineError::new(format!("WS连接：{}", f))
        }
        tungstenite::HandshakeError::Interrupted(_) => {
            EngineError::new("WS连接：握手被中断")
        }
    })
}

/// 通过 HTTP 代理的 CONNECT 方法建立到目标主机的 TCP 隧道。
fn ws_proxy_tunnel(proxy_raw: &str, host: &str, port: u16) -> Result<std::net::TcpStream> {
    use std::io::{Read, Write};
    use std::time::Duration;

    let raw = proxy_raw.trim();
    let (scheme, rest) = match raw.find("://") {
        Some(i) => (&raw[..i], &raw[i + 3..]),
        None => ("http", raw),
    };
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(EngineError::new(format!(
            "WS连接：不支持的代理协议 {}",
            scheme
        )));
    }
    let authority = rest.split('/').next().unwrap_or(rest);
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    let (proxy_host, proxy_port) = crate::security::sandbox::url_host_port(&format!("http://{}", hostport))
        .ok_or_else(|| EngineError::new(format!("WS连接：代理地址无效 {}", proxy_raw)))?;
    let mut stream = std::net::TcpStream::connect((proxy_host.as_str(), proxy_port))
        .map_err(|e| EngineError::new(format!("WS连接：连接代理失败 {}", e)))?;
    let target = if host.contains(':') {
        format!("[{}]:{}", host, port)
    } else {
        format!("{}:{}", host, port)
    };
    let mut req = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Connection: Keep-Alive\r\n"
    );
    if let Some(u) = userinfo {
        req.push_str(&format!(
            "Proxy-Authorization: Basic {}\r\n",
            crate::base::util::base64_encode(u.as_bytes())
        ));
    }
    req.push_str("\r\n");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    stream
        .write_all(req.as_bytes())
        .map_err(|e| EngineError::new(format!("WS连接：代理握手失败 {}", e)))?;
    let mut resp = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(EngineError::new("WS连接：代理提前关闭连接"));
            }
            Ok(_) => {
                resp.push(byte[0]);
                if resp.ends_with(b"\r\n\r\n") {
                    break;
                }
                if resp.len() > 16 * 1024 {
                    return Err(EngineError::new("WS连接：代理响应头过长"));
                }
            }
            Err(e) => return Err(EngineError::new(format!("WS连接：读取代理响应失败 {}", e))),
        }
    }
    let text = String::from_utf8_lossy(&resp);
    let status = text.lines().next().unwrap_or("");
    let code = status.split_whitespace().nth(1).unwrap_or("");
    if code != "200" {
        return Err(EngineError::new(format!(
            "WS连接：代理 CONNECT 被拒绝（{}）",
            status.trim()
        )));
    }
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

/// WS连接 <地址> [自动重连] [心跳毫秒] [请求头JSON]：返回 WS 客户端对象（尚未连接）， 通过对象方法配置后再 启动：
pub(crate) fn ws_connect(d: &mut DicInputs) -> Result<Value> {
    let addr = d.inputs.string(1);
    if addr.trim().is_empty() {
        return Err(EngineError::new("WS连接：地址不能为空"));
    }
    let auto = d.inputs.bool(2);
    let hb_ms = d
        .inputs
        .int_checked_opt(3, 0, i64::MAX)
        .map_err(EngineError::new)?
        .unwrap_or(0) as u64;
    let headers = d
        .inputs
        .get(4)
        .cloned()
        .unwrap_or_else(|| Value::Str(String::new()));
    let scheme = if addr.starts_with("wss://") || addr.starts_with("https://") {
        "wss"
    } else {
        "ws"
    };
    let stripped = addr
        .trim_start_matches("ws://")
        .trim_start_matches("wss://")
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let url = format!("{}://{}", scheme, stripped);

    let (tx, rx) = std::sync::mpsc::channel::<WsClientCmd>();
    let stop = Arc::new(AtomicBool::new(false));
    let inbox = WsInbox::new();
    let cfg = Arc::new(Mutex::new(WsClientCfg {
        url,
        auto,
        hb_ms,
        headers,
        entry: None,
        inject: HashMap::new(),
        proto_hb_ms: 0,
        proto_hb_timeout_ms: 0,
        proxy: super::proxy::ProxyMode::Inherit,
    }));
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    let started = Arc::new(AtomicBool::new(false));

    let local = Val::arc();
    local.set("地址", Value::Str(addr));
    local.set("心跳间隔", Value::number(0.0));
    local.set("心跳超时", Value::number(0.0));
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let cfg = cfg.clone();
        fn_map.insert(
            "监听".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                // 会话入口：词库路径，或函数值（`%函数@名%`）。连接线程稍后才注册，
                // 词库模式先把 `@/` 展开成真实路径。
                let entry = match d.inputs.get_cloned(1) {
                    Value::Func(f) => WsClientEntry::Func(WsFuncHandler {
                        dic: d.dic.clone(),
                        scope: d.v.clone(),
                        func: f,
                        scope_root: d.v.root(),
                    }),
                    Value::Ptr(_) => {
                        return Err(EngineError::new(
                            "WS监听：函数值请用 `%函数@函数名%` 取得",
                        ))
                    }
                    _ => WsClientEntry::File(crate::builtins::expand_at_path(&d.inputs.string(1))),
                };
                cfg.lock().unwrap().entry = Some(entry);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let cfg = cfg.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let k = d.inputs.string(1);
                if !k.trim().is_empty() {
                    cfg.lock().unwrap().inject.insert(k, d.inputs.string(2));
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let cfg = cfg.clone();
        let local = local.clone();
        fn_map.insert(
            "设置心跳".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let (interval, timeout) = parse_ws_heartbeat(d, "WS设置心跳")?;
                {
                    let mut c = cfg.lock().unwrap();
                    c.proto_hb_ms = interval;
                    c.proto_hb_timeout_ms = timeout;
                }
                local.set("心跳间隔", Value::number(interval as f64));
                local.set("心跳超时", Value::number(timeout as f64));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let cfg = cfg.clone();
        fn_map.insert(
            "设置代理".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let mode = super::proxy::proxy_mode_from_raw(&d.inputs.string(1))?;
                cfg.lock().unwrap().proxy = mode;
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let cfg = cfg.clone();
        fn_map.insert(
            "清除代理".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                cfg.lock().unwrap().proxy = super::proxy::ProxyMode::Off;
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let cfg = cfg.clone();
        let tx = tx.clone();
        let stop = stop.clone();
        let inbox = inbox.clone();
        let rx_slot = rx_slot.clone();
        let started = started.clone();
        fn_map.insert(
            "启动".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                if started.swap(true, Ordering::SeqCst) {
                    return Ok(Value::Str(String::new()));
                }
                let (url, auto, hb_ms, headers, entry, inject, proxy) = {
                    let mut c = cfg.lock().unwrap();
                    let entry = c.entry.take().unwrap_or_else(WsClientEntry::default_file);
                    let inject = std::mem::take(&mut c.inject);
                    (
                        c.url.clone(),
                        c.auto,
                        c.hb_ms,
                        c.headers.clone(),
                        entry,
                        inject,
                        c.proxy.clone(),
                    )
                };
                // 会话词库只按路径执行：默认模板由 `pkg/初始化` 加载，引擎不再自动释放。
                let inject_json = serde_json::to_string(&inject).unwrap_or_default();
                let rx = rx_slot.lock().unwrap().take();
                // 接收线程不继承父线程的 thread-local，显式把取消链带过去，
                // 宿主取消后读循环才能退出并 close 收件箱。
                let cancel_tokens = crate::base::cancel::tokens();
                // 线程局部上下文同样不跨线程：把创建时的上下文带进接收 / 心跳线程。
                let ctx_parent = crate::runtime::state::context::current_or_root();
                if auto {
                    let (tx2, stop2, inbox2) = (tx.clone(), stop.clone(), inbox.clone());
                    let (e, inj, h, p) =
                        (entry.clone(), inject_json.clone(), headers, proxy.clone());
                    let cfg2 = cfg.clone();
                    if let Some(rx) = rx {
                        let tokens = cancel_tokens.clone();
                        let ctx = ctx_parent.clone();
                        std::thread::spawn(move || {
                            let _cancel = crate::base::cancel::enter_tokens(tokens);
                            let _ctx_scope = crate::runtime::state::context::enter(ctx);
                            ws_client_auto(url, e, rx, tx2, stop2, h, inbox2, inj, cfg2, p)
                        });
                    }
                } else {
                    let req = match client_request(&url, Some(&headers)) {
                        Ok(req) => req,
                        Err(e) => {
                            inbox.close();
                            return Err(e);
                        }
                    };
                    let (mut socket, _resp) = match ws_dial(req, &proxy) {
                        Ok(v) => v,
                        Err(e) => {
                            inbox.close();
                            return Err(e);
                        }
                    };
                    set_ws_nonblocking(&socket);
                    let mut run = WsClientRun::new(entry.clone(), tx.clone(), &inject_json);
                    let out = run.private("连接成功");
                    if !out.is_empty() {
                        let _ = tx.send(WsClientCmd::Text(out));
                    }
                    let (inbox2, cfg2) = (inbox.clone(), cfg.clone());
                    if let Some(rx) = rx {
                        let tokens = cancel_tokens.clone();
                        let ctx = ctx_parent.clone();
                        std::thread::spawn(move || {
                            let _cancel = crate::base::cancel::enter_tokens(tokens);
                            let _ctx_scope = crate::runtime::state::context::enter(ctx);
                            ws_client_loop(&mut socket, &mut run, &rx, &inbox2, &cfg2);
                        });
                    }
                }
                if hb_ms > 0 {
                    let (tx2, stop2) = (tx.clone(), stop.clone());
                    let run = WsClientRun::new(entry.clone(), tx.clone(), &inject_json);
                    // 心跳线程同样继承取消链：宿主取消后不停连也不会留下永久线程。
                    let tokens = cancel_tokens.clone();
                    let ctx = ctx_parent.clone();
                    std::thread::spawn(move || {
                        let _cancel = crate::base::cancel::enter_tokens(tokens);
                        let _ctx_scope = crate::runtime::state::context::enter(ctx);
                        ws_client_heartbeat(run, tx2, stop2, hb_ms);
                    });
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        fn_map.insert(
            "发送".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let _ = tx.send(WsClientCmd::Text(d.inputs.string(1)));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        fn_map.insert(
            "发送字节".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let data = match d.inputs.get(1) {
                    Some(Value::Bytes(b)) => (**b).clone(),
                    Some(Value::Str(s)) => s.as_bytes().to_vec(),
                    Some(v) => crate::runtime::core::value::convert::any_to_string(v).into_bytes(),
                    None => Vec::new(),
                };
                let _ = tx.send(WsClientCmd::Binary(data));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        let inbox = inbox.clone();
        fn_map.insert(
            "断开连接".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                stop.store(true, Ordering::Relaxed);
                // 先唤醒等待者：即使读线程尚未处理 Close 命令，等待也不该挂到超时。
                inbox.close();
                let _ = tx.send(WsClientCmd::Close);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        fn_map.insert(
            "Ping".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let _ = tx.send(WsClientCmd::Ping);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }
    {
        let inbox = inbox.clone();
        fn_map.insert(
            "等待".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let t = d
                    .inputs
                    .int_checked_opt(1, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                inbox
                    .wait_cancellable(t)
                    .map(Value::Str)
                    .map_err(EngineError::new)
            }) as NasFunc,
        );
    }
    {
        let tx = tx.clone();
        let inbox = inbox.clone();
        fn_map.insert(
            "请求".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let text = d.inputs.string(1);
                let t = d
                    .inputs
                    .int_checked_opt(2, 0, i64::MAX)
                    .map_err(EngineError::new)?
                    .unwrap_or(0) as u64;
                let _ = tx.send(WsClientCmd::Text(text));
                inbox
                    .wait_cancellable(t)
                    .map(Value::Str)
                    .map_err(EngineError::new)
            }) as NasFunc,
        );
    }
    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// 客户端 WS 会话入口：词库文件，或注册时传入的函数值（`%函数@名%`）。
#[derive(Clone)]
enum WsClientEntry {
    File(String),
    Func(WsFuncHandler),
}

impl WsClientEntry {
    /// 未调用 `监听` 时的默认会话词库。
    fn default_file() -> Self {
        WsClientEntry::File("private/websocket/app.n".to_string())
    }
}

struct WsClientCfg {
    url: String,
    auto: bool,
    /// 应用层心跳间隔：定时执行会话的 `[内部]心跳` / `事件=心跳`。
    hb_ms: u64,
    headers: Value,
    entry: Option<WsClientEntry>,
    inject: HashMap<String, String>,
    /// 协议级自动心跳的 Ping 间隔毫秒；0 表示关闭（默认关闭）。
    proto_hb_ms: u64,
    /// 超过该毫秒收不到任何帧即判定为死链；0 随心跳关闭。
    proto_hb_timeout_ms: u64,
    /// 代理策略：默认跟随全局，可用 `设置代理` 改成本连接专用或强制直连。
    proxy: super::proxy::ProxyMode,
}

/// 把底层套接字切为非阻塞（MaybeTlsStream 为非穷尽枚举）。
fn set_ws_nonblocking(ws: &WebSocket<MaybeTlsStream<std::net::TcpStream>>) {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_nonblocking(true);
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_ref().set_nonblocking(true);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        MaybeTlsStream::Rustls(s) => {
            let _ = s.get_ref().set_nonblocking(true);
        }
        _ => {}
    }
}

/// 是否为「暂时无数据」（非致命，可继续）：非阻塞读返回 WouldBlock。
fn is_read_timeout(e: &tungstenite::Error) -> bool {
    matches!(
        e,
        tungstenite::Error::Io(io)
            if io.kind() == std::io::ErrorKind::WouldBlock
                || io.kind() == std::io::ErrorKind::TimedOut
    )
}

/// 客户端读线程：独占连接，循环「读超时 → 处理发送队列 → 再读」。
/// 会话入口在连接建立时构造一次（run），本连接的所有回调共用同一实例。
fn ws_client_loop(
    socket: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    run: &mut WsClientRun,
    rx: &std::sync::mpsc::Receiver<WsClientCmd>,
    inbox: &Arc<WsInbox>,
    cfg: &Arc<Mutex<WsClientCfg>>,
) -> bool {
    // 任何退出路径（关闭帧、EOF、错误、取消、panic）都要唤醒等待者。
    let _close_guard = WsInboxCloseGuard(inbox.clone());
    let mut next_ping: Option<u64> = None;
    let mut last_seen = now_ms();
    loop {
        if crate::base::cancel::is_cancelled() {
            return true;
        }
        let mut closing = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                WsClientCmd::Text(t) => {
                    let _ = socket.send(tungstenite::Message::text(t));
                }
                WsClientCmd::Binary(b) => {
                    let _ = socket.send(tungstenite::Message::binary(b));
                }
                WsClientCmd::Ping => {
                    let _ = socket.send(tungstenite::Message::Ping(Vec::new()));
                }
                WsClientCmd::Close => {
                    let _ = socket.close(None);
                    let _ = socket.flush();
                    closing = true;
                }
            }
        }
        if closing {
            return true;
        }
        let _ = socket.flush();

        // 协议级自动心跳：按配置周期发 Ping；超时收不到任何帧判定为死链，
        // 触发 `事件=断开连接` 后退出读循环（自动重连由外层按原策略处理）。
        let now = now_ms();
        let (hb_ms, timeout_ms) = {
            let c = cfg.lock().unwrap();
            (c.proto_hb_ms, c.proto_hb_timeout_ms)
        };
        if hb_ms == 0 || timeout_ms == 0 {
            next_ping = None;
            last_seen = now;
        } else {
            let due = *next_ping.get_or_insert(now + hb_ms);
            if now >= due {
                if let Err(e) = socket.send(tungstenite::Message::Ping(Vec::new())) {
                    if !is_read_timeout(&e) {
                        run.private("断开连接");
                        return false;
                    }
                }
                let _ = socket.flush();
                next_ping = Some(now + hb_ms);
            }
            if now.saturating_sub(last_seen) > timeout_ms {
                let _ = socket.close(None);
                let _ = socket.flush();
                run.private("断开连接");
                return false;
            }
        }

        match socket.read() {
            Ok(m) => {
                last_seen = now_ms();
                if m.is_close() {
                    let detail = match &m {
                        tungstenite::Message::Close(Some(cf)) => {
                            format!("关闭码 {}：{}", u16::from(cf.code), cf.reason)
                        }
                        _ => String::new(),
                    };
                    run.private_text("断开连接", &detail);
                    return false;
                }
                if m.is_ping() || m.is_pong() {
                    continue;
                }
                let (text, typ, raw) = match &m {
                    tungstenite::Message::Binary(b) => (
                        String::from_utf8_lossy(b).to_string(),
                        "二进制消息",
                        Some(&b[..]),
                    ),
                    _ => (
                        m.to_text().map(|c| c.to_string()).unwrap_or_default(),
                        "文本消息",
                        None,
                    ),
                };
                inbox.push(text.clone());
                let out = run.message(&text, typ, raw);
                if !out.is_empty() {
                    let _ = socket.send(tungstenite::Message::text(out));
                }
            }
            Err(e) if is_read_timeout(&e) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                run.private_text("断开连接", &e.to_string());
                return false;
            }
        }
    }
}

/// 自动重连的后台线程：连接 → 读循环 → 断线退避重连（上限 5 秒），直到用户调用 `$对象.断开连接$`。
#[allow(clippy::too_many_arguments)]
fn ws_client_auto(
    url: String,
    entry: WsClientEntry,
    rx: std::sync::mpsc::Receiver<WsClientCmd>,
    tx: std::sync::mpsc::Sender<WsClientCmd>,
    stop: Arc<AtomicBool>,
    headers: Value,
    inbox: Arc<WsInbox>,
    inject: String,
    cfg: Arc<Mutex<WsClientCfg>>,
    proxy: super::proxy::ProxyMode,
) {
    let _close_guard = WsInboxCloseGuard(inbox.clone());
    let mut retry = 0u32;
    while !stop.load(Ordering::Relaxed) {
        if crate::base::cancel::is_cancelled() {
            return;
        }
        if let Ok((mut socket, _resp)) =
            client_request(&url, Some(&headers)).and_then(|req| ws_dial(req, &proxy))
        {
            let connected_at = std::time::Instant::now();
            set_ws_nonblocking(&socket);
            // 上一轮断线时收件箱被关闭；重连成功后恢复，后续等待继续阻塞。
            inbox.reopen();
            // 每次重连都是新连接：会话入口重新构造一份实例。
            let mut run = WsClientRun::new(entry.clone(), tx.clone(), &inject);
            let out = run.private("连接成功");
            if !out.is_empty() {
                let _ = socket.send(tungstenite::Message::text(out));
            }
            if ws_client_loop(&mut socket, &mut run, &rx, &inbox, &cfg) {
                return;
            }
            // 只有连接稳定存活过（>=5 秒）才清零重试计数；服务端握手后立即断开时
            // 继续按失败累加退避，避免退避永远回到最短间隔形成高频重连死循环。
            if connected_at.elapsed() >= Duration::from_secs(5) {
                retry = 0;
            }
        }
        if stop.load(Ordering::Relaxed) || crate::base::cancel::is_cancelled() {
            return;
        }
        retry = (retry + 1).min(5);
        let backoff = Duration::from_millis(200u64 * (1u64 << retry.min(5)));
        let deadline = std::time::Instant::now() + backoff;
        while std::time::Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// 应用层心跳线程：每 hb_ms 毫秒以 `事件=心跳` 执行会话，输出非空即发往连接；`事件=心跳间隔` 的输出可调整周期。
fn ws_client_heartbeat(
    mut run: WsClientRun,
    tx: std::sync::mpsc::Sender<WsClientCmd>,
    stop: Arc<AtomicBool>,
    hb_ms: u64,
) {
    let mut cur = hb_ms;
    loop {
        let deadline = std::time::Instant::now() + Duration::from_millis(cur);
        while std::time::Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) || crate::base::cancel::is_cancelled() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if stop.load(Ordering::Relaxed) || crate::base::cancel::is_cancelled() {
            return;
        }
        let out = run.private("心跳");
        if !out.is_empty() {
            let _ = tx.send(WsClientCmd::Text(out));
        }
        if let Ok(n) = run.private("心跳间隔").trim().parse::<u64>() {
            if n >= 100 && n != cur {
                cur = n;
            }
        }
    }
}

/// 客户端一条连接的会话执行器：词库模式持有加载后的词库，函数值模式持有回调。
/// 读线程与心跳线程各持一份，避免并发写同一份会话状态。
struct WsClientRun {
    entry: WsClientEntry,
    /// 词库模式：首次回调时加载。
    dic: Option<NebulaDic>,
    /// 函数值模式：注册点编译产物（已注入 `$断开连接$`）。
    func: Option<WsFuncHandler>,
    tx: std::sync::mpsc::Sender<WsClientCmd>,
    /// 词库模式加载时写入实例根的注入变量 JSON。
    inject: String,
    /// 函数值模式每次回调注入调用作用域的变量。
    vars: Vec<(String, Value)>,
}

impl WsClientRun {
    fn new(entry: WsClientEntry, tx: std::sync::mpsc::Sender<WsClientCmd>, inject: &str) -> Self {
        let mut vars = Vec::new();
        if !inject.trim().is_empty() {
            if let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(inject)
            {
                for (k, v) in m {
                    let text = match v {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    vars.push((k, Value::Str(text)));
                }
            }
        }
        let func = match &entry {
            WsClientEntry::Func(h) => {
                let mut data = (*h.dic).detached();
                inject_client_closer(&mut data, &tx);
                Some(WsFuncHandler {
                    dic: Arc::new(data),
                    scope: h.scope.clone(),
                    func: h.func.clone(),
                    scope_root: h.scope_root.clone(),
                })
            }
            WsClientEntry::File(_) => None,
        };
        WsClientRun {
            entry,
            dic: None,
            func,
            tx: tx.clone(),
            inject: inject.to_string(),
            vars,
        }
    }

    /// 连接事件：`事件` 取 `连接成功` / `断开连接` / `心跳` / `心跳间隔`，输出即回帧。
    fn private(&mut self, event: &str) -> String {
        self.private_text(event, "")
    }

    /// 带说明文本的连接事件（如断开连接附带关闭码与原因）。
    fn private_text(&mut self, event: &str, text: &str) -> String {
        match &self.entry {
            WsClientEntry::Func(_) => match self.func.as_ref() {
                Some(h) => call_ws_func_event(h, event, text, "", &self.vars, None),
                None => String::new(),
            },
            WsClientEntry::File(path) => {
                let path = path.clone();
                let tx = self.tx.clone();
                if self.dic.is_none() {
                    self.dic = load_ws_dic(&path, &tx, &self.inject);
                }
                match self.dic.as_mut() {
                    Some(dic) => dic_run_private(dic, event),
                    None => String::new(),
                }
            }
        }
    }

    /// 收到一条消息：实参为消息原文，类型写入 `类型`，二进制原始帧写入 `帧字节`。
    fn message(&mut self, text: &str, typ: &str, raw: Option<&[u8]>) -> String {
        match &self.entry {
            WsClientEntry::Func(_) => match self.func.as_ref() {
                Some(h) => call_ws_func_event(h, "消息", text, typ, &self.vars, raw),
                None => String::new(),
            },
            WsClientEntry::File(path) => {
                let path = path.clone();
                let tx = self.tx.clone();
                if self.dic.is_none() {
                    self.dic = load_ws_dic(&path, &tx, &self.inject);
                }
                match self.dic.as_mut() {
                    Some(dic) => {
                        let p = Val::arc();
                        p.set("类型", Value::Str(typ.to_string()));
                        p.set(
                            "帧字节",
                            Value::Bytes(Arc::new(raw.unwrap_or_default().to_vec())),
                        );
                        call_func_with_p(dic, "消息", &[text.to_string()], p)
                    }
                    None => String::new(),
                }
            }
        }
    }
}

/// 调用函数值会话：以注册点作用域为种子，注入 `事件` / `类型` / `设置变量` 后执行，返回输出文本。
fn call_ws_func_event(
    h: &WsFuncHandler,
    event: &str,
    text: &str,
    typ: &str,
    vars: &[(String, Value)],
    raw: Option<&[u8]>,
) -> String {
    // WS 线程没有正在执行的词库调用，需自行计入调用层级，避免递归无上限。
    let _depth = match crate::runtime::exec::interp::enter_call_depth() {
        Ok(guard) => guard,
        Err(limit) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "websocket",
                &format!("WS 函数回调调用层级超限：{limit}"),
                &[],
            );
            return String::new();
        }
    };
    let (locals, anchor) = h.scope.scope.snapshot_locals_and_anchor();
    let scope = Val::arc();
    scope.reset(locals);
    scope.set_parent(Some(anchor));
    for (k, v) in vars {
        scope.set(k, v.clone());
    }
    scope.set("事件", Value::Str(event.to_string()));
    scope.set("类型", Value::Str(typ.to_string()));
    scope.set(
        "帧字节",
        Value::Bytes(Arc::new(raw.unwrap_or_default().to_vec())),
    );
    let scope = crate::runtime::core::value::DicVal { scope };
    match crate::runtime::exec::interp::call_func_value(&h.dic, &scope, &h.func, vec![Value::Str(text.to_string())])
    {
        Ok(v) => crate::runtime::core::value::convert::any_to_string(&v),
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "websocket",
                &format!("WS 函数回调出错：{e}"),
                &[],
            );
            String::new()
        }
    }
}

/// 把 `$断开连接$` 注入函数值会话（客户端没有连接对象，只有引擎内部名）。
fn inject_client_closer(
    dic: &mut crate::runtime::core::model::BuildValue,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
) {
    let tx = tx.clone();
    dic.my_func.insert(
        "断开连接".to_string(),
        Arc::new(move |_d: &mut DicInputs| {
            let _ = tx.send(WsClientCmd::Close);
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );
}

/// 加载 WS 会话词库：注入 断开连接 原生函数，并把「注入变量 JSON」写入实例根 （每次回调前 %名% 直接可用；同一份会话词库可服务多条连接）。
fn load_ws_dic(
    path: &str,
    tx: &std::sync::mpsc::Sender<WsClientCmd>,
    inject: &str,
) -> Option<NebulaDic> {
    if crate::runtime::dict::compiled::bytecode_only() {
        return None;
    }
    let content = crate::runtime::dict::imports::read_app_text(path)?;
    let mut dic = NebulaDic::from_text(path, &content);
    if !inject.trim().is_empty() {
        if let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(inject)
        {
            for (k, v) in m {
                let text = match v {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                dic.val.root().set(&k, Value::Str(text));
            }
        }
    }
    {
        let bv = dic.build_mut();
        // 客户端会话词库没有 ws 对象，关闭连接用引擎内部名 `$断开连接$`。
        inject_client_closer(bv, tx);
    }
    Some(dic)
}
