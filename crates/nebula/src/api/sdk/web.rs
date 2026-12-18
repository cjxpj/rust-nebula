use super::*;

pub(super) static WEB_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 执行网页词库（.wn）：内容为空则按 path 读文件，否则写入临时文件执行 （Rust 引擎的网页词库管线为文件入口）。返回渲染后的 HTML 正文。
pub(super) fn run_web(path: &str, content: &str) -> Result<String, String> {
    if content.is_empty() {
        if path.is_empty() {
            return Err("缺少网页词库内容与路径".to_string());
        }
        return crate::net::webdic::run_web_file(path)
            .map(|o| String::from_utf8_lossy(&o.body).into_owned())
            .map_err(|e| e.to_string());
    }
    let mut tmp = std::env::temp_dir();
    let seq = WEB_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    tmp.push(format!("nebula_web_{}_{}.wn", std::process::id(), seq));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    let path_str = tmp.to_string_lossy().into_owned();
    let out = crate::net::webdic::run_web_file(&path_str)
        .map(|o| String::from_utf8_lossy(&o.body).into_owned())
        .map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    out
}

/// 把宿主下发的初始化配置同步到引擎：数据根目录、账号目录布局、词库编译缓存开关。
pub(super) fn apply_engine_config(cfg: &serde_json::Value) {
    if let Some(dir) = cfg.get("botsRoot").and_then(|v| v.as_str()) {
        if !dir.is_empty() {
            crate::base::paths::set_app_dir(dir);
        }
    }
    if let Some(addr) = cfg.get("listen").and_then(|v| v.as_str()) {
        crate::net::http::set_default_listen(addr);
    }
    if let Some(al) = cfg.get("accountLayout") {
        let gs = |k: &str| al.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        crate::base::paths::set_account_layout(crate::base::paths::AccountLayout {
            my_dic_dir: gs("myDicDir"),
            my_store_dir: gs("myStoreDir"),
            my_cloud_dir: gs("myCloudDir"),
            database_dir: gs("databaseDir"),
            bot_dic_dir: gs("botDicDir"),
            private_dir: gs("privateDir"),
            site_prefix: gs("sitePrefix"),
        });
    }
    if let Some(cache) = cfg.get("dicCache").and_then(|v| v.as_bool()) {
        crate::runtime::dict::runner::set_disk_cache(Some(cache));
    } else {
        crate::runtime::dict::runner::set_disk_cache(Some(true));
    }
}

/// 执行一次网页词库。
#[no_mangle]
pub extern "C" fn NebulaDicRunWeb(path: *const c_char, content: *const c_char) -> *mut c_char {
    guard(|| {
        let (path, content) = unsafe { (cstr(path), cstr(content)) };
        match run_web(&path, &content) {
            Ok(out) => ok_env(serde_json::json!(out)),
            Err(e) => err_env(e),
        }
    })
}

/// 执行一次网站词库页面请求（.n/.wn）。
#[no_mangle]
pub extern "C" fn NebulaCloudServe(req_json: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = unsafe { cstr(req_json) };
        let req: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return err_env(format!("请求解析失败: {e}")),
        };
        crate::init();
        let gs = |k: &str| {
            req.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        let file_path = gs("filePath");
        let ext = gs("ext");
        let content = gs("content");
        let web_root = gs("webRoot");
        let trigger = gs("trigger");
        let body = gs("body");
        let access = req.get("access").cloned().unwrap_or(Value::Null);
        let http = build_http_request(&access, &body);

        match crate::net::webdic::serve_content(&file_path, &ext, &content, &web_root, &trigger, &http) {
            Ok(o) => {
                let mut hmap = serde_json::Map::new();
                for (k, v) in o.headers {
                    let e = hmap.entry(k).or_insert_with(|| Value::Array(Vec::new()));
                    if let Some(a) = e.as_array_mut() {
                        a.push(Value::String(v));
                    }
                }
                ok_env(json!({
                    "status": o.status,
                    "headers": Value::Object(hmap),
                    "body": o.body,
                }))
            }
            Err(e) => err_env(e.message),
        }
    })
}

/// 用宿主下发的「访问数据」重建引擎 [crate::HttpRequest]（字段名对齐宿主 CloudAccess）。
pub(super) fn build_http_request(access: &Value, body: &str) -> crate::HttpRequest {
    let s = |k: &str| {
        access
            .get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let first = |v: &Value| -> String {
        v.as_array()
            .and_then(|a| a.first())
            .and_then(|x| x.as_str())
            .or_else(|| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut query = HashMap::new();
    if let Some(o) = access.get("GET").and_then(|x| x.as_object()) {
        for (k, v) in o {
            query.insert(k.clone(), first(v));
        }
    }
    let mut headers = HashMap::new();
    if let Some(o) = access.get("请求头").and_then(|x| x.as_object()) {
        for (k, v) in o {
            headers.insert(k.clone(), first(v));
        }
    }
    let host = s("Host");
    if !host.is_empty() {
        headers.entry("Host".to_string()).or_insert(host);
    }
    let method = {
        let m = s("来源");
        if m.is_empty() {
            "GET".to_string()
        } else {
            m
        }
    };
    let ip = {
        // 宿主访问数据的 IP 字段历史上大写；小写写法也接受，两个都为空时留空。
        let upper = s("IP");
        if upper.is_empty() {
            s("ip")
        } else {
            upper
        }
    };
    crate::HttpRequest {
        method,
        path: s("路径"),
        params: HashMap::new(),
        query,
        headers,
        body: body.as_bytes().to_vec(),
        remote_addr: ip,
    }
}
