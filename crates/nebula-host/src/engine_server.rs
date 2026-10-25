//! 常驻引擎会话：本机 TCP + 换行分隔 JSON，供外部宿主（如守夜）调用。
//!
//! 启动方式：`nebula.exe -engine 127.0.0.1:<端口>`。
//! 请求：`{"id":1,"method":"dic_run","params":{...}}`
//! 响应：`{"id":1,"ok":true,"data":...}` / `{"id":1,"ok":false,"error":"..."}`
//!
//! 同一连接可并发处理请求，响应按 `id` 匹配；宿主关闭标准输入时进程退出。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use serde_json::{json, Value};

use nebula_engine::layout::{self, AccountLayout};
use nebula_engine::{dic_run, runner, sandbox, webdic, HttpRequest, NebulaDic};

/// 调试开关（与 DLL 的 NebulaSetDebug 对齐，供后续扩展使用）。
static DEBUG: AtomicBool = AtomicBool::new(false);

/// 网页词库临时文件序号。
static WEB_SEQ: AtomicU64 = AtomicU64::new(0);

// ===================== 账号配额 / 会员到期 =====================

#[derive(Clone)]
struct AcctState {
    cores: i32,
    vip_expire: i64,
}

fn accts() -> &'static Mutex<HashMap<String, AcctState>> {
    static ACCTS: OnceLock<Mutex<HashMap<String, AcctState>>> = OnceLock::new();
    ACCTS.get_or_init(|| Mutex::new(HashMap::new()))
}

// ===================== 会话服务 =====================

/// 在 addr 上监听并处理会话请求。
pub fn serve(addr: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming().flatten() {
        thread::spawn(move || serve_conn(stream));
    }
    Ok(())
}

/// 处理一条连接：逐行读取请求，交给独立线程执行后回写。
fn serve_conn(stream: TcpStream) {
    let read_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let writer = Arc::new(Mutex::new(stream));
    let mut reader = BufReader::new(read_stream);

    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(_) => return,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                write_line(
                    &writer,
                    json!({"id": 0, "ok": false, "error": format!("请求解析失败: {e}")}),
                );
                continue;
            }
        };

        let id = req.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let method = req
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let w = writer.clone();
        thread::spawn(move || {
            let payload = match handle_request(&req) {
                Ok(data) => json!({"id": id, "ok": true, "data": data}),
                Err(e) => json!({"id": id, "ok": false, "error": e}),
            };
            write_line(&w, payload);
            if method == "shutdown" {
                std::process::exit(0);
            }
        });
    }
}

/// 写一行 JSON 响应（多线程共享同一连接，写操作串行化）。
fn write_line(writer: &Arc<Mutex<TcpStream>>, value: Value) {
    if let Ok(mut s) = writer.lock() {
        let mut text = value.to_string();
        text.push('\n');
        let _ = s.write_all(text.as_bytes());
        let _ = s.flush();
    }
}

// ===================== 请求分发 =====================

fn handle_request(req: &Value) -> Result<Value, String> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "init" => init(&params),
        "version" => Ok(json!(nebula_engine::VERSION)),
        "ping" => Ok(json!("pong")),
        "set_debug" => {
            DEBUG.store(
                params.get("on").and_then(|v| v.as_bool()).unwrap_or(false),
                Ordering::Relaxed,
            );
            Ok(Value::Null)
        }
        "dic_run" => {
            let path = str_param(&params, "path");
            let content = str_param(&params, "content");
            let trigger = str_param(&params, "trigger");
            let d = NebulaDic::from_text(&path, &content);
            Ok(json!(dic_run(&d, &trigger)))
        }
        "web_dic_run" => {
            let path = str_param(&params, "path");
            let content = str_param(&params, "content");
            run_web(&path, &content).map(|s| json!(s))
        }
        "dic_read_info" => {
            let path = str_param(&params, "path");
            let content = str_param(&params, "content");
            let d = NebulaDic::from_text(&path, &content);
            d.read_info().map_err(|e| e.message)
        }
        "sandbox_scan" => {
            let content = str_param(&params, "content");
            Ok(json!(sandbox::scan(&content)))
        }
        "cloud_serve" => cloud_serve(&params),
        "set_user_cores" => {
            let uid = str_param(&params, "uid").trim().to_string();
            if !uid.is_empty() {
                let cores = params
                    .get("cores")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(1)
                    .clamp(1, 64) as i32;
                let mut m = accts().lock().unwrap();
                let e = m.entry(uid).or_insert(AcctState {
                    cores: 1,
                    vip_expire: 0,
                });
                e.cores = cores;
            }
            Ok(Value::Null)
        }
        "set_user_vip" => {
            let uid = str_param(&params, "uid").trim().to_string();
            if !uid.is_empty() {
                let expire = params.get("expire").and_then(|v| v.as_i64()).unwrap_or(0);
                let mut m = accts().lock().unwrap();
                let e = m.entry(uid).or_insert(AcctState {
                    cores: 1,
                    vip_expire: 0,
                });
                e.vip_expire = expire;
            }
            Ok(Value::Null)
        }
        "account_stats" => {
            let m = accts().lock().unwrap();
            let mut obj = serde_json::Map::new();
            for (k, s) in m.iter() {
                obj.insert(
                    k.clone(),
                    json!({"cores": s.cores, "active": 0, "percent": 0.0, "vipExpire": s.vip_expire}),
                );
            }
            Ok(Value::Object(obj))
        }
        "shutdown" => Ok(Value::Null),
        other => Err(format!("未知方法: {other}")),
    }
}

