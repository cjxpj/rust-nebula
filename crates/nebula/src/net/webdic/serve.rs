use super::*;

/// 处理一个网页词库请求；返回 None 表示不归本管线处理（交给静态资源回退）。
pub fn serve_with_router(
    router_dic: Option<&str>,
    router_compiled: Option<&[u8]>,
    url_path: &str,
    req: &HttpRequest,
) -> Option<HttpResponse> {
    let mut dic = match router_compiled.filter(|b| !b.is_empty()) {
        Some(bytes) => crate::runtime::dict::imports::unmarshal_build_value(bytes)
            .ok()
            .map(|bv| NebulaDic::from_build_value("服务器", bv)),
        None => match router_dic {
            Some(router) if !router.trim().is_empty() => {
                let raw = Path::new(router);
                let path = if raw.is_file() {
                    raw.to_path_buf()
                } else {
                    crate::base::paths::resolve_app_path(router)
                };
                if path.is_file() {
                    NebulaDic::from_file(&path.to_string_lossy()).ok()
                } else {
                    None
                }
            }
            _ => None,
        },
    };

    if let Some(dic) = dic.as_mut() {
        crate::init();
        let ctx = Arc::new(WebCtx::build(req, &public_root()));
        let secure = crate::net::http::request_is_secure();
        crate::net::http::set_request_info(crate::net::http::ServerRequestInfo {
            url_path: req.path.clone(),
            method: req.method.clone(),
            query: req.query.clone(),
            remote_addr: req.remote_addr.clone(),
        });
        crate::net::http::set_request_secure(secure);
        crate::net::http::set_request_headers(&req.headers);
        dic.val.scope = ctx.g.clone();
        {
            let bv = dic.build_mut();
            bv.my_func = ctx.funcs.clone();
        }
        let out = with_web_ctx(ctx.clone(), || dic_run(dic, url_path));
        return Some(ctx.to_response(out, false));
    }
    serve_web_dic(url_path, req)
}

/// 以注入的路由函数处理请求：函数接收请求路径作为第一个参数，返回值即响应体；
/// 请求上下文（`%网站根目录%`、`$get$` / `$post$` / `$设置头部$` 等）与路由词库一致。
pub fn serve_with_route_func(
    handler: &crate::net::http::RouteHandler,
    url_path: &str,
    req: &HttpRequest,
) -> HttpResponse {
    crate::init();
    let ctx = Arc::new(WebCtx::build(req, &public_root()));
    // 把注册时的局部变量并入本次请求上下文（请求自带同名变量优先）；
    // 库作用域 / 实例级变量不压平，挂到父帧后实时读写。
    let (locals, anchor) = handler.scope.scope.snapshot_locals_and_anchor();
    for (k, v) in locals {
        if ctx.g.get_raw(&k).is_none() {
            ctx.g.set_raw(&k, v);
        }
    }
    ctx.g.set_parent(Some(anchor));
    crate::builtins::server::inject_request_vars(&ctx.g, req);
    let mut dic = (*handler.dic).detached();
    dic.my_func = ctx.funcs.clone();
    let dic = Arc::new(dic);
    let scope = crate::runtime::core::value::DicVal {
        scope: ctx.g.clone(),
    };
    // HTTP 线程没有正在执行的词库调用，需自行计入调用层级，避免递归无上限。
    let _depth = match crate::runtime::exec::interp::enter_call_depth() {
        Ok(guard) => guard,
        Err(limit) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "webdic",
                &format!("路由函数调用层级超限：{limit}"),
                &[],
            );
            let mut resp = HttpResponse::text("服务器内部错误");
            resp.status = 500;
            return resp;
        }
    };
    let out = with_web_ctx(ctx.clone(), || {
        crate::runtime::exec::interp::call_func_value(
            &dic,
            &scope,
            &handler.func,
            vec![Value::Str(url_path.to_string())],
        )
    });
    let body = match out {
        Ok(v) => any_to_string(&v),
        Err(e) => {
            // 详细错误只写日志，响应体不泄露内部实现细节。
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "webdic",
                &format!("路由函数执行失败：{e}"),
                &[],
            );
            let mut resp = HttpResponse::text("服务器内部错误");
            resp.status = 500;
            return resp;
        }
    };
    ctx.to_response(body, false)
}

/// 以请求上下文执行一个 .n 词库文件（触发词默认 main，即执行 `[f]main`）。
pub fn dic_run_file(path: &str, trigger: &str) -> crate::base::error::Result<String> {
    crate::init();
    let mut dic = NebulaDic::from_file(path)?;
    let trigger = if trigger.trim().is_empty() {
        crate::runtime::core::model::MAIN_TRIGGER
    } else {
        trigger
    };
    match current_web_ctx() {
        Some(ctx) => {
            dic.val.scope = ctx.g.clone();
            {
                let bv = dic.build_mut();
                bv.my_func = ctx.funcs.clone();
            }
            Ok(with_web_ctx(ctx, || dic_run(&dic, trigger)))
        }
        None => {
            let ctx = Arc::new(WebCtx::from_thread());
            dic.val.scope = ctx.g.clone();
            {
                let bv = dic.build_mut();
                bv.my_func = ctx.funcs.clone();
            }
            Ok(with_web_ctx(ctx, || dic_run(&dic, trigger)))
        }
    }
}

/// 以请求上下文执行一个网页词库文件。
pub fn run_web_file(path: &str) -> crate::base::error::Result<WebOutput> {
    crate::init();
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let ctx = current_web_ctx().unwrap_or_else(|| Arc::new(WebCtx::from_thread()));
    let block = block_dic(ctx.funcs.clone());
    let out = with_web_ctx(ctx.clone(), || run_web_dic(&text, &block, &ctx.g));
    Ok(WebOutput {
        status: ctx.response_status(),
        content_type: pick_content_type(&ctx.merged_headers(), true, &out),
        body: out.into_bytes(),
    })
}

