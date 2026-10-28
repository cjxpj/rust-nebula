//! 面板 WebSocket API：前端 \`frontend/src/api.js\` 使用的 \`{id,type,data}\` 协议。
//!
//! 旧管理面板插件（nebula-plugin-opui）移除后，积木编程、词库编辑与调试所需的
//! 接口改由宿主直接提供：[\`install\`] 把 \`/nebula\` 注册进进程级 HTTP 路由表，
//! 因此 \`$创建服务器 :8080$\` 创建的服务器会同时承载该 WS 端点，前端连接地址不变。
//!
//! 请求形如 \`{"id":1,"type":"file_list","data":{...}}\`，响应形如
//! \`{"id":1,"data":{...}}\`；失败时 data 为
//! \`{"status":"error","error":"..."}\`，与前端 apiPost 的判定一致。

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::model::BuildWarning;
use nebula::ws::{WsConn, WsMessage};
use nebula::{NebulaDic, Value};
use serde_json::{json, Value as Json};

const BLOCK_VIEW_PREFIX: &str = "block_view/";
const CFG_DIC_KEY: &str = "block_config/当前词库";
const CFG_TABS_KEY: &str = "block_config/打开的标签";
const DEFAULT_DIC: &str = "private/debug.n";

/// 文档示例沙箱：函数名包含这些片段的调用一律拦截。
const DOC_DENY_STEMS: &[&str] = &[
    "文件", "目录", "路径", "网络", "访问", "请求", "下载", "上传", "邮件", "数据库", "SQL",
    "终端", "Shell", "进程", "线程", "服务器", "WS", "WebSocket", "定时", "任务", "插件", "扩展",
    "注入", "执行", "设备", "通知", "剪贴板", "浏览器", "截图", "音频", "视频", "短信", "电话",
    "重启", "关机", "注册表", "FTP", "SFTP", "SSH", "压缩", "解压", "发送", "接收", "监听", "连接",
    "端口", "环境变量",
];

/// 文档示例沙箱：这些函数名本身视为有副作用。
const DOC_DENY_NAMES: &[&str] = &["读", "写", "重命名", "复制粘贴", "设置系统变量"];

/// 注册面板 WS 路由（默认 \`/nebula\`），可重复调用。
pub fn install() {
    install_at("/nebula");
}

/// 在指定路径注册面板 WS 路由（测试或多面板场景使用）；同一路径只注册一次。
pub fn install_at(path: &str) {
    let path = if path.trim().is_empty() {
        "/nebula"
    } else {
        path.trim()
    };
    let mut set = installed()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !set.insert(path.to_string()) {
        return;
    }
    nebula::init();
    nebula::httpd::routes().register_ws(path, Arc::new(serve));
}

fn installed() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 面板口令：只有显式配置时才启用鉴权；未配置时仅允许本机回环访问。
fn panel_password() -> Option<&'static str> {
    static PASSWORD: OnceLock<Option<String>> = OnceLock::new();
    PASSWORD
        .get_or_init(|| {
            std::env::var("NEBULA_PANEL_PASSWORD")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .as_deref()
}

fn is_loopback_remote(remote: &str) -> bool {
    let host = remote.trim();
    // 无端口、无方括号的裸 IPv6（::1）不能被 rsplit_once(':') 正确拆分。
    if host == "::1" || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host)
    };
    host == "::1"
        || host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// 定长比较口令，避免按字节提前返回泄露前缀。