/// init：注册内置函数、下发数据根目录 / 账号目录布局 / 编译缓存，并注销高危函数。
fn init(params: &Value) -> Result<Value, String> {
    nebula_engine::init();

    if let Some(dir) = params.get("botsRoot").and_then(|v| v.as_str()) {
        if !dir.is_empty() {
            layout::set_app_dir(dir);
        }
    }
    if let Some(al) = params.get("accountLayout") {
        let gs = |k: &str| al.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        layout::set_account_layout(AccountLayout {
            my_dic_dir: gs("myDicDir"),
            my_store_dir: gs("myStoreDir"),
            my_cloud_dir: gs("myCloudDir"),
            database_dir: gs("databaseDir"),
            bot_dic_dir: gs("botDicDir"),
            private_dir: gs("privateDir"),
            site_prefix: gs("sitePrefix"),
        });
    }
    runner::set_dic_cache(Some(
        params
            .get("dicCache")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
    ));
    DEBUG.store(
        params
            .get("debug")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        Ordering::Relaxed,
    );

    // 托管平台不提供终端 / 进程 / 服务器等能力：注销内置高危函数。
    for name in sandbox::BLOCKED {
        nebula_engine::funcs::unregister(name);
    }

    Ok(json!({
        "version": nebula_engine::VERSION,
        "features": ["cpu", "vip"],
    }))
}

// ===================== 网页词库 =====================

/// 执行网页词库（`.wn`）：内容为空时按路径读取，否则写临时文件执行。
fn run_web(path: &str, content: &str) -> Result<String, String> {
    if content.is_empty() {
        if path.is_empty() {
            return Err("缺少网页词库内容与路径".to_string());
        }
        return webdic::run_web_file(path)
            .map(|o| String::from_utf8_lossy(&o.body).into_owned())
            .map_err(|e| e.message);
    }
    let mut tmp = std::env::temp_dir();
    let seq = WEB_SEQ.fetch_add(1, Ordering::Relaxed);
    tmp.push(format!("nebula_web_{}_{}.wn", std::process::id(), seq));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    let path_str = tmp.to_string_lossy().into_owned();
    let out = webdic::run_web_file(&path_str)
        .map(|o| String::from_utf8_lossy(&o.body).into_owned())
        .map_err(|e| e.message);
    let _ = std::fs::remove_file(&tmp);
    out
}

/// 网站词库公开访问：用宿主下发的访问数据构建请求并执行。
fn cloud_serve(params: &Value) -> Result<Value, String> {
    let gs = |k: &str| {
        params
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let file_path = gs("filePath");
    let ext = gs("ext");
    let content = gs("content");
    let web_root = gs("webRoot");
    // 托管平台的 `.n` API 词库统一以 `Main` 为入口；引擎核心默认 `main`，
    // 这里在未显式下发触发词时按平台约定补 `Main`（`.wn` 无触发词，保持原样）。
    let mut trigger = gs("trigger");
    if trigger.trim().is_empty() && ext != ".wn" {
        trigger = "Main".to_string();
    }
    let body = gs("body");
    let access = params.get("access").cloned().unwrap_or(Value::Null);
    let http = build_http_request(&access, &body);

    match webdic::serve_content(&file_path, &ext, &content, &web_root, &trigger, &http) {
        Ok(o) => {
            let mut hmap = serde_json::Map::new();
            for (k, v) in o.headers {
                let e = hmap.entry(k).or_insert_with(|| Value::Array(Vec::new()));
                if let Some(a) = e.as_array_mut() {
                    a.push(Value::String(v));
                }
            }
            Ok(json!({
                "status": o.status,
                "headers": Value::Object(hmap),
                "body": o.body,
            }))
        }
        Err(e) => Err(e.message),
    }
}

/// 用宿主下发的「访问数据」重建引擎 [`HttpRequest`]（字段名与宿主 CloudAccess 对齐）。
fn build_http_request(access: &Value, body: &str) -> HttpRequest {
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
    HttpRequest {
        method,
        path: s("路径"),
        query,
        headers,
        body: body.as_bytes().to_vec(),
        remote_addr: s("IP"),
    }
}

fn str_param(params: &Value, key: &str) -> String {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}
