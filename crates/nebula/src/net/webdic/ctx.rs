use super::*;

/// 读取当前线程的请求上下文。
pub(super) fn current_web_ctx() -> Option<Arc<WebCtx>> {
    WEB_CTX.with(|c| c.borrow().clone())
}

/// 在给定请求上下文内执行 f，返回后恢复上层上下文。
///
/// 同时安装请求级 `上下文`（Go 风格 ctx）：请求处理链路中的函数与派生任务
/// 可通过 `%当前上下文%` / `$当前上下文$` 读取请求信息与取消状态（方法调用先存入变量）。
pub(super) fn with_web_ctx<T>(ctx: Arc<WebCtx>, f: impl FnOnce() -> T) -> T {
    let prev = WEB_CTX.with(|c| c.borrow_mut().replace(ctx.clone()));
    let _ctx_scope = crate::runtime::state::context::enter(ctx.ctx_node.clone());
    let ret = f();
    WEB_CTX.with(|c| *c.borrow_mut() = prev);
    ret
}

/// 为一次 HTTP 请求构建根上下文：预置请求路径 / 方法 / 客户端 IP / 查询 / 追踪编号 / 租户。
fn request_context_node(req: &HttpRequest) -> Arc<crate::runtime::state::context::ContextNode> {
    let mut values = HashMap::new();
    values.insert("请求路径".to_string(), Value::Str(req.path.clone()));
    values.insert("请求方法".to_string(), Value::Str(req.method.clone()));
    values.insert("客户端IP".to_string(), Value::Str(req.remote_addr.clone()));
    let mut query = IndexMap::new();
    for (k, v) in &req.query {
        query.insert(k.clone(), Value::Str(v.clone()));
    }
    values.insert("查询".to_string(), Value::map(query));
    if let Some(trace) = crate::host::logger::trace_current() {
        if !trace.is_empty() {
            values.insert("追踪编号".to_string(), Value::Str(trace));
        }
    }
    if let Some(tenant) = crate::security::tenant::current() {
        values.insert(
            "租户".to_string(),
            Value::Str(tenant.as_str().to_string()),
        );
    }
    crate::runtime::state::context::ContextNode::root_with_values(values)
}

pub(super) struct WebCtx {
    pub(super) g: Arc<Val>,
    pub(super) funcs: HashMap<String, NasFunc>,
    pub(super) headers: Arc<Mutex<Vec<(String, String)>>>,
    /// 请求级上下文节点（Go 风格 ctx）。
    pub(super) ctx_node: Arc<crate::runtime::state::context::ContextNode>,
}

impl WebCtx {
    /// 解析请求并构建全局上下文。
    pub(super) fn build(req: &HttpRequest, web_root: &str) -> WebCtx {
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
        let ctx_node = request_context_node(req);
        WebCtx { g, funcs, headers, ctx_node }
    }

    /// 依据线程局部的请求信息构建一个轻量上下文（无请求头与请求体）。
    pub(super) fn from_thread() -> WebCtx {
        let info = crate::net::http::request_info().unwrap_or_default();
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
    pub(super) fn response_status(&self) -> u16 {
        match self.g.get_raw("响应状态") {
            Some(Value::Str(s)) => s.trim().parse::<u16>().unwrap_or(200),
            Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64_lossy(&n)
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(200),
            _ => 200,
        }
    }

    /// 已记录的响应头（$设置头部$）与页面级变量 输出头部 合并结果。
    pub(super) fn merged_headers(&self) -> Vec<(String, String)> {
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
    pub(super) fn to_response(&self, body: String, is_web: bool) -> HttpResponse {
        let all = self.merged_headers();
        for (k, v) in &all {
            crate::net::http::set_response_header(k, v);
        }
        HttpResponse {
            status: self.response_status(),
            content_type: pick_content_type(&all, is_web, &body),
            body: body.into_bytes(),
        }
    }
}

/// 从响应头中取 Content-Type；未设置时按 is_web / 正文推断。
pub(super) fn pick_content_type(all: &[(String, String)], is_web: bool, body: &str) -> String {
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
pub(super) enum UploadData {
    Memory(Vec<u8>),
    File(PathBuf),
}

impl UploadData {
    pub(super) fn read(&self) -> Vec<u8> {
        match self {
            UploadData::Memory(bytes) => bytes.clone(),
            UploadData::File(path) => std::fs::read(path).unwrap_or_default(),
        }
    }
}

pub(super) type UploadFiles = HashMap<String, Vec<(String, UploadData)>>;

/// 构造请求级内置函数：设置头部 / get / post / 获取上传字节。
pub(super) fn make_web_funcs(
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
                // 不能等到 to_response 才生效。
                crate::net::http::set_response_header(&key, &val);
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
                if d.is_empty() {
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
                if d.is_empty() {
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
                    m.insert("大小".to_string(), Value::number(bytes.len() as f64));
                    m.insert("路径".to_string(), Value::Str(path));
                    m.insert("数据".to_string(), Value::Bytes(Arc::new(bytes)));
                }
                Ok(Value::map(m))
            }),
        );
    }

    m
}
