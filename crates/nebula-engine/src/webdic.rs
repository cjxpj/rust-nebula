//! 网页词库（`.wn`）执行管线：把 `/`、`/dic/*` 等请求交给词库执行后返回 HTML。
//! 站点路由规则实际由 `system/router.n` 词库承载。
//!
//! 本模块是宿主侧入口：把一次 HTTP 请求映射成「网页词库执行」——
//!   1. 解析请求（query / 表单 / JSON / multipart）并注入 `_请求数据_`、`访问数据` 等全局变量；
//!   2. 挂载请求级内置函数 `设置头部` / `GET` / `POST`；
//!   3. 执行词库：`.wn` 走「内联块 + 脚本块 + 模板渲染」，`.n` 以触发词 `main`（`[f]main`）执行；
//!   4. 收集响应状态 / 头部 / 正文，合成 [`HttpResponse`]。
//!
//! 路由：优先执行服务器配置的路由词库 `router.n`（[`serve_with_router`]，以站内 URL 路径为触发词）；
//! 未配置 / 文件缺失 / 执行失败时回退到默认分发规则（[`serve_web_dic`]）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use regex::Regex;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::interp::dic_run_line;
use crate::model::{BuildValue, ExecCtx, NasFunc, SingleValue, SysState};
use crate::plugin::{HttpRequest, HttpResponse};
use crate::runner::{dic_run, NebulaDic};
use crate::util::{any_to_string, base64_encode, is_json, json_to_value, value_to_json};
use crate::value::{DicVal, Val, Value};

// ===================== 对外入口 =====================

/// 处理一个网页词库请求；返回 `None` 表示不归本管线处理（交给静态资源回退）。
///
/// 服务器实例版入口：若该服务器配置了路由词库（`服务器.设置路由词库`），先执行它；
/// 未配置 / 文件不存在 / 执行失败时回退到默认分发规则（`serve_web_dic`）。
///
/// **以站内 URL 路径为触发词**执行路由词库（`router.n` 的 `.* #{ ... }#` 正则需要该路径作为 `%括号0%`）。
pub fn serve_with_router(
    router_dic: Option<&str>,
    router_compiled: Option<&[u8]>,
    url_path: &str,
    req: &HttpRequest,
) -> Option<HttpResponse> {
    // 编译数据优先（`$编译词库$` / `创建服务器` 第二参数）；否则回退按路径加载文件。
    let mut dic = match router_compiled.filter(|b| !b.is_empty()) {
        Some(bytes) => crate::imports::unmarshal_build_value(bytes)
            .ok()
            .map(|bv| NebulaDic::from_build_value("服务器", bv)),
        None => match router_dic {
            Some(router) if !router.trim().is_empty() && Path::new(router).is_file() => {
                NebulaDic::from_file(router).ok()
            }
            _ => None,
        },
    };

    if let Some(dic) = dic.as_mut() {
        crate::init();
        // 解析请求（GET / POST / 请求头 / 文件）并构建请求级全局变量与内置函数。
        let ctx = Arc::new(WebCtx::build(req, &public_root()));
        // 请求上下文存入线程局部，供内置函数（设置头部 / GET / POST）读取。
        crate::httpd::set_request_info(crate::httpd::ServerRequestInfo {
            url_path: req.path.clone(),
            method: req.method.clone(),
            query: req.query.clone(),
            remote_addr: req.remote_addr.clone(),
        });
        // 路由词库共享请求级全局变量与内置函数；其内部 `$执行词库文件$` /
        // `$执行网页词库文件$` 会经线程局部继承同一上下文。
        dic.val.scope = ctx.g.clone();
        if let Some(bv) = Arc::get_mut(&mut dic.data) {
            bv.my_func = ctx.funcs.clone();
        }
        let out = with_web_ctx(ctx.clone(), || dic_run(dic, url_path));
        return Some(ctx.into_response(out, false));
    }
    serve_web_dic(url_path, req)
}