fn password_matches(expected: &str, given: &str) -> bool {
    let a = expected.as_bytes();
    let b = given.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

struct PanelAuth {
    remote: String,
    local: bool,
    authed: bool,
}

/// 单条 WS 连接：逐条处理 JSON 请求，文本帧回复；Ping 回 Pong。
fn serve(mut conn: WsConn, req: &nebula::HttpRequest) {
    let mut auth = PanelAuth {
        remote: req.remote_addr.clone(),
        local: is_loopback_remote(&req.remote_addr),
        authed: false,
    };
    loop {
        match conn.read_message() {
            Ok(Some(WsMessage::Text(text))) => {
                let out = handle_text(&text, &mut auth);
                if conn.send_text(&out).is_err() {
                    break;
                }
            }
            Ok(Some(WsMessage::Ping(payload))) => {
                let _ = conn.send_pong(&payload);
            }
            Ok(Some(WsMessage::Close(_))) | Ok(None) => break,
            Ok(Some(_)) => {}
            Err(_) => break,
        }
    }
}

fn handle_text(text: &str, auth: &mut PanelAuth) -> String {
    let req: Json = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => {
            return json!({
                "id": Json::Null,
                "data": err("请求不是合法的 JSON"),
            })
            .to_string()
        }
    };
    let id = req.get("id").cloned().unwrap_or(Json::Null);
    let ty = req.get("type").and_then(Json::as_str).unwrap_or("");
    let data = req.get("data").cloned().unwrap_or(Json::Null);
    if let Some(expected) = panel_password() {
        if ty == "check_opui_key" {
            let given = data.get("key").and_then(Json::as_str).unwrap_or("");
            auth.authed = password_matches(expected, given);
            let _ = nebula::audit::record(
                "panel.login",
                if auth.authed { "success" } else { "failure" },
                "panel",
                &[
                    ("remote", &auth.remote),
                    ("local", if auth.local { "true" } else { "false" }),
                ],
            );
            return json!({ "id": id, "data": json!({ "valid": auth.authed }) }).to_string();
        }
        if !auth.authed && ty != "get_opui" && ty != "ping" {
            let _ = nebula::audit::record(
                "panel.denied",
                "denied",
                "panel",
                &[("remote", &auth.remote), ("type", ty)],
            );
            return json!({
                "id": id,
                "data": err("未授权：请先输入面板密码"),
            })
            .to_string();
        }
    } else if !auth.local && ty != "get_opui" && ty != "ping" {
        let _ = nebula::audit::record(
            "panel.denied",
            "denied",
            "panel",
            &[("remote", &auth.remote), ("type", ty)],
        );
        return json!({
            "id": id,
            "data": err("拒绝访问：面板未设置密码时只允许本机访问（设置 NEBULA_PANEL_PASSWORD 后可远程使用）"),
        })
        .to_string();
    }
    let out = if ty == "get_opui" {
        json!({ "has_password": panel_password().is_some(), "version": nebula::VERSION })
    } else if ty == "check_opui_key" {
        // 未配置密码时，远程连接已在上面被拒绝；本机校验视为通过。
        auth.authed = true;
        let _ = nebula::audit::record(
            "panel.login",
            "success",
            "panel",
            &[("remote", &auth.remote), ("local", "true")],
        );
        json!({ "valid": true })
    } else {
        dispatch(ty, &data)
    };
    json!({ "id": id, "data": out }).to_string()
}

fn dispatch(ty: &str, data: &Json) -> Json {
    match ty {
        "ping" => json!({ "pong": true }),
        "get_opui" => json!({ "has_password": panel_password().is_some(), "version": nebula::VERSION }),
        "check_opui_key" => json!({ "valid": true }),
        "file_list" => file_list(data),
        "gen_dic_from_blocks" => gen_dic_from_blocks(data),
        "gen_blocks_from_dic" => gen_blocks_from_dic(data),
        "gen_blocks_from_code" => gen_blocks_from_code(data),
        "dic_save_content" => dic_save_content(data),
        "dic_get_content" => dic_get_content(data),
        "dic_format" => dic_format(data),
        "dic_debug_run" => dic_debug_run(data),
        "get_dic_funcs" => get_dic_funcs(),
        "get_block_config" => get_block_config(),
        "save_block_config" => save_block_config(data),
        "get_block_view" => get_block_view(data),
        "save_block_view" => save_block_view(data),
        "list_block_view" => list_block_view(),
        "remove_block_view" => remove_block_view(data),
        "clear_block_view" => clear_block_view(),
        other => err(format!("未知的接口类型：{other}")),
    }
}

// ---------------------------------------------------------------------------
// 积木 ↔ 词库
// ---------------------------------------------------------------------------

fn gen_dic_from_blocks(data: &Json) -> Json {
    let bytes = match serde_json::to_vec(data) {
        Ok(b) => b,
        Err(e) => return err(format!("积木数据序列化失败：{e}")),
    };
    let ir = match nebula::ir_blocks::blocks_to_ir(&bytes) {
        Ok(ir) => ir,
        Err(e) => return err(format!("积木转词库失败：{e}")),
    };
    let code = nebula::format::format_dic(&nebula::ir::ir_to_nebula(&ir));
    json!({ "code": code })
}

