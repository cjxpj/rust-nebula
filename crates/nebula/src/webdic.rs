use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use regex::Regex;

use crate::error::Result;
use crate::http_types::{HttpRequest, HttpResponse};
use crate::inputs::DicInputs;
use crate::interp::dic_run_line_boundary;
use crate::model::{BuildValue, ExecCtx, NasFunc, SingleValue, SysState};
use crate::runner::{dic_run, NebulaDic};
use crate::util::{any_to_string, base64_encode, is_json, json_to_value, value_to_json};
use crate::value::{DicVal, Val, Value};

/// 处理一个网页词库请求；返回 None 表示不归本管线处理（交给静态资源回退）。
pub fn serve_with_router(
    router_dic: Option<&str>,
    router_compiled: Option<&[u8]>,
    url_path: &str,
    req: &HttpRequest,
) -> Option<HttpResponse> {
    let mut dic = match router_compiled.filter(|b| !b.is_empty()) {
        Some(bytes) => crate::imports::unmarshal_build_value(bytes)
            .ok()
            .map(|bv| NebulaDic::from_build_value("服务器", bv)),
        None => match router_dic {
            Some(router) if !router.trim().is_empty() => {
                let raw = Path::new(router);
                let path = if raw.is_file() {
                    raw.to_path_buf()
                } else {
                    crate::layout::resolve_app_path(router)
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
        let secure = crate::httpd::request_is_secure();
        crate::httpd::set_request_info(crate::httpd::ServerRequestInfo {
            url_path: req.path.clone(),
            method: req.method.clone(),
            query: req.query.clone(),
            remote_addr: req.remote_addr.clone(),
        });
        crate::httpd::set_request_secure(secure);
        crate::httpd::set_request_headers(&req.headers);
        dic.val.scope = ctx.g.clone();
        {
            let bv = dic.build_mut();
            bv.my_func = ctx.funcs.clone();
        }
        let out = with_web_ctx(ctx.clone(), || dic_run(dic, url_path));
        return Some(ctx.into_response(out, false));
    }
    serve_web_dic(url_path, req)
}

/// 以注入的路由函数处理请求：函数接收请求路径作为第一个参数，返回值即响应体；
/// 请求上下文（`%网站根目录%`、`$get$` / `$post$` / `$设置头部$` 等）与路由词库一致。
pub fn serve_with_route_func(
    handler: &crate::httpd::RouteHandler,
    url_path: &str,
    req: &HttpRequest,
) -> HttpResponse {
    crate::init();
    let ctx = Arc::new(WebCtx::build(req, &public_root()));
    // 把注册时词库的全局变量并入本次请求上下文；请求自带的同名变量优先。
    for (k, v) in handler.scope.scope.get_all_chain() {
        if ctx.g.get_raw(&k).is_none() {
            ctx.g.set_raw(&k, v);
        }
    }
    crate::funcs::server::inject_request_vars(&ctx.g, req);
    let mut dic = (*handler.dic).detached();
    dic.my_func = ctx.funcs.clone();
    let dic = Arc::new(dic);
    let scope = crate::value::DicVal {
        scope: ctx.g.clone(),
    };
    // HTTP 线程没有正在执行的词库调用，需自行计入调用层级，避免递归无上限。
    let _depth = match crate::interp::enter_call_depth() {
        Ok(guard) => guard,
        Err(limit) => {
            crate::logger::log(
                crate::logger::Level::Error,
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
        crate::interp::call_func_value(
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
            crate::logger::log(
                crate::logger::Level::Error,
                "webdic",
                &format!("路由函数执行失败：{e}"),
                &[],
            );
            let mut resp = HttpResponse::text("服务器内部错误");
            resp.status = 500;
            return resp;
        }
    };
    ctx.into_response(body, false)
}

/// 以请求上下文执行一个 .n 词库文件（触发词默认 main，即执行 [f]main）。
pub fn dic_run_file(path: &str, trigger: &str) -> crate::error::Result<String> {
    crate::init();
    let mut dic = NebulaDic::from_file(path)?;
    let trigger = if trigger.trim().is_empty() {
        crate::model::MAIN_TRIGGER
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
pub fn run_web_file(path: &str) -> crate::error::Result<WebOutput> {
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
    let secure = crate::httpd::request_is_secure();
    crate::httpd::set_request_info(crate::httpd::ServerRequestInfo {
        url_path: req.path.clone(),
        method: req.method.clone(),
        query: req.query.clone(),
        remote_addr: req.remote_addr.clone(),
    });
    crate::httpd::set_request_secure(secure);
    crate::httpd::set_request_headers(&req.headers);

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
            crate::model::MAIN_TRIGGER
        } else {
            trigger
        };
        with_web_ctx(ctx.clone(), || dic_run(&dic, trig))
    };

    let mut headers = ctx.merged_headers();
    // Cookie 由 `$设置cookie` 记入响应头缓冲，这里统一转成 Set-Cookie。
    for line in crate::httpd::take_response_cookies() {
        headers.push(("Set-Cookie".to_string(), line));
    }

    Ok(CloudOutput {
        status: ctx.response_status(),
        headers,
        body: out,
    })
}

/// 默认分发规则（多文件路由模式）： - /、目录 → index.wn - .wn → 网页词库渲染（HTML） - .n → API 词库，以 main（[f]main）为触发词执行 - .md → Markdown 转 HTML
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

fn dispatch_result(r: Result<HttpResponse>) -> HttpResponse {
    match r {
        Ok(resp) => resp,
        Err(e) => {
            // 详细错误只写日志，响应体不泄露安装路径与内部实现细节。
            crate::logger::log(
                crate::logger::Level::Error,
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
fn public_root() -> String {
    crate::httpd::public_root().to_string_lossy().to_string()
}

fn join_path(base: &str, rel: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches(['/', '\\']),
        rel.trim_start_matches(['/', '\\'])
    )
}

fn ext_lower(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    match name.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => String::new(),
    }
}

/// 以 main（[f]main）为触发词执行被 HTTP 访问的 .n API 词库。
fn render_api_file(path: &str, web_root: &str, req: &HttpRequest) -> Result<HttpResponse> {
    let mut dic = NebulaDic::from_file(path)?;
    let ctx = WebCtx::build(req, web_root);
    dic.val.scope = ctx.g.clone();
    {
        let bv = dic.build_mut();
        bv.my_func = ctx.funcs.clone();
    }
    let out = dic_run(&dic, crate::model::MAIN_TRIGGER);
    Ok(ctx.into_response(out, false))
}

/// .md 转 HTML：对应默认路由处理里 $MD转HTML$ + markdown-body 模板。
fn render_md_file(path: &str, web_root: &str, req: &HttpRequest) -> Option<HttpResponse> {
    if !crate::funcs::has_func("MD转HTML") {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let ctx = WebCtx::build(req, web_root);
    let block = block_dic(ctx.funcs.clone());
    ctx.g.set("md内容源", Value::Str(text));
    let converted = run_block(&block, &ctx.g, &prepare_block("$MD转HTML %md内容源%$")).0;
    let html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"UTF-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<link rel=\"stylesheet\" href=\"https://cdnjs.cloudflare.com/ajax/libs/github-markdown-css/4.0.0/github-markdown.min.css\">\
</head><body><article class=\"markdown-body\">{}</article></body></html>",
        converted
    );
    Some(ctx.into_response(html, true))
}

/// 读取 .wn 文件并渲染。
fn render_web_file(path: &str, web_root: &str, req: &HttpRequest) -> Result<HttpResponse> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let ctx = WebCtx::build(req, web_root);
    let block = block_dic(ctx.funcs.clone());
    let out = run_web_dic(&text, &block, &ctx.g);
    Ok(ctx.into_response(out, true))
}

/// 网页词库渲染主流程： 1. 统一换行符； 2. 先执行 <?n ... ?> 内联块（HTML 解析之前，结果就地插回）； 3. 执行 <script type="nebula"> 脚本块，收集模板数据，并移除这些脚本； 4. 用收集到的数…
fn run_web_dic(text: &str, block_dic: &Arc<BuildValue>, g: &Arc<Val>) -> String {
    let src = normalize_newlines(text);

    let after_inline =
        crate::count::replace_processed_content(&src, "<?n", "?>", &|block: &str| {
            let lines = prepare_block(block);
            run_block(block_dic, g, &lines).0
        });

    let (stripped, scripts) = extract_nebula_scripts(&after_inline);
    let mut data: HashMap<String, Value> = HashMap::new();
    for s in scripts {
        let lines = prepare_block(&s.text);
        let (out, vars) = run_block(block_dic, g, &lines);
        match s.id {
            Some(id) => {
                data.insert(id, Value::Str(out));
            }
            None => {
                for (k, v) in vars {
                    data.insert(k, v);
                }
            }
        }
    }

    render_template(&stripped, &data)
}

/// 单个执行块： 每个块用独立执行帧（隐式赋值落本块），页面级变量挂在 g（实例根），并挂载网页词库内置函数。
fn run_block(
    dic: &Arc<BuildValue>,
    g: &Arc<Val>,
    lines: &[String],
) -> (String, HashMap<String, Value>) {
    let p = Val::arc();
    p.set_call_frame(true);
    // 页面脚本块不是函数：隐式赋值仍按「最近定义处」写页面级变量（如 `响应状态:404`）。
    p.set_assign_parent(Some(g.clone()));
    let ctx = ExecCtx {
        dic: dic.clone(),
        val: DicVal {
            scope: {
                p.set_parent(Some(g.clone()));
                p
            },
        },
        sys: SysState::new(),
        output: SingleValue::arc(),
        trigger: false,
        cur_line: AtomicI64::new(0),
        owner: None,
        caller_p: None,
    };
    let (body, line_nums, _) = crate::syntax::normalize_indent_if(lines, &[], 1);
    let _func_index =
        crate::template::enter_func_index(dic.get_func_index(), dic.clone(), ctx.val.root());
    let out = dic_run_line_boundary(&ctx, &body, &line_nums);
    (out, ctx.val.scope.get_all())
}

/// 构造网页词库执行用的空词库（仅挂载请求级内置函数）。
fn block_dic(funcs: HashMap<String, NasFunc>) -> Arc<BuildValue> {
    let mut bv = BuildValue::new();
    bv.my_func = funcs;
    Arc::new(bv)
}

/// 把换行符统一为 \n。
fn normalize_newlines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// 执行块正文预处理。
fn prepare_block(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = trimmed
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    while lines.first().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.remove(0);
    }
    while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    trim_web_script_indent(lines)
}

/// 去掉脚本块共有的行首缩进（保留相对缩进，供 Nebula2 缩进块使用）， //@关闭缩进 ~ //@启用缩进 之间的缩进原样保留。
fn trim_web_script_indent(lines: Vec<String>) -> Vec<String> {
    let mut suojin = false;
    let mut min_indent = usize::MAX;
    for line in &lines {
        let trimmed = line.trim_start_matches([' ', '\t']);
        match trimmed {
            "//@关闭缩进" => {
                suojin = true;
                continue;
            }
            "//@启用缩进" => {
                suojin = false;
                continue;
            }
            _ => {}
        }
        if suojin || trimmed.is_empty() {
            continue;
        }
        min_indent = min_indent.min(leading_ws_chars(line));
    }
    if min_indent == usize::MAX {
        min_indent = 0;
    }

    let mut out = Vec::with_capacity(lines.len());
    suojin = false;
    for line in lines {
        let trimmed = line.trim_start_matches([' ', '\t']);
        match trimmed {
            "//@关闭缩进" => {
                suojin = true;
                out.push(trimmed.to_string());
                continue;
            }
            "//@启用缩进" => {
                suojin = false;
                out.push(trimmed.to_string());
                continue;
            }
            _ => {}
        }
        if suojin {
            out.push(line);
        } else {
            out.push(dedent_by(line, min_indent));
        }
    }
    out
}

/// 行首空白字符数（空格 / 制表符各计 1）。
fn leading_ws_chars(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

/// 去掉行首最多 n 个空白字符，保留其余相对缩进。
fn dedent_by(line: String, n: usize) -> String {
    let take = leading_ws_chars(&line).min(n);
    line.chars().skip(take).collect()
}

struct ScriptBlock {
    id: Option<String>,
    text: String,
}

/// 抽取 <script type="nebula"> 块：返回「移除这些块后的 HTML」与需要执行的块列表。
fn extract_nebula_scripts(html: &str) -> (String, Vec<ScriptBlock>) {
    let mut stack: Vec<String> = Vec::new();
    let mut remove: Vec<(usize, usize)> = Vec::new();
    let mut exec: Vec<ScriptBlock> = Vec::new();
    let mut i = 0usize;

    while i < html.len() {
        let Some(rel) = html[i..].find('<') else {
            break;
        };
        i += rel;
        if html[i..].starts_with("<!--") {
            i = match html[i..].find("-->") {
                Some(r) => i + r + 3,
                None => html.len(),
            };
            continue;
        }
        if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
            i = match html[i..].find('>') {
                Some(r) => i + r + 1,
                None => html.len(),
            };
            continue;
        }
        let Some(gt) = html[i..].find('>') else { break };
        let tag_end = i + gt + 1;
        let inner = &html[i + 1..i + gt];

        if let Some(rest) = inner.strip_prefix('/') {
            let name = tag_name_of(rest);
            while let Some(top) = stack.pop() {
                if top == name {
                    break;
                }
            }
            i = tag_end;
            continue;
        }

        let name = tag_name_of(inner);
        if name.is_empty() {
            i = tag_end;
            continue;
        }

        if name == "script" {
            let attrs = &inner[name.len()..];
            let is_nebula = attr_value(attrs, "type")
                .map(|t| t.eq_ignore_ascii_case("nebula"))
                .unwrap_or(false);
            let (content, next) = split_raw_text(html, tag_end, "script");
            if is_nebula {
                remove.push((i, next));
                let top_level = stack
                    .iter()
                    .all(|n| n == "html" || n == "head" || n == "body");
                if top_level {
                    exec.push(ScriptBlock {
                        id: attr_value(attrs, "id").filter(|s| !s.is_empty()),
                        text: content,
                    });
                }
            }
            i = next;
            continue;
        }

        let self_closing = inner.trim_end().ends_with('/');
        if !self_closing && !VOID_ELEMENTS.contains(&name.as_str()) {
            stack.push(name.clone());
        }
        if name == "style" || name == "textarea" || name == "title" {
            let (_, next) = split_raw_text(html, tag_end, &name);
            while let Some(top) = stack.pop() {
                if top == name {
                    break;
                }
            }
            i = next;
            continue;
        }
        i = tag_end;
    }

    let mut out = String::with_capacity(html.len());
    let mut last = 0usize;
    for (s, e) in remove {
        if s < last {
            continue;
        }
        out.push_str(&html[last..s]);
        last = e;
    }
    out.push_str(&html[last..]);
    (out, exec)
}

const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 取标签名（小写；遇空白 / / 截断）。
fn tag_name_of(s: &str) -> String {
    let s = s.trim_start();
    let end = s
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(s.len());
    s[..end].to_ascii_lowercase()
}

/// 从 start 起取原始文本元素（script/style/textarea/title）的正文与「</name> 之后」的下标； 没有结束标签时正文取到末尾。
fn split_raw_text(html: &str, start: usize, name: &str) -> (String, usize) {
    let rest = &html[start..];
    let needle = format!("</{}", name);
    match find_ci(rest, &needle) {
        Some(rel) => {
            let content_end = start + rel;
            let after = html[content_end..]
                .find('>')
                .map(|r| content_end + r + 1)
                .unwrap_or(html.len());
            (html[start..content_end].to_string(), after)
        }
        None => (rest.to_string(), html.len()),
    }
}

/// 大小写不敏感查找（ASCII）。
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    for i in 0..=h.len() - n.len() {
        if (0..n.len()).all(|k| h[i + k].to_ascii_lowercase() == n[k].to_ascii_lowercase()) {
            return Some(i);
        }
    }
    None
}

/// 取标签属性值（支持 a="x" / a='x' / a=x，大小写不敏感）。
fn attr_value(attrs: &str, name: &str) -> Option<String> {
    let pattern = format!(
        r#"(?is)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(attrs)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))
        .map(|m| m.as_str().to_string())
}

#[derive(Clone, Copy, PartialEq)]
enum EscCtx {
    Html,
    AttrUnquoted,
    JsStr,
    JsVal,
    Css,
    Url,
}

const URL_ATTRS: &[&str] = &[
    "action",
    "cite",
    "data",
    "formaction",
    "href",
    "manifest",
    "poster",
    "src",
];

const FILTER_FAILSAFE: &str = "ZgotmplZ";

/// 极简模板渲染：把 {{.键}} / {{键}}（含 {{- .键 -}} 裁剪标记）按所在上下文 转义后替换；
/// {键} 单花括号形式（本引擎扩展）与双花括号共用同一上下文 escaper，仅在命中模板数据键时替换。
/// {{raw .键}} 是显式原文输出，使用处必须自行保证内容可信。
fn render_template(html: &str, data: &HashMap<String, Value>) -> String {
    let re_tmpl = Regex::new(r#"\{\{[^}]*\}\}|\{[^\s{}<>&"'=:,;()]+\}"#).unwrap();
    let mut out = String::with_capacity(html.len());
    let mut st = TmplState::default();
    let mut last = 0usize;
    for m in re_tmpl.find_iter(html) {
        st.feed(&html[last..m.start()], &mut out);
        last = m.end();
        let token = m.as_str();
        if let Some(inner) = token.strip_prefix("{{").and_then(|s| s.strip_suffix("}}")) {
            let mut body = inner.trim();
            body = body.trim_matches('-').trim();
            let (raw, body) = match body.strip_prefix("raw") {
                Some(rest)
                    if rest
                        .chars()
                        .next()
                        .map(|c| c.is_whitespace())
                        .unwrap_or(false) =>
                {
                    (true, rest.trim_start())
                }
                _ => (false, body),
            };
            let name = body.strip_prefix('.').unwrap_or(body).trim();
            if name.is_empty() || name.chars().any(|c| c.is_whitespace()) {
                out.push_str(token);
                continue;
            }
            let v = data.get(name);
            if raw {
                out.push_str(&v.map(any_to_string).unwrap_or_default());
            } else {
                out.push_str(&escape_value(st.ctx(), v));
            }
        } else {
            let name = &token[1..token.len() - 1];
            match data.get(name) {
                Some(v) => out.push_str(&escape_value(st.ctx(), Some(v))),
                None => out.push_str(token),
            }
        }
    }
    st.feed(&html[last..], &mut out);
    out
}

/// 按上下文转义一个模板值。
fn escape_value(ctx: EscCtx, v: Option<&Value>) -> String {
    let s = v.map(any_to_string).unwrap_or_default();
    match ctx {
        EscCtx::Html => html_escape(&s),
        EscCtx::AttrUnquoted => attr_escape(&s),
        EscCtx::Url => {
            if is_safe_url(&s) {
                attr_escape(&s)
            } else {
                format!("#{}", FILTER_FAILSAFE)
            }
        }
        EscCtx::JsStr => js_str_escape(&s),
        EscCtx::JsVal => js_value(v),
        EscCtx::Css => css_escape(&s),
    }
}

/// 把值序列化成可安全嵌入 script 的 JSON 字面量。
fn js_value(v: Option<&Value>) -> String {
    let json = match v {
        None | Some(Value::Null) => "null".to_string(),
        Some(v) => serde_json::to_string(&value_to_json(v)).unwrap_or_else(|_| "null".to_string()),
    };
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// URL 过滤：相对 URL 或 http/https/mailto/tel 之外视为不安全。
/// scheme 中的空白与控制字符先剔除再判断，避免 java\tscript: 这类混淆。
fn is_safe_url(s: &str) -> bool {
    let probe = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c.is_control());
    if let Some(i) = probe.find(':') {
        let proto = &probe[..i];
        if !proto.contains('/') {
            let mut norm = String::new();
            for c in proto.chars() {
                if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') {
                    norm.push(c.to_ascii_lowercase());
                } else if !c.is_ascii_whitespace() && !c.is_control() {
                    return false;
                }
            }
            if !matches!(norm.as_str(), "http" | "https" | "mailto" | "tel") {
                return false;
            }
        }
    }
    true
}

/// JS 字符串转义。
fn js_str_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push_str("\\u0000"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{000b}' => out.push_str("\\u000b"),
            '\u{000c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\u0022"),
            '`' => out.push_str("\\u0060"),
            '&' => out.push_str("\\u0026"),
            '\'' => out.push_str("\\u0027"),
            '+' => out.push_str("\\u002b"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\\' => out.push_str("\\\\"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

/// CSS 转义：剔除控制字符，其余用 CSS 反斜杠转义。
fn css_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            continue;
        }
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\3c "),
            '>' => out.push_str("\\3e "),
            '&' => out.push_str("\\26 "),
            ';' => out.push_str("\\3b "),
            '{' => out.push_str("\\7b "),
            '}' => out.push_str("\\7d "),
            '(' => out.push_str("\\28 "),
            ')' => out.push_str("\\29 "),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Default)]
struct TmplState {
    raw: Option<&'static str>,
    js_quote: Option<char>,
    in_tag: bool,
    tag_name: String,
    closing: bool,
    attr_name: String,
    attr_in_value: bool,
    attr_expect_value: bool,
    attr_quote: Option<char>,
}

impl TmplState {
    /// 当前占位所处的转义上下文。
    fn ctx(&self) -> EscCtx {
        if let Some(raw) = self.raw {
            return match raw {
                "script" => {
                    if self.js_quote.is_some() {
                        EscCtx::JsStr
                    } else {
                        EscCtx::JsVal
                    }
                }
                _ => EscCtx::Css,
            };
        }
        if self.in_tag && self.attr_in_value {
            if URL_ATTRS.contains(&self.attr_name.as_str()) {
                return EscCtx::Url;
            }
            if self.attr_quote.is_none() {
                return EscCtx::AttrUnquoted;
            }
        }
        EscCtx::Html
    }

    /// 消化一段模板原文（不含 {{...}} 占位），更新状态并原样写进输出。
    fn feed(&mut self, text: &str, out: &mut String) {
        let cs: Vec<char> = text.chars().collect();
        let mut i = 0usize;
        while i < cs.len() {
            let c = cs[i];

            if let Some(raw) = self.raw {
                if raw == "script" {
                    if let Some(q) = self.js_quote {
                        if c == '\\' {
                            out.push(c);
                            i += 1;
                            if i < cs.len() {
                                out.push(cs[i]);
                                i += 1;
                            }
                            continue;
                        }
                        if c == q {
                            self.js_quote = None;
                        }
                    } else if c == '"' || c == '\'' || c == '`' {
                        self.js_quote = Some(c);
                    } else if c == '<' && starts_ci(&cs[i..], "</script") {
                        self.raw = None;
                    }
                } else if c == '<' && starts_ci(&cs[i..], "</style") {
                    self.raw = None;
                }
                out.push(c);
                i += 1;
                continue;
            }

            if !self.in_tag {
                if c == '<' && !starts_ci(&cs[i..], "<!") {
                    self.in_tag = true;
                    self.closing = starts_ci(&cs[i..], "</");
                    self.tag_name.clear();
                    self.attr_name.clear();
                    self.attr_in_value = false;
                    self.attr_expect_value = false;
                    self.attr_quote = None;
                }
                out.push(c);
                i += 1;
                continue;
            }

            if let Some(q) = self.attr_quote {
                if c == q {
                    self.attr_quote = None;
                    self.attr_expect_value = false;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if c == '>' {
                self.in_tag = false;
                let end = self.closing;
                let name = self.tag_name.clone();
                self.closing = false;
                self.attr_expect_value = false;
                self.attr_quote = None;
                if !end && (name == "script" || name == "style") {
                    self.raw = Some(if name == "script" { "script" } else { "style" });
                    self.js_quote = None;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if c.is_whitespace() {
                if !(self.attr_expect_value && self.attr_quote.is_none()) {
                    self.attr_in_value = false;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if self.closing {
                out.push(c);
                i += 1;
                continue;
            }
            if self.tag_name.is_empty() && !self.attr_in_value {
                if c == '/' {
                    out.push(c);
                    i += 1;
                    continue;
                }
                let start = i;
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '=' && cs[i] != '>' {
                    i += 1;
                }
                self.tag_name = cs[start..i].iter().collect::<String>().to_ascii_lowercase();
                out.extend(&cs[start..i]);
                continue;
            }
            if c == '=' {
                self.attr_in_value = true;
                self.attr_expect_value = true;
                out.push(c);
                i += 1;
                continue;
            }
            if self.attr_in_value && (c == '"' || c == '\'') {
                self.attr_quote = Some(c);
                self.attr_expect_value = false;
                out.push(c);
                i += 1;
                continue;
            }
            let start = i;
            if self.attr_in_value {
                self.attr_expect_value = false;
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '>' {
                    i += 1;
                }
            } else {
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '=' && cs[i] != '>' {
                    i += 1;
                }
                self.attr_name = cs[start..i].iter().collect::<String>().to_ascii_lowercase();
                self.attr_in_value = true;
                self.attr_expect_value = false;
            }
            out.extend(&cs[start..i]);
        }
    }
}

/// 判断 chars 是否以 pat 开头（ASCII 大小写不敏感）。
fn starts_ci(chars: &[char], pat: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    if chars.len() < p.len() {
        return false;
    }
    chars[..p.len()]
        .iter()
        .zip(p.iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// 属性值转义：HTML 特殊字符之外，把空白、等号、反引号和控件字符编码成实体，
/// 使值即使落在无引号属性里也不会提前结束属性或引入新属性。
fn attr_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            ' ' => out.push_str("&#32;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\u{000c}' => out.push_str("&#12;"),
            '=' => out.push_str("&#61;"),
            '\u{0060}' => out.push_str("&#96;"),
            c if c.is_control() => out.push_str(&format!("&#{};", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

/// HTML 转义。
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

thread_local! {
    static WEB_CTX: RefCell<Option<Arc<WebCtx>>> = const { RefCell::new(None) };
}

/// 读取当前线程的请求上下文。
fn current_web_ctx() -> Option<Arc<WebCtx>> {
    WEB_CTX.with(|c| c.borrow().clone())
}

/// 在给定请求上下文内执行 f，返回后恢复上层上下文。
fn with_web_ctx<T>(ctx: Arc<WebCtx>, f: impl FnOnce() -> T) -> T {
    let prev = WEB_CTX.with(|c| c.borrow_mut().replace(ctx));
    let ret = f();
    WEB_CTX.with(|c| *c.borrow_mut() = prev);
    ret
}

struct WebCtx {
    g: Arc<Val>,
    funcs: HashMap<String, NasFunc>,
    headers: Arc<Mutex<Vec<(String, String)>>>,
}

impl WebCtx {
    /// 解析请求并构建全局上下文。
    fn build(req: &HttpRequest, web_root: &str) -> WebCtx {
        let (post, post_info, file_info, files) = parse_request_post(req);

        let g = Val::arc();
        g.set("响应状态", Value::Str("200".to_string()));
        g.set("输出头部", Value::Str("{}".to_string()));
        g.set("网站根目录", Value::Str(web_root.to_string()));

        let mut info = IndexMap::new();
        info.insert("path".to_string(), Value::Str(req.path.clone()));
        info.insert("type".to_string(), Value::Str(req.method.clone()));
        let mut q = IndexMap::new();
        for (k, v) in &req.query {
            q.insert(k.clone(), Value::Str(v.clone()));
        }
        let query_view = Value::map(q);
        // 便捷变量：%get.a% 读查询参数，%post.a% 读请求体字段。
        g.set_raw("get", query_view.clone());
        info.insert("queryParams".to_string(), query_view);
        let mut h = IndexMap::new();
        for (k, v) in &req.headers {
            h.insert(k.clone(), Value::Str(v.clone()));
        }
        info.insert("headers".to_string(), Value::map(h));
        info.insert("ip".to_string(), Value::Str(req.remote_addr.clone()));
        // 访问者 IP 两种大小写都提供：网页/API 词库文档用 ip，WS 访问数据用 IP，避免两套写法互不兼容。
        info.insert("IP".to_string(), Value::Str(req.remote_addr.clone()));
        info.insert(
            "host".to_string(),
            Value::Str(header_lookup(&req.headers, "host").unwrap_or_default()),
        );
        let post_view = match &post_info {
            Value::Map(_) => post_info.clone(),
            // 原始正文没有字段结构，%post.a% 按空对象处理，与 $post$ 一致。
            _ => Value::map_empty(),
        };
        g.set_raw("post", post_view);
        info.insert("post".to_string(), post_info);
        info.insert("postFile".to_string(), file_info);
        info.insert(
            "body".to_string(),
            Value::Str(String::from_utf8_lossy(&req.body).to_string()),
        );
        let info_v = Value::map(info.clone());
        g.set_raw("_请求数据_", info_v);
        let mut access = info;
        access.shift_remove("body");
        g.set(
            "访问数据",
            Value::Str(
                serde_json::to_string(&value_to_json(&Value::map(access)))
                    .unwrap_or_else(|_| "{}".to_string()),
            ),
        );

        let headers = Arc::new(Mutex::new(Vec::new()));
        let funcs = make_web_funcs(headers.clone(), req.query.clone(), post, files);
        WebCtx { g, funcs, headers }
    }

    /// 依据线程局部的请求信息构建一个轻量上下文（无请求头与请求体）。
    fn from_thread() -> WebCtx {
        let info = crate::httpd::request_info().unwrap_or_default();
        let req = HttpRequest {
            method: info.method,
            path: info.url_path,
            params: HashMap::new(),
            query: info.query,
            headers: HashMap::new(),
            body: Vec::new(),
            remote_addr: info.remote_addr,
        };
        WebCtx::build(&req, "public")
    }

    /// 当前响应状态（页面级变量 响应状态，缺省 200）。
    fn response_status(&self) -> u16 {
        match self.g.get_raw("响应状态") {
            Some(Value::Str(s)) => s.trim().parse::<u16>().unwrap_or(200),
            Some(Value::Int(n)) => n as u16,
            _ => 200,
        }
    }

    /// 已记录的响应头（$设置头部$）与页面级变量 输出头部 合并结果。
    fn merged_headers(&self) -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = self.headers.lock().unwrap().clone();
        if let Some(v) = self.g.get_raw("输出头部") {
            let json = match v {
                Value::Str(s) if s != "{}" => serde_json::from_str::<serde_json::Value>(&s).ok(),
                Value::Map(_) => Some(value_to_json(&v)),
                _ => None,
            };
            if let Some(serde_json::Value::Object(o)) = json {
                for (k, val) in o {
                    all.push((k, any_to_string(&json_to_value(&val))));
                }
            }
        }
        all
    }

    /// 按网页词库规范合成响应。
    fn into_response(&self, body: String, is_web: bool) -> HttpResponse {
        let all = self.merged_headers();
        for (k, v) in &all {
            crate::httpd::set_response_header(k, v);
        }
        HttpResponse {
            status: self.response_status(),
            content_type: pick_content_type(&all, is_web, &body),
            body: body.into_bytes(),
        }
    }
}

/// 从响应头中取 Content-Type；未设置时按 is_web / 正文推断。
fn pick_content_type(all: &[(String, String)], is_web: bool, body: &str) -> String {
    all.iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| {
            if is_web {
                "text/html; charset=utf-8".to_string()
            } else if is_json(body) {
                "application/json; charset=utf-8".to_string()
            } else {
                "text/plain; charset=utf-8".to_string()
            }
        })
}

/// 上传文件内容的来源：缓冲模式在内存，流式模式在临时文件。
#[derive(Clone)]
enum UploadData {
    Memory(Vec<u8>),
    File(PathBuf),
}

impl UploadData {
    fn read(&self) -> Vec<u8> {
        match self {
            UploadData::Memory(bytes) => bytes.clone(),
            UploadData::File(path) => std::fs::read(path).unwrap_or_default(),
        }
    }
}

type UploadFiles = HashMap<String, Vec<(String, UploadData)>>;

/// 构造请求级内置函数：设置头部 / get / post / 获取上传字节。
fn make_web_funcs(
    headers: Arc<Mutex<Vec<(String, String)>>>,
    query: HashMap<String, String>,
    post: PostData,
    files: UploadFiles,
) -> HashMap<String, NasFunc> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    {
        let h = headers;
        m.insert(
            "设置头部".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
                let key = d.string(1);
                let val = d.string(2);
                if key.is_empty() {
                    return Ok(Value::Str("参数错误1".to_string()));
                }
                // 同步登记到请求级响应头：流式输出（$输出片段$）在词库执行中途就要写响应头，
                // 不能等到 into_response 才生效。
                crate::httpd::set_response_header(&key, &val);
                h.lock().unwrap().push((key, val));
                Ok(Value::Str(String::new()))
            }),
        );
    }

    {
        let q = query;
        m.insert(
            "get".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
                // `$get$` 取全部查询参数；`$get 键$` 取单个；`$get 键 默认值$` 带缺省值。
                if d.len() == 0 {
                    return Ok(Value::Str(query_all_json(&q)));
                }
                let key = d.string(1);
                if !key.is_empty() {
                    if let Some(v) = q.get(&key) {
                        if !v.is_empty() {
                            return Ok(Value::Str(v.clone()));
                        }
                    }
                }
                if d.len() >= 2 {
                    return Ok(Value::Str(d.string(2)));
                }
                Ok(Value::Str(String::new()))
            }),
        );
    }

    {
        let p = post;
        m.insert(
            "post".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
                // `$post$` 取全部表单 / JSON 字段；其余与 `$get$` 一致。
                if d.len() == 0 {
                    return Ok(Value::Str(post_all_json(&p)));
                }
                let key = d.string(1);
                if let Some(v) = post_value(&p, &key) {
                    return Ok(Value::Str(v));
                }
                if d.len() >= 2 {
                    return Ok(Value::Str(d.string(2)));
                }
                Ok(Value::Str(String::new()))
            }),
        );
    }

    let files = Arc::new(files);
    {
        let f = files.clone();
        m.insert(
            "获取上传字节".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
                let field = d.string(1);
                let idx = if d.len() >= 2 {
                    d.int(2).max(0) as usize
                } else {
                    0
                };
                let bytes = f
                    .get(&field)
                    .and_then(|list| list.get(idx))
                    .map(|(_, data)| data.read())
                    .unwrap_or_default();
                Ok(Value::Bytes(Arc::new(bytes)))
            }),
        );
    }

    {
        let f = files;
        m.insert(
            "获取上传文件".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
                // `$获取上传文件 字段名 [序号]$`：返回文件信息对象，
                // 用 %文件.文件名% / %文件.大小% / %文件.路径% / %文件.数据% 读取；
                // 数据保留原始字节，可直接交给 $写文件$；没有对应文件时返回空对象。
                let field = d.string(1);
                let idx = if d.len() >= 2 {
                    d.int(2).max(0) as usize
                } else {
                    0
                };
                let picked = f.get(&field).and_then(|list| list.get(idx)).cloned();
                let mut m: IndexMap<String, Value> = IndexMap::new();
                if let Some((filename, data)) = picked {
                    let path = match &data {
                        UploadData::File(p) => p.to_string_lossy().into_owned(),
                        UploadData::Memory(_) => String::new(),
                    };
                    let bytes = data.read();
                    m.insert("字段".to_string(), Value::Str(field));
                    m.insert("文件名".to_string(), Value::Str(filename));
                    m.insert("大小".to_string(), Value::Int(bytes.len() as i64));
                    m.insert("路径".to_string(), Value::Str(path));
                    m.insert("数据".to_string(), Value::Bytes(Arc::new(bytes)));
                }
                Ok(Value::map(m))
            }),
        );
    }

    m
}

fn post_value(post: &PostData, key: &str) -> Option<String> {
    match post {
        PostData::Form(m) => m.get(key).cloned().filter(|s| !s.is_empty()),
        PostData::Json(Value::Map(m)) => m.get(key).map(any_to_string),
        _ => None,
    }
}

/// 全部查询参数：按键排序的 JSON 对象。
fn query_all_json(q: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = q.keys().collect();
    keys.sort();
    let mut obj = serde_json::Map::new();
    for k in keys {
        if let Some(v) = q.get(k) {
            obj.insert(k.clone(), serde_json::Value::String(v.clone()));
        }
    }
    serde_json::to_string(&serde_json::Value::Object(obj)).unwrap_or_else(|_| "{}".to_string())
}

/// 全部 POST 字段：表单按键排序；JSON 体原样输出对象。
fn post_all_json(post: &PostData) -> String {
    match post {
        PostData::Form(m) => query_all_json(m),
        PostData::Json(v) => {
            serde_json::to_string(&value_to_json(v)).unwrap_or_else(|_| "{}".to_string())
        }
        _ => "{}".to_string(),
    }
}

#[derive(Clone)]
enum PostData {
    None,
    Form(HashMap<String, String>),
    Json(Value),
    Raw,
}

/// 解析请求体，返回 (POST 数据, post 值, postFile 值, 上传文件原始字节)。
fn parse_request_post(req: &HttpRequest) -> (PostData, Value, Value, UploadFiles) {
    // 流式 multipart：正文不在 req.body 中，字段与文件由 multipart 上下文提供。
    if let Some((fields, files, file_info)) = crate::multipart::with_current(streamed_post) {
        let post_info = fields_to_value(&fields);
        return (PostData::Form(fields), post_info, file_info, files);
    }
    let body = &req.body;
    if body.is_empty() {
        return (
            PostData::None,
            Value::map_empty(),
            Value::map_empty(),
            HashMap::new(),
        );
    }
    let raw_content_type = header_lookup(&req.headers, "content-type").unwrap_or_default();
    let content_type = raw_content_type.to_lowercase();

    if let Ok(j) = serde_json::from_slice::<serde_json::Value>(body) {
        if j.is_object() {
            let v = json_to_value(&j);
            return (
                PostData::Json(v.clone()),
                v,
                Value::map_empty(),
                HashMap::new(),
            );
        }
    }

    if content_type.contains("multipart/form-data") {
        let boundary = multipart_boundary(&raw_content_type);
        let (fields, files) = parse_multipart(&boundary, body);
        let post_info = fields_to_value(&fields);
        let mut fm: IndexMap<String, Value> = IndexMap::new();
        for (name, list) in &files {
            let mut arr: Vec<Value> = Vec::with_capacity(list.len());
            for (fname, data) in list {
                let bytes = data.read();
                let mut o: IndexMap<String, Value> = IndexMap::new();
                o.insert("Name".to_string(), Value::Str(fname.clone()));
                o.insert("Size".to_string(), Value::Int(bytes.len() as i64));
                o.insert("Data".to_string(), Value::Str(base64_encode(&bytes)));
                arr.push(Value::map(o));
            }
            fm.insert(name.clone(), Value::list(arr));
        }
        return (PostData::Form(fields), post_info, Value::map(fm), files);
    }

    if content_type.contains("application/x-www-form-urlencoded") {
        let fields = parse_form(&String::from_utf8_lossy(body));
        let post_info = fields_to_value(&fields);
        return (
            PostData::Form(fields),
            post_info,
            Value::map_empty(),
            HashMap::new(),
        );
    }

    let raw = String::from_utf8_lossy(body).to_string();
    (
        PostData::Raw,
        Value::Str(raw),
        Value::map_empty(),
        HashMap::new(),
    )
}

/// 把流式上传上下文转换为 webdic 的 post/postFile 视图（文件只记录路径，不读内容）。
fn streamed_post(
    uploads: &crate::multipart::Uploads,
) -> (HashMap<String, String>, UploadFiles, Value) {
    let fields = uploads.fields().clone();
    let mut files: UploadFiles = HashMap::new();
    let mut grouped: IndexMap<String, Vec<Value>> = IndexMap::new();
    for f in uploads.files() {
        files
            .entry(f.field.clone())
            .or_default()
            .push((f.filename.clone(), UploadData::File(f.path.clone())));
        let mut o: IndexMap<String, Value> = IndexMap::new();
        o.insert("Name".to_string(), Value::Str(f.filename.clone()));
        o.insert("Size".to_string(), Value::Int(f.size as i64));
        o.insert(
            "Path".to_string(),
            Value::Str(f.path.to_string_lossy().into_owned()),
        );
        grouped
            .entry(f.field.clone())
            .or_default()
            .push(Value::map(o));
    }
    let mut file_info: IndexMap<String, Value> = IndexMap::new();
    for (field, list) in grouped {
        file_info.insert(field, Value::list(list));
    }
    (fields, files, Value::map(file_info))
}

fn fields_to_value(fields: &HashMap<String, String>) -> Value {
    let mut m = IndexMap::new();
    for (k, v) in fields {
        m.insert(k.clone(), Value::Str(v.clone()));
    }
    Value::map(m)
}

fn header_lookup(headers: &HashMap<String, String>, name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn multipart_boundary(content_type: &str) -> String {
    content_type
        .split("boundary=")
        .nth(1)
        .map(|s| {
            s.trim()
                .split(';')
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .to_string()
        })
        .unwrap_or_default()
}

/// 按原始字节解析 multipart 表单（二进制安全）：返回文本字段与按字段名分组的文件列表。
fn parse_multipart(boundary: &str, body: &[u8]) -> (HashMap<String, String>, UploadFiles) {
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut files: UploadFiles = HashMap::new();
    if boundary.is_empty() {
        return (fields, files);
    }
    let delim = format!("--{}", boundary).into_bytes();

    let mut starts: Vec<usize> = Vec::new();
    let mut from = 0usize;
    while let Some(p) = find_subslice(&body[from..], &delim) {
        let at = from + p;
        starts.push(at);
        from = at + delim.len();
    }
    if starts.len() < 2 {
        return (fields, files);
    }

    for w in starts.windows(2) {
        let seg = &body[w[0] + delim.len()..w[1]];
        let seg = strip_crlf_suffix(strip_crlf_prefix(seg));
        let Some(hpos) = find_subslice(seg, b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&seg[..hpos]);
        let content = &seg[hpos + 4..];
        let name = part_attr(&head, "name").unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let filename = part_attr(&head, "filename").unwrap_or_default();
        if filename.is_empty() {
            fields.insert(name, String::from_utf8_lossy(content).into_owned());
        } else {
            files
                .entry(name)
                .or_default()
                .push((filename, UploadData::Memory(content.to_vec())));
        }
    }
    (fields, files)
}

fn strip_crlf_prefix(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\r\n".as_slice()).unwrap_or(b)
}

fn strip_crlf_suffix(b: &[u8]) -> &[u8] {
    b.strip_suffix(b"\r\n".as_slice()).unwrap_or(b)
}

/// 子切片定位（字节级）。
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn part_attr(head: &str, name: &str) -> Option<String> {
    let pattern = format!(r#"(?is)\b{}\s*=\s*"([^"]*)""#, regex::escape(name));
    let re = Regex::new(&pattern).ok()?;
    re.captures(head)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// 解析 application/x-www-form-urlencoded 正文字段（键值保留首个）。
fn parse_form(s: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for pair in s.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        m.entry(urldecode(k)).or_insert_with(|| urldecode(v));
    }
    m
}

fn urldecode(s: &str) -> String {
    let s = s.replace('+', " ");
    percent_encoding::percent_decode_str(&s)
        .decode_utf8_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_types::HttpRequest;

    fn post_req(content_type: &str, body: &str) -> HttpRequest {
        let mut headers = HashMap::new();
        if !content_type.is_empty() {
            headers.insert("Content-Type".to_string(), content_type.to_string());
        }
        HttpRequest {
            method: "POST".to_string(),
            path: "/x.wn".to_string(),
            params: HashMap::new(),
            query: HashMap::new(),
            headers,
            body: body.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        }
    }

    /// 查询参数与请求体字段拆成 get / post 两个变量，可直接写 %get.a% / %post.b%。
    #[test]
    fn get_post_variables_parse_fields() {
        let mut req = post_req("application/x-www-form-urlencoded", "b=2");
        req.query.insert("a".to_string(), "1".to_string());
        let ctx = WebCtx::build(&req, "public");
        let out =
            crate::template::val_text_str(&ctx.g, Some(&ctx.g), "%get.a%|%post.b%|%get.缺省%");
        assert_eq!(any_to_string(&out), "1|2|");
    }

    /// 获取上传文件返回结构体，%文件.xx% 读字段，数据保留原始字节。
    #[test]
    fn upload_file_returns_struct_with_bytes() {
        let mut files: UploadFiles = HashMap::new();
        files.insert(
            "文件".to_string(),
            vec![(
                "a.txt".to_string(),
                UploadData::Memory(b"hello".to_vec()),
            )],
        );
        let funcs = make_web_funcs(
            Arc::new(Mutex::new(Vec::new())),
            HashMap::new(),
            PostData::None,
            files,
        );
        let get = funcs.get("获取上传文件").expect("应注册获取上传文件");
        let mut d = DicInputs::new(
            block_dic(HashMap::new()),
            DicVal::new(),
            crate::inputs::Args::from_strings(vec![
                "获取上传文件".to_string(),
                "文件".to_string(),
            ]),
            SingleValue::arc(),
        );
        let obj = get(&mut d).expect("应返回文件结构体");
        let scope = Val::arc();
        scope.set("文件", obj);
        let meta = crate::template::val_text_str(
            &scope,
            Some(&scope),
            "%文件.文件名%|%文件.大小%",
        );
        assert_eq!(any_to_string(&meta), "a.txt|5");
        let data = crate::template::val_text_str(&scope, Some(&scope), "%文件.数据%");
        let Value::Bytes(bytes) = data else {
            panic!("数据应保留字节类型");
        };
        assert_eq!(&*bytes, b"hello");
    }

    /// 缺失的上传字段返回空 JSON 对象，字段读取为空串。
    #[test]
    fn missing_upload_file_returns_empty_object() {
        let funcs = make_web_funcs(
            Arc::new(Mutex::new(Vec::new())),
            HashMap::new(),
            PostData::None,
            UploadFiles::new(),
        );
        let get = funcs.get("获取上传文件").expect("应注册获取上传文件");
        let mut d = DicInputs::new(
            block_dic(HashMap::new()),
            DicVal::new(),
            crate::inputs::Args::from_strings(vec![
                "获取上传文件".to_string(),
                "文件".to_string(),
            ]),
            SingleValue::arc(),
        );
        assert_eq!(any_to_string(&get(&mut d).unwrap()), "{}");
    }

    /// 脚本块：只有直接挂在 head/body 下的才执行；嵌套的一律移除但不执行。
    #[test]
    fn nebula_scripts_only_execute_at_head_body_level() {
        let html = concat!(
            "<html><body>\n",
            "<script type=\"nebula\">甲:1</script>\n",
            "<div><script type=\"nebula\">乙:2</script></div>\n",
            "</body></html>"
        );
        let (stripped, exec) = extract_nebula_scripts(html);
        assert_eq!(exec.len(), 1, "只有 head/body 直接子节点的脚本块执行");
        assert!(exec[0].text.contains('甲'));
        assert!(
            !stripped.contains("<script"),
            "nebula 脚本块（含嵌套）都应移除：{stripped}"
        );
        assert!(stripped.contains("<div></div>"), "{stripped}");
    }

    /// 非 nebula 的普通 <script> 原样保留。
    #[test]
    fn plain_script_is_kept() {
        let html = "<body><script>var a = '<b>'</script></body>";
        let (stripped, exec) = extract_nebula_scripts(html);
        assert!(exec.is_empty());
        assert_eq!(stripped, html);
    }

    /// 脚本块内隐式赋值的变量进入模板数据（块内局部，不污染页面级上下文）。
    #[test]
    fn script_locals_become_template_data() {
        let g = Val::arc();
        let dic = block_dic(HashMap::new());
        let html = "<body><script type=\"nebula\">标题:你好</script><p>{{.标题}}</p></body>";
        let out = run_web_dic(html, &dic, &g);
        assert!(out.contains("你好"), "{out}");
        assert!(!g.has("标题"), "脚本块隐式变量不应写入页面级上下文");
    }

    /// POST：JSON 对象不限 Content-Type 都解析；数组不算；表单按键值解析。
    #[test]
    fn post_json_object_and_form() {
        let (p, _, _, _) = parse_request_post(&post_req("text/plain", r#"{"a":1}"#));
        assert!(
            matches!(p, PostData::Json(_)),
            "JSON 对象应被解析（不限 Content-Type）"
        );
        assert_eq!(post_value(&p, "a").as_deref(), Some("1"));

        let (p, _, _, _) = parse_request_post(&post_req("application/json", "[1,2]"));
        assert!(
            !matches!(p, PostData::Json(_)),
            "数组不是对象，应落到原始串"
        );

        let (p, _, _, _) =
            parse_request_post(&post_req("application/x-www-form-urlencoded", "a=1&b=2"));
        assert_eq!(post_value(&p, "b").as_deref(), Some("2"));
    }

    /// 模板按上下文转义：HTML 文本、URL 属性过滤、<script> 内按 JS 转义。
    #[test]
    fn template_escapes_by_context() {
        let mut data = HashMap::new();
        data.insert("t".to_string(), Value::Str("<b>'x'</b>".to_string()));
        data.insert(
            "u".to_string(),
            Value::Str("javascript:alert(1)".to_string()),
        );

        let out = render_template("<p>{{.t}}</p>", &data);
        assert!(out.contains("&lt;b&gt;&#39;x&#39;&lt;/b&gt;"), "{out}");

        let out = render_template("<a href=\"{{.u}}\">x</a>", &data);
        assert!(
            out.contains("href=\"#ZgotmplZ\""),
            "不安全 scheme 应被过滤：{out}"
        );

        let out = render_template("<script>var a = \"{{.t}}\";</script>", &data);
        assert!(
            out.contains("\\u003cb\\u003e"),
            "script 内应按 JS 转义：{out}"
        );

        let out = render_template("<a href=\"\">ok</a><p>after</p>", &data);
        assert!(out.contains("<p>after</p>"), "普通标签不受影响：{out}");
    }

    /// 单花括号与双花括号共用上下文 escaper；未知键保持原样。
    #[test]
    fn single_brace_uses_same_context_escaper() {
        let mut data = HashMap::new();
        data.insert("t".to_string(), Value::Str("<b>x</b>".to_string()));
        data.insert(
            "u".to_string(),
            Value::Str("javascript:alert(1)".to_string()),
        );

        let out = render_template("<p>{t}</p>", &data);
        assert!(out.contains("&lt;b&gt;x&lt;/b&gt;"), "{out}");

        let out = render_template("<a href=\"{u}\">x</a>", &data);
        assert!(out.contains("href=\"#ZgotmplZ\""), "{out}");

        let out = render_template("<p>{missing}</p>", &data);
        assert_eq!(out, "<p>{missing}</p>");
    }

    /// 无引号属性里的空白、等号和反引号必须编码，不能注入新属性。
    #[test]
    fn unquoted_attribute_values_are_escaped() {
        let mut data = HashMap::new();
        data.insert(
            "x".to_string(),
            Value::Str("a b=onmouseover\x60alert(1)\x60".to_string()),
        );
        let out = render_template("<div class={{.x}} data-y={{.x}}>", &data);
        assert!(
            out.contains("a&#32;b&#61;onmouseover&#96;alert(1)&#96;"),
            "{out}"
        );
        assert!(!out.contains("onmouseover\x60"), "{out}");
    }

    /// 额外的空白不能把 URL 属性降级成 HTML 上下文。
    #[test]
    fn url_attribute_allows_space_after_equals() {
        let mut data = HashMap::new();
        data.insert(
            "u".to_string(),
            Value::Str("javascript:alert(1)".to_string()),
        );
        let out = render_template("<a href = \"{{.u}}\">x</a>", &data);
        assert!(out.contains("href = \"#ZgotmplZ\""), "{out}");
    }

    /// 对象进入 <script> 时必须是合法 JSON，且不能提前结束 script。
    #[test]
    fn script_values_are_safe_json() {
        let mut obj = IndexMap::new();
        obj.insert("k".to_string(), Value::Str("</script><b>&".to_string()));
        let mut data = HashMap::new();
        data.insert("o".to_string(), Value::map(obj));

        let out = render_template("<script>var o = {{.o}};</script>", &data);
        assert!(out.contains("var o = {"), "{out}");
        assert!(out.contains("\\u003c/script\\u003e"), "{out}");
        assert!(!out.contains("</script><b>"), "{out}");
    }

    /// URL 协议白名单：http/https/mailto/tel/相对路径放行，混淆 scheme 拒绝。
    #[test]
    fn url_scheme_whitelist_handles_tel_relative_and_obfuscation() {
        for ok in [
            "http://example.com/a",
            "HTTPS://example.com",
            "mailto:a@example.com",
            "tel:+123",
            "/relative?q=1",
            "//cdn.example.com/x.js",
            "#frag",
        ] {
            assert!(is_safe_url(ok), "应放行：{ok}");
        }
        for bad in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "java\tscript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
        ] {
            assert!(!is_safe_url(bad), "应拒绝：{bad}");
        }
    }

    /// 原文输出必须显式写 raw，普通占位仍然转义。
    #[test]
    fn raw_output_is_explicit() {
        let mut data = HashMap::new();
        data.insert("h".to_string(), Value::Str("<b>ok</b>".to_string()));
        let escaped = render_template("<div>{{.h}}</div>", &data);
        assert!(escaped.contains("&lt;b&gt;ok&lt;/b&gt;"), "{escaped}");
        let raw = render_template("<div>{{raw .h}}</div>", &data);
        assert!(raw.contains("<div><b>ok</b></div>"), "{raw}");
    }

    /// CSS 上下文中不能出现字面 </style 或 <script。
    #[test]
    fn css_context_cannot_close_style_tag() {
        let mut data = HashMap::new();
        data.insert(
            "s".to_string(),
            Value::Str("</style><script>alert(1)</script>".to_string()),
        );
        let out = render_template("<style>body{color:{{.s}}}</style>", &data);
        assert!(!out.contains("</style><script>"), "{out}");
        assert!(out.contains("\\3c "), "{out}");
    }
}