/// 以本地请求上下文渲染一个 .wn 网页词库。
pub fn render_local(
    path: &str,
    vars: &[(String, String)],
) -> std::result::Result<WebOutput, String> {
    crate::init();
    let bytes = std::fs::read(path).map_err(|e| format!("读取网页词库失败 {}：{}", path, e))?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    render_local_text(path, &text, vars)
}

/// 以本地请求上下文渲染内存里的网页词库文本（面板临时网页词库不落盘）。
pub fn render_local_text(
    _path: &str,
    text: &str,
    vars: &[(String, String)],
) -> std::result::Result<WebOutput, String> {
    crate::init();
    let ctx = Arc::new(WebCtx::from_thread());
    for (k, v) in vars {
        ctx.g.set(k, Value::Str(v.clone()));
    }
    let block = block_dic(ctx.funcs.clone());
    let out = with_web_ctx(ctx.clone(), || run_web_dic(text, &block, &ctx.g));
    Ok(WebOutput {
        status: ctx.response_status(),
        content_type: pick_content_type(&ctx.merged_headers(), true, &out),
        body: out.into_bytes(),
    })
}

#[derive(Debug, Clone)]
pub struct WebOutput {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

pub struct CloudOutput {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// 执行一次由宿主下发的网页词库公开访问。
pub fn serve_content(
    path: &str,
    ext: &str,
    content: &str,
    web_root: &str,
    trigger: &str,
    req: &HttpRequest,
) -> Result<CloudOutput> {
    crate::init();
    let root = if web_root.trim().is_empty() {
        "."
    } else {
        web_root
    };
    let ctx = Arc::new(WebCtx::build(req, root));
    let secure = crate::net::http::request_is_secure();
    crate::net::http::set_request_info(crate::net::http::ServerRequestInfo {
        url_path: req.path.clone(),
        method: req.method.clone(),
        query: req.query.clone(),
        remote_addr: req.remote_addr.clone(),
    });
    crate::net::http::set_request_secure(secure);
    crate::net::http::set_request_headers(&req.headers);

    let out = if ext == ".wn" {
        let block = block_dic(ctx.funcs.clone());
        with_web_ctx(ctx.clone(), || run_web_dic(content, &block, &ctx.g))
    } else {
        let mut dic = NebulaDic::from_text(path, content);
        dic.val.scope = ctx.g.clone();
        {
            let bv = dic.build_mut();
            bv.my_func = ctx.funcs.clone();
        }
        let trig = if trigger.trim().is_empty() {
            crate::runtime::core::model::MAIN_TRIGGER
        } else {
            trigger
        };
        with_web_ctx(ctx.clone(), || dic_run(&dic, trig))
    };

    let mut headers = ctx.merged_headers();
    // Cookie 由 `$设置cookie` 记入响应头缓冲，这里统一转成 Set-Cookie。
    for line in crate::net::http::take_response_cookies() {
        headers.push(("Set-Cookie".to_string(), line));
    }

    Ok(CloudOutput {
        status: ctx.response_status(),
        headers,
        body: out,
    })
}

/// 默认分发规则（多文件路由模式）： - /、目录 → index.wn - .wn → 网页词库渲染（HTML） - .n → API 词库，以 main（`[f]main`）为触发词执行 - .md → Markdown 转 HTML
pub fn serve_web_dic(url_path: &str, req: &HttpRequest) -> Option<HttpResponse> {
    crate::init();

    let public_root = public_root();

    let mut rel = url_path
        .split('?')
        .next()
        .unwrap_or("")
        .trim_start_matches('/')
        .to_string();
    if rel.is_empty() || rel.ends_with('/') {
        rel.push_str("index.wn");
    }
    if rel.contains("..") {
        return None;
    }

    let target = join_path(&public_root, &rel);
    if Path::new(&target).is_file() {
        match ext_lower(&rel).as_str() {
            "wn" => return Some(dispatch_result(render_web_file(&target, &public_root, req))),
            "n" => return Some(dispatch_result(render_api_file(&target, &public_root, req))),
            "md" => return render_md_file(&target, &public_root, req),
            _ => return None,
        }
    }

    let not_found = join_path(&public_root, "404.wn");
    if Path::new(&not_found).is_file() {
        if let Ok(mut resp) = render_web_file(&not_found, &public_root, req) {
            resp.status = 404;
            return Some(resp);
        }
    }
    None
}

pub(super) fn dispatch_result(r: Result<HttpResponse>) -> HttpResponse {
    match r {
        Ok(resp) => resp,
        Err(e) => {
            // 详细错误只写日志，响应体不泄露安装路径与内部实现细节。
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "webdic",
                &format!("网页词库执行失败：{e}"),
                &[],
            );
            HttpResponse {
                status: 500,
                content_type: "text/plain; charset=utf-8".to_string(),
                body: "服务器内部错误".as_bytes().to_vec(),
            }
        }
    }
}

/// 站点根目录（网站根目录）：运行时应用目录下的 public/（由 `pkg/初始化` 在启动编排结束后加载）。
pub(super) fn public_root() -> String {
    crate::net::http::public_root().to_string_lossy().to_string()
}

pub(super) fn join_path(base: &str, rel: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches(['/', '\\']),
        rel.trim_start_matches(['/', '\\'])
    )
}

pub(super) fn ext_lower(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    match name.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => String::new(),
    }
}