fn gen_blocks_from_dic(data: &Json) -> Json {
    let path = s(data, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    let full = match check_dic_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if path.to_lowercase().ends_with(".wn") {
        return json!({ "blocks": nebula::ir_blocks::ir_to_blocks(&nebula::ir::Ir::default()) });
    }
    let text = match fs::read_to_string(&full) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return err(format!("词库读取失败：{e}")),
    };
    let ir = nebula::ir::nebula_to_ir(&text);
    json!({ "blocks": nebula::ir_blocks::ir_to_blocks(&ir) })
}

fn gen_blocks_from_code(data: &Json) -> Json {
    let text = s(data, "content");
    let ir = nebula::ir::nebula_to_ir(&text);
    json!({ "blocks": nebula::ir_blocks::ir_to_blocks(&ir) })
}

// ---------------------------------------------------------------------------
// 词库文件
// ---------------------------------------------------------------------------

fn file_list(data: &Json) -> Json {
    let rel = s(data, "path");
    let root = match resolve_rel(&rel) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    let rd = match fs::read_dir(&root) {
        Ok(rd) => rd,
        Err(e) => return err(format!("读取目录失败：{e}")),
    };
    let mut entries: Vec<Entry> = Vec::new();
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        let md = match item.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        entries.push(Entry {
            name: name.clone(),
            path: join_rel(&rel, &name),
            dir: md.is_dir(),
            size: md.len() as i64,
            mtime: mtime_unix(&md),
        });
    }
    entries.sort_by(|a, b| {
        if a.dir != b.dir {
            b.dir.cmp(&a.dir)
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });
    let list: Vec<Json> = entries.iter().map(Entry::to_json).collect();
    let root_name = nebula::layout::app_dir_path()
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    json!({ "entries": list, "root": root_name })
}

struct Entry {
    name: String,
    path: String,
    dir: bool,
    size: i64,
    mtime: i64,
}

impl Entry {
    fn to_json(&self) -> Json {
        json!({
            "name": self.name,
            "path": self.path,
            "dir": self.dir,
            "size": self.size,
            "mtime": self.mtime,
            "locked": false,
        })
    }
}

fn dic_save_content(data: &Json) -> Json {
    let path = s(data, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    let full = match check_dic_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    let web = path.to_lowercase().ends_with(".wn");
    let mut content = s(data, "content");
    let auto_format = data
        .get("format")
        .and_then(Json::as_bool)
        .unwrap_or(true);
    let mut formatted = false;
    if auto_format {
        let f = if web {
            nebula::format::format_web_dic(&content)
        } else {
            nebula::format::format_dic(&content)
        };
        if f != content {
            content = f;
            formatted = true;
        }
    }
    if let Err(e) = write_text(&full, &content) {
        return err(e);
    }
    let mut resp = json!({ "status": "ok" });
    if formatted {
        resp["content"] = Json::String(content.clone());
    }
    let warnings = if web {
        web_warnings(&path, &full.to_string_lossy())
    } else {
        warnings_json(&check_dic(&path, &content))
    };
    if warnings.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
        resp["warnings"] = warnings;
    }
    resp
}