/// 以请求上下文执行一个 `.n` 词库文件（触发词默认 `main`，即执行 `[f]main`）。
///
/// 若当前线程存在网页 / 路由请求上下文（`serve_with_router` 安装），则继承其全局变量
/// （`%网站根目录%` / `%_请求数据_%` / `%访问数据%` / `%响应状态%` 等）与请求级内置函数
/// （`设置头部` / `GET` / `POST`）。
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
            if let Some(bv) = Arc::get_mut(&mut dic.data) {
                bv.my_func = ctx.funcs.clone();
            }
            Ok(with_web_ctx(ctx, || dic_run(&dic, trigger)))
        }
        // 无请求上下文（如机器人 / CLI 直接调用）：用本地上下文兜底，注入默认响应全局变量
        // （响应状态 / 输出头部 / 网站根目录 / 访问数据）与请求级内置函数（设置头部 / GET / POST）。
        None => {
            let ctx = Arc::new(WebCtx::from_thread());
            dic.val.scope = ctx.g.clone();
            if let Some(bv) = Arc::get_mut(&mut dic.data) {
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

/// 以**本地**请求上下文渲染一个 `.wn` 网页词库。
///
/// 与 [`run_web_file`] 的区别：不继承当前线程可能存在的真实 HTTP 请求上下文，
/// 而是始终构造一个本地上下文（默认 `响应状态 200` / `输出头部 {}` / `网站根目录 public`），
/// 并注入请求级内置函数（设置头部 / GET / POST），`vars` 为额外注入的页面级全局变量。
/// 供控制面板「词库调试」本地预览网页词库复用。
pub fn render_local(
    path: &str,
    vars: &[(String, String)],
) -> std::result::Result<WebOutput, String> {
    crate::init();
    let bytes = std::fs::read(path).map_err(|e| format!("读取网页词库失败 {}：{}", path, e))?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let ctx = Arc::new(WebCtx::from_thread());
    for (k, v) in vars {
        ctx.g.set(k, Value::Str(v.clone()));
    }
    let block = block_dic(ctx.funcs.clone());
    let out = with_web_ctx(ctx.clone(), || run_web_dic(&text, &block, &ctx.g));
    Ok(WebOutput {
        status: ctx.response_status(),
        content_type: pick_content_type(&ctx.merged_headers(), true, &out),
        body: out.into_bytes(),
    })
}

/// 网页词库执行产物。
#[derive(Debug, Clone)]
pub struct WebOutput {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// 一次「公开访问」执行的结果。
pub struct CloudOutput {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// 执行一次由宿主下发的网页词库**公开访问**。
///
/// 与引擎自带服务器的区别：宿主用真实请求构建 [`HttpRequest`]（路径 / 方法 / 查询 / 请求头 / IP），
/// 词库正文由 `content` 直接给出（不读盘）：`ext == ".wn"` 走网页词库渲染，否则按 `.n` 以
/// `trigger`（默认 `main`，即 `[f]main`）执行。返回状态 / 响应头 / 正文，由宿主写回真实响应。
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
    crate::httpd::set_request_info(crate::httpd::ServerRequestInfo {
        url_path: req.path.clone(),
        method: req.method.clone(),
        query: req.query.clone(),
        remote_addr: req.remote_addr.clone(),
    });

    let out = if ext == ".wn" {
        let block = block_dic(ctx.funcs.clone());
        with_web_ctx(ctx.clone(), || run_web_dic(content, &block, &ctx.g))
    } else {
        let mut dic = NebulaDic::from_text(path, content);
        dic.val.scope = ctx.g.clone();
        if let Some(bv) = Arc::get_mut(&mut dic.data) {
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
    // COOKIE 全局（JSON 数组）→ Set-Cookie 响应头。
    if let Some(Value::Str(s)) = ctx.g.get_raw("COOKIE") {
        if s != "[]" && !s.trim().is_empty() {
            if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&s) {
                for c in arr {
                    if let Some(line) = cookie_header_line(&c) {
                        headers.push(("Set-Cookie".to_string(), line));
                    }
                }
            }
        }
    }

    Ok(CloudOutput {
        status: ctx.response_status(),
        headers,
        body: out,
    })
}

/// 把一条 COOKIE 记录转成 `Set-Cookie` 头值（无需第三方 cookie 库）。
fn cookie_header_line(c: &serde_json::Value) -> Option<String> {
    let name = c
        .get("Name")
        .or_else(|| c.get("name"))?
        .as_str()?
        .to_string();
    if name.is_empty() {
        return None;
    }
    let value = c
        .get("Value")
        .or_else(|| c.get("value"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut s = format!("{}={}", name, value);
    if let Some(p) = c
        .get("Path")
        .or_else(|| c.get("path"))
        .and_then(|v| v.as_str())
    {
        if !p.is_empty() {
            s.push_str(&format!("; Path={}", p));
        }
    }
    if c.get("HttpOnly")
        .or_else(|| c.get("httpOnly"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        s.push_str("; HttpOnly");
    }
    if let Some(m) = c
        .get("MaxAge")
        .or_else(|| c.get("maxAge"))
        .and_then(|v| v.as_i64())
    {
        if m != 0 {
            s.push_str(&format!("; Max-Age={}", m));
        }
    }
    Some(s)
}

/// 默认分发规则（多文件路由模式）：
///   - `/`、目录 → `index.wn`
///   - `.wn` → 网页词库渲染（HTML）
///   - `.n`  → API 词库，以 `main`（`[f]main`）为触发词执行
///   - `.md` → Markdown 转 HTML
///   - 其它存在的静态文件 → `None`（由 HTTP 服务按 MIME 静态送出）
///   - 文件不存在 → 渲染 `404.wn`（置响应状态 404）；`404.wn` 缺失时 `None`
pub fn serve_web_dic(url_path: &str, req: &HttpRequest) -> Option<HttpResponse> {
    // 确保内置字典函数已注册（幂等），块内 `$存在文件$`/`$MIME类型$` 等才能解析。
    crate::init();

    let public_root = public_root();

    // 去掉查询串、前导斜杠；目录与首页指向 index.wn（对应 router.n 的「默认文件」）。
    let mut rel = url_path
        .split('?')
        .next()
        .unwrap_or("")
        .trim_start_matches('/')
        .to_string();
    if rel.is_empty() || rel.ends_with('/') {
        rel.push_str("index.wn");
    }
    // 路径穿越防护（其余交给 serve_static 的同名防护）。
    if rel.contains("..") {
        return None;
    }

    let target = join_path(&public_root, &rel);
    if Path::new(&target).is_file() {
        match ext_lower(&rel).as_str() {
            "wn" => return Some(dispatch_result(render_web_file(&target, &public_root, req))),
            "n" => return Some(dispatch_result(render_api_file(&target, &public_root, req))),
            "md" => return render_md_file(&target, &public_root, req),
            // 其余静态资源交给 HTTP 插件的静态回退。
            _ => return None,
        }
    }

    // 未命中 → 404.wn（对齐 router.n：页面级 `响应状态` 置 404 + `$执行网页词库文件 404.wn$`）。
    let not_found = join_path(&public_root, "404.wn");
    if Path::new(&not_found).is_file() {
        if let Ok(mut resp) = render_web_file(&not_found, &public_root, req) {
            resp.status = 404;
            return Some(resp);
        }
    }
    None
}

// ===================== 分发辅助 =====================

fn dispatch_result(r: Result<HttpResponse>) -> HttpResponse {
    match r {
        Ok(resp) => resp,
        // 出错返回 500（不 panic）。
        Err(e) => HttpResponse {
            status: 500,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: format!("服务器输出Error: {}", e).into_bytes(),
        },
    }
}

/// 站点根目录（`网站根目录`）：运行时应用目录下的 `public/`（由插件在启动时释放）。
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

// ===================== .n（API 词库） =====================

/// 以 `main`（`[f]main`）为触发词执行被 HTTP 访问的 `.n` API 词库。
fn render_api_file(path: &str, web_root: &str, req: &HttpRequest) -> Result<HttpResponse> {
    let mut dic = NebulaDic::from_file(path)?;
    let ctx = WebCtx::build(req, web_root);
    // 共享请求级全局变量（响应状态 / 输出头部 / 网站根目录 / _请求数据_ 等）。
    dic.val.scope = ctx.g.clone();
    // 注入请求级内置函数（设置头部 / GET / POST）。
    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        bv.my_func = ctx.funcs.clone();
    }
    let out = dic_run(&dic, crate::model::MAIN_TRIGGER);
    Ok(ctx.into_response(out, false))
}

// ===================== .md（Markdown） =====================

/// `.md` 转 HTML：对应 router.n 里 `$MD转HTML$` + markdown-body 模板。
/// `MD转HTML` 未注册时返回 `None`（交给静态回退），避免语法不存在导致的原样输出。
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

// ===================== .wn（网页词库渲染） =====================

/// 读取 `.wn` 文件并渲染。
fn render_web_file(path: &str, web_root: &str, req: &HttpRequest) -> Result<HttpResponse> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let ctx = WebCtx::build(req, web_root);
    let block = block_dic(ctx.funcs.clone());
    let out = run_web_dic(&text, &block, &ctx.g);
    Ok(ctx.into_response(out, true))
}

/// 网页词库渲染主流程：
///   1. 统一换行符；
///   2. 先执行 `<?n ... ?>` 内联块（HTML 解析之前，结果就地插回）；
///   3. 执行 `<script type="nebula">` 脚本块，收集模板数据，并移除这些脚本；
///   4. 用收集到的数据渲染 `{{.键}}` / `{{键}}` / `{键}` 模板占位。
fn run_web_dic(text: &str, block_dic: &Arc<BuildValue>, g: &Arc<Val>) -> String {
    let src = normalize_newlines(text);

    // 1) 内联块就地执行。
    let after_inline =
        crate::count::replace_processed_content(&src, "<?n", "?>", &|block: &str| {
            let lines = prepare_block(block);
            run_block(block_dic, g, &lines).0
        });

    // 2) 脚本块执行 + 移除，收集模板数据。
    let (stripped, scripts) = extract_nebula_scripts(&after_inline);
    let mut data: HashMap<String, Value> = HashMap::new();
    for s in scripts {
        let lines = prepare_block(&s.text);
        let (out, vars) = run_block(block_dic, g, &lines);
        match s.id {
            // 带 id：整块输出存进 data[id]，块内变量不进模板数据。
            Some(id) => {
                data.insert(id, Value::Str(out));
            }
            // 不带 id：块内「赋值」的变量并入模板数据。
            None => {
                for (k, v) in vars {
                    data.insert(k, v);
                }
            }
        }
    }

    // 3) 模板渲染。
    render_template(&stripped, &data)
}

/// 单个执行块：
/// 每个块用独立执行帧（隐式赋值落本块），页面级变量挂在 `g`（实例根），并挂载网页词库内置函数。
fn run_block(
    dic: &Arc<BuildValue>,
    g: &Arc<Val>,
    lines: &[String],
) -> (String, HashMap<String, Value>) {
    let p = Val::arc();
    // 网页脚本块是独立执行体：隐式赋值落本块帧（块间只共享页面级 g）。
    p.set_call_frame(true);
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
    // 执行块与 .n 正文共用 Nebula2 归一化：把缩进块改写为显式行内块后再执行。
    let (body, line_nums, _) = crate::syntax::normalize_indent_if(lines, &[], 1);
    let out = dic_run_line(&ctx, &body, &line_nums);
    (out, ctx.val.scope.get_all())
}

/// 构造网页词库执行用的空词库（仅挂载请求级内置函数）。
fn block_dic(funcs: HashMap<String, NasFunc>) -> Arc<BuildValue> {
    let mut bv = BuildValue::new();
    bv.my_func = funcs;
    Arc::new(bv)
}

/// 把换行符统一为 `\n`。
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
    // 去掉首尾空行（对应 webDicTrimBlockLines）。
    while lines.first().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.remove(0);
    }
    while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    trim_web_script_indent(lines)
}

/// 去掉脚本块共有的行首缩进（保留相对缩进，供 Nebula2 缩进块使用），
/// `//@关闭缩进` ~ `//@启用缩进` 之间的缩进原样保留。
fn trim_web_script_indent(lines: Vec<String>) -> Vec<String> {
    let mut suojin = false;
    let mut min_indent = usize::MAX;
    // 先求共有缩进：跳过空行、指令行与 `//@关闭缩进` 区间的行。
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
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count()
}

/// 去掉行首最多 `n` 个空白字符，保留其余相对缩进。
fn dedent_by(line: String, n: usize) -> String {
    let take = leading_ws_chars(&line).min(n);
    line.chars().skip(take).collect()
}

// ===================== 脚本块抽取 =====================

struct ScriptBlock {
    id: Option<String>,
    text: String,
}

/// 抽取 `<script type="nebula">` 块：返回「移除这些块后的 HTML」与**需要执行**的块列表。
///
/// - **执行**：只认直接挂在 `<head>` / `<body>` 下的脚本块（嵌在其它元素里的不执行）；
/// - **移除**：源码里所有 `type="nebula"` 的 `<script>`（含嵌套）一律移除。
///
/// 按标签栈单遍扫描原文（不解析成 DOM），因此输出保留原文排版（不做文档结构规范化）。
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
        // 注释 / 声明（`<!-- -->`、`<!doctype>`、`<?...>`）：整体跳过。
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

        // 结束标签：弹栈到匹配项。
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
                // 直接挂在 head/body 下：栈里除 html/head/body 外没有别的元素。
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
        // style/textarea/title 的正文按原文整段跳过，避免把其中的 `<` 当标签。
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

    // 按区间移除（扫描顺序天然递增）。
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

/// HTML 空元素：不参与标签栈。
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 取标签名（小写；遇空白 / `/` 截断）。
fn tag_name_of(s: &str) -> String {
    let s = s.trim_start();
    let end = s
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(s.len());
    s[..end].to_ascii_lowercase()
}

/// 从 `start` 起取原始文本元素（script/style/textarea/title）的正文与「`</name>` 之后」的下标；
/// 没有结束标签时正文取到末尾。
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

/// 取标签属性值（支持 `a="x"` / `a='x'` / `a=x`，大小写不敏感）。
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

// ===================== 模板渲染 =====================

/// 占位所处的转义上下文（HTML / JS / URL / CSS 四类）。
#[derive(Clone, Copy, PartialEq)]
enum EscCtx {
    /// HTML 文本 / 普通属性值 → `HTMLEscapeString`。
    Html,
    /// `<script>` 内的 JS 字符串字面量中 → `jsStrEscaper`。
    JsStr,
    /// `<script>` 内的独立取值位置 → `jsValEscaper`（字符串整体加引号）。
    JsVal,
    /// `<style>` 内 → 仅做 CSS 反斜杠转义。
    Css,
    /// URL 类属性值 → `urlFilter`（不安全 scheme → `#ZgotmplZ`）+ HTML 转义。
    Url,
}

/// URL 类属性表。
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

/// 过滤失败占位。
const FILTER_FAILSAFE: &str = "ZgotmplZ";

/// 极简模板渲染：把 `{{.键}}` / `{{键}}`（含 `{{- .键 -}}` 裁剪标记）按**所在上下文**
/// 转义后替换；`{键}` 单花括号形式（本引擎扩展）仅在命中模板数据键时替换。
///
/// 上下文转义：HTML 文本/属性用 `HTMLEscapeString`，
/// `<script>` 内用 `jsStrEscaper`/`jsValEscaper`，URL 类属性用 `urlFilter`，`<style>` 内做
/// CSS 转义。未命中键渲染为空串。
///
/// 此处只覆盖模板里常见的「整值替换」位置，不实现完整的上下文状态机
/// （如 jsRegexp / JS 模板字面量 / `cssValueFilter` 白名单 / `urlNormalizer` 的百分号规范化）。
fn render_template(html: &str, data: &HashMap<String, Value>) -> String {
    let re_cmd = Regex::new(r"\{\{\s*-?\s*\.?\s*([^}\s]+?)\s*-?\s*\}\}").unwrap();
    let mut out = String::with_capacity(html.len());
    let mut st = TmplState::default();
    let mut last = 0usize;
    for c in re_cmd.captures_iter(html) {
        let Some(m) = c.get(0) else { continue };
        st.feed(&html[last..m.start()], &mut out);
        last = m.end();
        let name = c.get(1).map(|x| x.as_str()).unwrap_or("");
        out.push_str(&escape_value(st.ctx(), data.get(name)));
    }
    st.feed(&html[last..], &mut out);

    // 单花括号 `{键}`：仅在命中模板数据键时替换，避免破坏页面里的 CSS/JS 字面量。
    let re_one = Regex::new(r#"\{([^\s{}<>&"'=:,;()]+)\}"#).unwrap();
    re_one
        .replace_all(&out, |c: &regex::Captures| {
            let name = c.get(1).map(|m| m.as_str()).unwrap_or("");
            match data.get(name) {
                Some(v) => html_escape(&any_to_string(v)),
                None => format!("{{{}}}", name),
            }
        })
        .into_owned()
}

/// 按上下文转义一个模板值。
fn escape_value(ctx: EscCtx, v: Option<&Value>) -> String {
    let s = v.map(any_to_string).unwrap_or_default();
    match ctx {
        EscCtx::Html => html_escape(&s),
        EscCtx::Url => {
            let filtered = if is_safe_url(&s) {
                s
            } else {
                format!("#{}", FILTER_FAILSAFE)
            };
            html_escape(&filtered)
        }
        EscCtx::JsStr => js_str_escape(&s),
        // `jsValEscaper`：字符串整体加引号，其余按 JSON 字面量。
        EscCtx::JsVal => match v {
            None | Some(Value::Null) => "null".to_string(),
            Some(Value::Str(_)) => format!("\"{}\"", js_str_escape(&s)),
            Some(Value::Int(_)) | Some(Value::Float(_)) | Some(Value::Bool(_)) => s,
            Some(other) => js_str_escape(&value_to_json(other).to_string()),
        },
        EscCtx::Css => css_escape(&s),
    }
}

/// URL 过滤：相对 URL 或 http/https/mailto 之外视为不安全。
fn is_safe_url(s: &str) -> bool {
    if let Some(i) = s.find(':') {
        let proto = &s[..i];
        if !proto.contains('/') {
            let p = proto.to_ascii_lowercase();
            if p != "http" && p != "https" && p != "mailto" {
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
            '<' | '>' | '&' | ';' | '{' | '}' | '(' | ')' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// 模板扫描状态：跟踪是否在 `<script>` / `<style>` 内、是否在标签的属性值中。
#[derive(Default)]
struct TmplState {
    /// 正在出现的原始文本元素（`script` / `style`）。
    raw: Option<&'static str>,
    /// `<script>` 内的 JS 字符串字面量引号。
    js_quote: Option<char>,
    /// 是否位于标签内部（`<` 之后、`>` 之前）。
    in_tag: bool,
    /// 当前标签名（小写）。
    tag_name: String,
    /// 是否是结束标签 / 自闭合标签。
    closing: bool,
    /// 当前属性名（小写）。
    attr_name: String,
    /// 是否已进入属性值。
    attr_in_value: bool,
    /// 属性值引号（可跨占位：`href="{{.x}}"`）。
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
        if self.in_tag && self.attr_in_value && URL_ATTRS.contains(&self.attr_name.as_str()) {
            return EscCtx::Url;
        }
        EscCtx::Html
    }

    /// 消化一段模板原文（不含 `{{...}}` 占位），更新状态并原样写进输出。
    fn feed(&mut self, text: &str, out: &mut String) {
        let cs: Vec<char> = text.chars().collect();
        let mut i = 0usize;
        while i < cs.len() {
            let c = cs[i];

            // ---- 原始文本元素（script/style）内部 ----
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
                        // 反引号内的 `${}` 这里按普通字面量处理。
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

            // ---- 标签外 ----
            if !self.in_tag {
                if c == '<' && !starts_ci(&cs[i..], "<!") {
                    self.in_tag = true;
                    self.closing = starts_ci(&cs[i..], "</");
                    self.tag_name.clear();
                    self.attr_name.clear();
                    self.attr_in_value = false;
                }
                out.push(c);
                i += 1;
                continue;
            }

            // ---- 标签内 ----
            // 已进入引号属性的值（可跨占位）：一直吃到闭合引号。
            if let Some(q) = self.attr_quote {
                if c == q {
                    self.attr_quote = None;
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
                if !end && (name == "script" || name == "style") {
                    self.raw = Some(if name == "script" { "script" } else { "style" });
                    self.js_quote = None;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if c.is_whitespace() {
                self.attr_in_value = false;
                out.push(c);
                i += 1;
                continue;
            }
            if self.closing {
                out.push(c);
                i += 1;
                continue;
            }
            // 属性名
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
            // 属性值 / `=` / 新属性名
            if c == '=' {
                self.attr_in_value = true;
                out.push(c);
                i += 1;
                continue;
            }
            if self.attr_in_value && (c == '"' || c == '\'') {
                // 引号值开始：之后由 `attr_quote` 分支消费到闭合引号。
                self.attr_quote = Some(c);
                out.push(c);
                i += 1;
                continue;
            }
            // 属性名，或未加引号的属性值
            let start = i;
            if self.attr_in_value {
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '>' {
                    i += 1;
                }
            } else {
                while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '=' && cs[i] != '>' {
                    i += 1;
                }
                self.attr_name = cs[start..i].iter().collect::<String>().to_ascii_lowercase();
                self.attr_in_value = true;
            }
            out.extend(&cs[start..i]);
        }
    }
}

/// 判断 `chars` 是否以 `pat` 开头（ASCII 大小写不敏感）。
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

// ===================== 请求上下文 =====================

thread_local! {
    /// 当前线程的网页 / 路由请求上下文（`serve_with_router` 安装；嵌套执行后恢复上层）。
    static WEB_CTX: RefCell<Option<Arc<WebCtx>>> = const { RefCell::new(None) };
}

/// 读取当前线程的请求上下文。
fn current_web_ctx() -> Option<Arc<WebCtx>> {
    WEB_CTX.with(|c| c.borrow().clone())
}

/// 在给定请求上下文内执行 `f`，返回后恢复上层上下文。
fn with_web_ctx<T>(ctx: Arc<WebCtx>, f: impl FnOnce() -> T) -> T {
    let prev = WEB_CTX.with(|c| c.borrow_mut().replace(ctx));
    let ret = f();
    WEB_CTX.with(|c| *c.borrow_mut() = prev);
    ret
}

/// 一次网页词库请求的上下文：页面级变量（实例根）、请求级内置函数、响应头收集器。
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
        g.set("COOKIE", Value::Str("[]".to_string()));
        g.set("网站根目录", Value::Str(web_root.to_string()));

        // _请求数据_ / 访问数据：路径 / 类型 / 查询参数 / 请求头 / IP / Host / POST / POSTFile。
        let mut info = IndexMap::new();
        info.insert("path".to_string(), Value::Str(req.path.clone()));
        info.insert("type".to_string(), Value::Str(req.method.clone()));
        let mut q = IndexMap::new();
        for (k, v) in &req.query {
            q.insert(k.clone(), Value::Str(v.clone()));
        }
        info.insert("queryParams".to_string(), Value::map(q));
        let mut h = IndexMap::new();
        for (k, v) in &req.headers {
            h.insert(k.clone(), Value::Str(v.clone()));
        }
        info.insert("headers".to_string(), Value::map(h));
        info.insert("ip".to_string(), Value::Str(req.remote_addr.clone()));
        info.insert(
            "host".to_string(),
            Value::Str(header_lookup(&req.headers, "host").unwrap_or_default()),
        );
        info.insert("post".to_string(), post_info);
        info.insert("postFile".to_string(), file_info);
        // 原始请求体：供 `$访问转发$` 转发正文。
        info.insert(
            "body".to_string(),
            Value::Str(String::from_utf8_lossy(&req.body).to_string()),
        );
        let info_v = Value::map(info.clone());
        g.set_raw("_请求数据_", info_v);
        // `访问数据` 不含原始请求体。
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
    /// 用于 `$执行网页词库文件$` 在无 `serve_with_router` 上下文时兜底。
    fn from_thread() -> WebCtx {
        let info = crate::httpd::request_info().unwrap_or_default();
        let req = HttpRequest {
            method: info.method,
            path: info.url_path,
            query: info.query,
            headers: HashMap::new(),
            body: Vec::new(),
            remote_addr: info.remote_addr,
        };
        // 网站根目录缺省为 "public"。
        WebCtx::build(&req, "public")
    }

    /// 当前响应状态（页面级变量 `响应状态`，缺省 200）。
    fn response_status(&self) -> u16 {
        match self.g.get_raw("响应状态") {
            Some(Value::Str(s)) => s.trim().parse::<u16>().unwrap_or(200),
            Some(Value::Int(n)) => n as u16,
            _ => 200,
        }
    }

    /// 已记录的响应头（`$设置头部$`）与页面级变量 `输出头部` 合并结果。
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
    ///
    /// `is_web` 为真表示 `.wn`/`.md`（默认 `text/html`）；否则按正文推断 Content-Type。
    fn into_response(&self, body: String, is_web: bool) -> HttpResponse {
        let all = self.merged_headers();
        // 响应头回填：把词典侧收集到的响应头（`$设置头部$` + 全局变量「输出头部」）写回 HTTP
        // 线程局部，服务器写响应时据此合并（Content-Type 等）。
        // 注：`HttpResponse` 仅有 status/content_type/body，COOKIE 与其余自定义头无法落到响应对象，
        // 仅 Content-Type 会被服务器写进响应。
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

/// 从响应头中取 Content-Type；未设置时按 `is_web` / 正文推断。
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

/// 上传文件原始字节：字段名 → `[(原始文件名, 原始字节)]`。
type UploadFiles = HashMap<String, Vec<(String, Vec<u8>)>>;

/// 构造请求级内置函数：`设置头部` / `GET` / `POST` / `获取上传字节`。
fn make_web_funcs(
    headers: Arc<Mutex<Vec<(String, String)>>>,
    query: HashMap<String, String>,
    post: PostData,
    files: UploadFiles,
) -> HashMap<String, NasFunc> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    // 设置头部 <名称> <值>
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
                h.lock().unwrap().push((key, val));
                Ok(Value::Str(String::new()))
            }),
        );
    }

    // GET <键> [默认值]
    {
        let q = query;
        m.insert(
            "GET".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
                let key = d.string(1);
                if let Some(v) = q.get(&key) {
                    if !v.is_empty() {
                        return Ok(Value::Str(v.clone()));
                    }
                }
                if d.len() >= 2 {
                    return Ok(Value::Str(d.string(2)));
                }
                Ok(Value::Str(String::new()))
            }),
        );
    }

    // POST <键> [默认值]
    {
        let p = post;
        m.insert(
            "POST".to_string(),
            Arc::new(move |d: &mut DicInputs| -> Result<Value> {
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

    // 获取上传字节 <字段名> [序号]：返回该上传文件内容的**原始字节**（二进制安全，无需 base64 中转）。
    {
        let f = files;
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
                    .map(|(_, b)| b.clone())
                    .unwrap_or_default();
                Ok(Value::Bytes(Arc::new(bytes)))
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

// ===================== 请求体解析 =====================

/// 解析后的 POST 数据。
#[derive(Clone)]
enum PostData {
    None,
    /// `application/x-www-form-urlencoded` / `multipart/form-data` 的表单字段。
    Form(HashMap<String, String>),
    /// `application/json` 解析结果。
    Json(Value),
    /// 其它原始字符串（`POST` 取不到键）。
    Raw,
}

/// 解析请求体，返回 `(POST 数据, post 值, postFile 值, 上传文件原始字节)`。
///
/// 先按 JSON **对象**解析（**不限 Content-Type**），再 multipart，最后表单 / 原始串。
///
/// 按文档契约把 `application/x-www-form-urlencoded` 表单解析成键值对（见文档「词库开发 / API 词库开发」）。
/// multipart 按原始字节解析，文件内容不丢失（base64 落在 postFile，原始字节供 `$获取上传字节$` 直取）。
fn parse_request_post(req: &HttpRequest) -> (PostData, Value, Value, UploadFiles) {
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

    // JSON：只认对象（数组/标量解析失败）。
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

    // multipart/form-data
    if content_type.contains("multipart/form-data") {
        // 边界大小写敏感，必须用未小写的原始 Content-Type 提取。
        let boundary = multipart_boundary(&raw_content_type);
        let (fields, files) = parse_multipart(&boundary, body);
        let post_info = fields_to_value(&fields);
        // 同名文件按数组聚合，支持一次请求多文件。
        let mut fm: IndexMap<String, Value> = IndexMap::new();
        for (name, list) in &files {
            let mut arr: Vec<Value> = Vec::with_capacity(list.len());
            for (fname, data) in list {
                let mut o: IndexMap<String, Value> = IndexMap::new();
                o.insert("Name".to_string(), Value::Str(fname.clone()));
                o.insert("Size".to_string(), Value::Int(data.len() as i64));
                o.insert("Data".to_string(), Value::Str(base64_encode(data)));
                arr.push(Value::map(o));
            }
            fm.insert(name.clone(), Value::list(arr));
        }
        return (PostData::Form(fields), post_info, Value::map(fm), files);
    }

    // application/x-www-form-urlencoded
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

    // 其它：原始字符串
    let raw = String::from_utf8_lossy(body).to_string();
    (
        PostData::Raw,
        Value::Str(raw),
        Value::map_empty(),
        HashMap::new(),
    )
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

/// 按原始字节解析 multipart 表单（二进制安全）：返回文本字段与**按字段名分组**的文件列表。
///
/// 每个文件为 `(原始文件名, 原始字节)`；调用方再 base64 编码。
/// 用 `String::from_utf8_lossy` 会把二进制文件损坏。
fn parse_multipart(
    boundary: &str,
    body: &[u8],
) -> (
    HashMap<String, String>,
    HashMap<String, Vec<(String, Vec<u8>)>>,
) {
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut files: HashMap<String, Vec<(String, Vec<u8>)>> = HashMap::new();
    if boundary.is_empty() {
        return (fields, files);
    }
    let delim = format!("--{}", boundary).into_bytes();

    // 收集所有分隔符起点。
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

    // 相邻分隔符之间即一个 part（首部的序言与末尾的结束标记自然被排除）。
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
                .push((filename, content.to_vec()));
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

/// 解析 `application/x-www-form-urlencoded` 正文字段（键值保留首个）。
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
    use crate::plugin::HttpRequest;

    fn post_req(content_type: &str, body: &str) -> HttpRequest {
        let mut headers = HashMap::new();
        if !content_type.is_empty() {
            headers.insert("Content-Type".to_string(), content_type.to_string());
        }
        HttpRequest {
            method: "POST".to_string(),
            path: "/x.wn".to_string(),
            query: HashMap::new(),
            headers,
            body: body.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        }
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

    /// 非 nebula 的普通 `<script>` 原样保留。
    #[test]
    fn plain_script_is_kept() {
        let html = "<body><script>var a = '<b>'</script></body>";
        let (stripped, exec) = extract_nebula_scripts(html);
        assert!(exec.is_empty());
        assert_eq!(stripped, html);
    }

    /// 脚本块内隐式赋值的变量进入模板数据（块内局部，不污染页面级 G）。
    #[test]
    fn script_locals_become_template_data() {
        let g = Val::arc();
        let dic = block_dic(HashMap::new());
        let html = "<body><script type=\"nebula\">标题:你好</script><p>{{.标题}}</p></body>";
        let out = run_web_dic(html, &dic, &g);
        assert!(out.contains("你好"), "{out}");
        assert!(!g.has("标题"), "脚本块隐式变量不应写入页面级 G");
    }

    /// POST：JSON **对象**不限 Content-Type 都解析；数组不算；表单按键值解析。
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

    /// 模板按上下文转义：HTML 文本、URL 属性过滤、`<script>` 内按 JS 转义。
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
}