fn dic_get_content(data: &Json) -> Json {
    let path = s(data, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    let full = match check_dic_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    match fs::read_to_string(&full) {
        Ok(content) => {
            let warnings = if path.to_lowercase().ends_with(".wn") {
                web_warnings(&path, &full.to_string_lossy())
            } else {
                warnings_json(&check_dic(&path, &content))
            };
            json!({ "content": content, "warnings": warnings })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            json!({ "status": "not_found", "error": "词库文件不存在" })
        }
        Err(e) => err(format!("词库读取失败：{e}")),
    }
}

fn dic_format(data: &Json) -> Json {
    let path = s(data, "path");
    let content = s(data, "content");
    let formatted = if path.to_lowercase().ends_with(".wn") {
        nebula::format::format_web_dic(&content)
    } else {
        nebula::format::format_dic(&content)
    };
    let changed = formatted != content;
    json!({ "content": formatted, "changed": changed })
}

fn get_dic_funcs() -> Json {
    let mut seen = HashSet::new();
    let mut cmds = Vec::new();
    for (name, rule) in nebula::funcs::list_funcs() {
        if !seen.insert(name.clone()) {
            continue;
        }
        cmds.push(json!({ "name": name, "no_arg": rule == "0", "rule": rule }));
    }
    for (name, rule) in nebula::imports::auto_import_funcs() {
        if !seen.insert(name.clone()) {
            continue;
        }
        cmds.push(json!({ "name": name, "no_arg": rule == "0", "rule": rule }));
    }
    json!({ "cmds": cmds })
}

// ---------------------------------------------------------------------------
// 积木配置与视图
// ---------------------------------------------------------------------------

fn get_block_config() -> Json {
    let dic = globaldb_text(CFG_DIC_KEY).unwrap_or_else(|| DEFAULT_DIC.to_string());
    let tabs = globaldb_text(CFG_TABS_KEY)
        .and_then(|t| serde_json::from_str::<Json>(&t).ok())
        .unwrap_or_else(|| json!([]));
    json!({ "defaultDic": DEFAULT_DIC, "dic": dic, "tabs": tabs })
}

fn save_block_config(data: &Json) -> Json {
    if !data.is_object() {
        return err("invalid json");
    }
    if let Some(dic) = data.get("dic").and_then(Json::as_str) {
        if let Err(e) = nebula::globaldb::set(CFG_DIC_KEY, Value::Str(dic.to_string())) {
            return err(format!("写入配置文件失败: {e}"));
        }
    }
    if let Some(tabs) = data.get("tabs").and_then(Json::as_array) {
        let items: Vec<String> = tabs
            .iter()
            .filter_map(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        if let Ok(text) = serde_json::to_string(&items) {
            if let Err(e) = nebula::globaldb::set(CFG_TABS_KEY, Value::Str(text)) {
                return err(format!("写入配置文件失败: {e}"));
            }
        }
    }
    json!({})
}

fn get_block_view(data: &Json) -> Json {
    let path = s(data, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    json!({ "view": block_view_get(&path).unwrap_or(Json::Null) })
}

fn save_block_view(data: &Json) -> Json {
    let path = s(data, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    let view = data.get("view").cloned().unwrap_or(Json::Null);
    match block_view_save(&path, &view) {
        Ok(()) => json!({}),
        Err(e) => err(e),
    }
}

fn list_block_view() -> Json {
    let mut views: Vec<(i64, Json)> = Vec::new();
    for key in nebula::globaldb::keys(BLOCK_VIEW_PREFIX) {
        let Some(path) = key.strip_prefix(BLOCK_VIEW_PREFIX) else {
            continue;
        };
        let Some(text) = globaldb_text(&key) else {
            continue;
        };
        let env: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
        let t = env.get("t").and_then(Json::as_i64).unwrap_or(0);
        let size = env.get("s").and_then(Json::as_u64).unwrap_or(0);
        views.push((
            t,
            json!({ "path": path, "size": size, "updatedAt": t }),
        ));
    }
    views.sort_by(|a, b| b.0.cmp(&a.0));
    json!({ "views": views.into_iter().map(|(_, v)| v).collect::<Vec<_>>() })
}

fn remove_block_view(data: &Json) -> Json {
    let path = s(data, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    match nebula::globaldb::delete(&block_view_key(&path)) {
        Ok(()) => json!({}),
        Err(e) => err(e),
    }
}

fn clear_block_view() -> Json {
    let mut removed = 0;
    for key in nebula::globaldb::keys(BLOCK_VIEW_PREFIX) {
        if nebula::globaldb::delete(&key).is_ok() {
            removed += 1;
        }
    }
    json!({ "removed": removed })
}

fn block_view_key(path: &str) -> String {
    format!("{}{}", BLOCK_VIEW_PREFIX, path.replace('\\', "/"))
}

fn block_view_save(path: &str, view: &Json) -> Result<(), String> {
    let raw = view.to_string();
    let env = json!({
        "v": view,
        "t": now_secs(),
        "s": raw.len(),
    });
    nebula::globaldb::set(&block_view_key(path), Value::Str(env.to_string()))
}

fn block_view_get(path: &str) -> Option<Json> {
    let text = globaldb_text(&block_view_key(path))?;
    let env: Json = serde_json::from_str(&text).ok()?;
    env.get("v").cloned()
}

// ---------------------------------------------------------------------------
// 调试运行
// ---------------------------------------------------------------------------

fn dic_debug_run(data: &Json) -> Json {
    let path = s(data, "path");
    let trigger = s(data, "trigger");
    let timeout = data.get("timeout").and_then(Json::as_i64).unwrap_or(0);
    let doc_sandbox = data
        .get("docSandbox")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    let inline = data
        .get("content")
        .and_then(Json::as_str)
        .map(|s| s.to_string());
    let inline_mode = inline.is_some();

    if !inline_mode {
        if path.is_empty() {
            return err("词库路径不能为空");
        }
        if let Err(e) = check_dic_path(&path) {
            return err(e);
        }
    }

    let vars: Vec<(String, String)> = data
        .get("g")
        .and_then(Json::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default();

    let mut timeout_ms = if timeout > 0 {
        (timeout as u64) * 1000
    } else {
        0
    };
    if doc_sandbox && (timeout_ms == 0 || timeout_ms > 5000) {
        timeout_ms = 5000;
    }

    if !inline_mode && path.to_lowercase().ends_with(".wn") {
        return web_debug_run(&path, timeout_ms);
    }

    let rel = if path.is_empty() {
        "private/doc_example.n"
    } else {
        path.as_str()
    };
    let full = match resolve_rel(rel) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    let full_str = full.to_string_lossy().to_string();
    let content = match inline {
        Some(text) => text,
        None => match fs::read_to_string(&full) {
            Ok(text) => text,
            Err(e) => return err(format!("词库加载失败: {e}")),
        },
    };
    if doc_sandbox {
        let blocked = doc_sandbox_blocked(&content);
        if !blocked.is_empty() {
            return json!({
                "output": "",
                "timedOut": false,
                "segments": [],
                "compileError": format!(
                    "文档示例沙箱模式已拦截可能产生副作用的调用：{}（仅允许纯计算类函数）",
                    blocked.join("、")
                ),
                "hit": true,
            });
        }
    }

    let dic = if inline_mode {
        NebulaDic::from_text(&full_str, &content)
    } else {
        match NebulaDic::from_file(&full_str) {
            Ok(d) => d,
            Err(e) => return err(format!("词库加载失败: {e}")),
        }
    };

    if dic.data.warnings.iter().any(|w| w.level == "error") {
        return json!({
            "output": "",
            "timedOut": false,
            "segments": [],
            "warnings": warnings_json(&dic.data.warnings),
            "compileError": "编译存在错误，无法运行",
        });
    }

    for (k, v) in &vars {
        dic.val.root().set(k, Value::Str(v.clone()));
    }

    let _ = nebula::httpd::take_response_headers();
    let arc = Arc::new(dic);
    let outcome = nebula::dic_run_timeout(&arc, &trigger, timeout_ms);
    let resp_headers: Vec<Json> = nebula::httpd::take_response_headers()
        .into_iter()
        .map(|(k, v)| json!({ "key": k, "value": v }))
        .collect();

    let output = outcome.output;
    let segments = nebula::output_segments::parse(&output);
    let mut resp = json!({
        "output": output,
        "timedOut": outcome.timed_out,
        "segments": segments,
        "respStatus": "200",
        "respHeaders": resp_headers,
        "hit": !outcome.fell_back,
    });

    let mut warnings = warnings_json(&arc.data.warnings);
    if outcome.fell_back && !doc_sandbox && !inline_mode {
        if let Some(arr) = warnings.as_array_mut() {
            arr.push(json!({
                "line": 0,
                "file": "",
                "text": nebula::dic_debug::trigger_miss_warning(&trigger),
                "level": "warning",
            }));
        }
    }
    if warnings.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
        resp["warnings"] = warnings;
    }
    if let Some(n) = error_line(&output) {
        resp["errorLine"] = json!(n);
    }
    resp
}

fn web_debug_run(path: &str, timeout_ms: u64) -> Json {
    let full = match check_dic_path(path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    let full_str = full.to_string_lossy().to_string();
    let warnings = web_warnings(path, &full_str);
    let run = if timeout_ms == 0 {
        nebula::dic_debug::web_local_render(&full_str)
    } else {
        web_render_timeout(full_str.clone(), timeout_ms)
    };
    match run {
        Ok((status, _content_type, body)) => {
            let output = String::from_utf8_lossy(&body).into_owned();
            let segments = nebula::output_segments::parse(&output);
            json!({
                "path": path,
                "output": output,
                "warnings": warnings,
                "timedOut": false,
                "segments": segments,
                "webDic": true,
                "respStatus": status.to_string(),
                "respHeaders": [],
                "scriptBlockCount": 0,
                "templateKeys": [],
                "renderNote": "",
            })
        }
        Err(e) if e.contains("超时") => json!({
            "path": path,
            "output": "",
            "warnings": warnings,
            "timedOut": true,
            "segments": [],
            "webDic": true,
            "respStatus": "200",
            "respHeaders": [],
            "scriptBlockCount": 0,
            "templateKeys": [],
            "renderNote": "",
        }),
        Err(e) => err(format!("词库加载失败: {e}")),
    }
}

fn web_render_timeout(path: String, timeout_ms: u64) -> Result<(u16, String, Vec<u8>), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(nebula::dic_debug::web_local_render(&path));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(r) => r,
        Err(_) => Err("执行超时".to_string()),
    }
}

fn doc_sandbox_blocked(text: &str) -> Vec<String> {
    let mut hit: BTreeSet<String> = nebula::sandbox::scan(text).into_iter().collect();
    for line in text.split('\n') {
        let line = match line.find("//") {
            Some(i) => &line[..i],
            None => line,
        };
        let mut rest = line;
        while let Some(start) = rest.find('$') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('$') else {
                break;
            };
            let name = &after[..end];
            if !name.is_empty()
                && !name.chars().any(char::is_whitespace)
                && (DOC_DENY_NAMES.contains(&name)
                    || DOC_DENY_STEMS.iter().any(|s| name.contains(s)))
            {
                hit.insert(name.to_string());
            }
            rest = &after[end + 1..];
        }
    }
    hit.into_iter().collect()
}

fn error_line(output: &str) -> Option<i64> {
    let start = output.find("(line:")?;
    let rest = &output[start + 6..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok().filter(|n| *n > 0)
}

// ---------------------------------------------------------------------------
// 通用助手
// ---------------------------------------------------------------------------

fn s(data: &Json, key: &str) -> String {
    data.get(key)
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string()
}

fn err(msg: impl Into<String>) -> Json {
    json!({ "status": "error", "error": msg.into() })
}

fn warnings_json(ws: &[BuildWarning]) -> Json {
    Json::Array(
        ws.iter()
            .map(|w| {
                json!({
                    "code": w.code,
                    "line": w.line,
                    "column": w.column,
                    "file": w.file,
                    "text": w.text,
                    "level": w.level,
                })
            })
            .collect(),
    )
}

fn web_warnings(path: &str, full: &str) -> Json {
    Json::Array(
        nebula::dic_debug::web_check(full)
            .iter()
            .map(|w| {
                let line = w
                    .strip_prefix("第 ")
                    .and_then(|r| r.split(" 行").next())
                    .and_then(|n| n.trim().parse::<i64>().ok())
                    .unwrap_or(0);
                json!({ "line": line, "file": path, "text": w, "level": "warning" })
            })
            .collect(),
    )
}

fn check_dic(path: &str, text: &str) -> Vec<BuildWarning> {
    nebula::runner::check_dic(path, text).unwrap_or_default()
}

fn app_root() -> PathBuf {
    nebula::layout::app_dir_path()
}

/// 空路径表示应用根目录；其余按应用目录内的相对路径解析并拒绝越界。
fn resolve_rel(rel: &str) -> Result<PathBuf, String> {
    let raw = rel.trim();
    if raw.is_empty() {
        return Ok(app_root());
    }
    let norm = raw.replace('\\', "/");
    if norm.starts_with('/') || norm.contains("..") || norm.contains(':') {
        return Err("路径不合法".to_string());
    }
    Ok(app_root().join(norm))
}

fn check_file_path(path: &str) -> Result<PathBuf, String> {
    if path.trim().is_empty() {
        return Err("路径不能为空".to_string());
    }
    resolve_rel(path)
}

fn check_dic_path(path: &str) -> Result<PathBuf, String> {
    let full = check_file_path(path)?;
    let lower = path.trim().to_lowercase();
    if !(lower.ends_with(".n") || lower.ends_with(".wn")) {
        return Err("词库路径不合法".to_string());
    }
    Ok(full)
}

fn write_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    fs::write(path, text).map_err(|e| format!("文件写入失败：{e}"))
}

fn join_rel(dir: &str, name: &str) -> String {
    let d = dir.trim().replace('\\', "/");
    let d = d.trim_end_matches('/');
    if d.is_empty() {
        name.to_string()
    } else {
        format!("{d}/{name}")
    }
}

fn mtime_unix(md: &fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn globaldb_text(key: &str) -> Option<String> {
    nebula::globaldb::get(key).map(|v| match v {
        Value::Str(s) => s,
        other => nebula::globaldb::value_to_text(&other),
    })
}
