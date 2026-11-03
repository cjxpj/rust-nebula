//! 面板 WebSocket API：前端 \`frontend/src/api.js\` 使用的 \`{id,type,data}\` 协议。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use nebula::config::{ConfigDoc, Node};
use nebula::model::BuildWarning;
use nebula::ws::{WsConn, WsMessage};
use nebula::{NebulaDic, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};

const BLOCK_VIEW_PREFIX: &str = "block_view/";
const CFG_DIC_KEY: &str = "block_config/当前词库";
const CFG_TABS_KEY: &str = "block_config/打开的标签";
const DEFAULT_DIC: &str = "private/debug.n";

/// 文档示例沙箱：函数名包含这些片段的调用一律拦截。
const DOC_DENY_STEMS: &[&str] = &[
    "文件",
    "目录",
    "路径",
    "网络",
    "访问",
    "请求",
    "下载",
    "上传",
    "邮件",
    "数据库",
    "SQL",
    "终端",
    "Shell",
    "进程",
    "线程",
    "服务器",
    "WS",
    "WebSocket",
    "定时",
    "任务",
    "插件",
    "扩展",
    "注入",
    "执行",
    "设备",
    "通知",
    "剪贴板",
    "浏览器",
    "截图",
    "音频",
    "视频",
    "短信",
    "电话",
    "重启",
    "关机",
    "注册表",
    "FTP",
    "SFTP",
    "SSH",
    "压缩",
    "解压",
    "发送",
    "接收",
    "监听",
    "连接",
    "端口",
    "环境变量",
];

/// 文档示例沙箱：这些函数名本身视为有副作用。
const DOC_DENY_NAMES: &[&str] = &["读", "写", "重命名", "复制粘贴", "系统变量"];

/// 注册面板 WS 路由（默认 \`/nebula\`），可重复调用。
pub fn install() {
    // 本次进程启动时生成快捷登录码，供 start.n 打印 `WebUI：…?key=` 打开即登录。
    nebula::httpd::ensure_quick_token();
    install_at("/nebula");
}

/// 在指定路径注册面板 WS 路由（测试或多面板场景使用）；同一路径只注册一次。
pub fn install_at(path: &str) {
    let path = if path.trim().is_empty() {
        "/nebula"
    } else {
        path.trim()
    };
    let mut set = installed().lock().unwrap_or_else(|e| e.into_inner());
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
    crate::settings::PANEL_PASSWORD
        .map(str::trim)
        .filter(|s| !s.is_empty())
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
            let quick = nebula::httpd::quick_token();
            auth.authed =
                password_matches(expected, given) || (!quick.is_empty() && given == quick);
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
            "data": err("拒绝访问：面板未设置密码时只允许本机访问（在 nebula-launcher/src/settings.rs 设置 PANEL_PASSWORD 后可远程使用）"),
        })
        .to_string();
    }
    let out = if ty == "get_opui" {
        get_opui()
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
        "get_opui" => get_opui(),
        "save_opui" => save_opui(data),
        "generate_quick_token" => generate_quick_token(data),
        "check_opui_key" => json!({ "valid": true }),
        // 左侧导航由 `pkg/管理面板` 监听 `list_plugins` 事件返回（走下方 runtime_bus 兜底）。
        // 旧版前端的插件菜单回退接口：库不再声明菜单，返回空列表。
        "pkg_imported" => json!({ "plugins": [] }),
        "get_sys_status" => collect_sys_status(),
        "check_update" => json!({
            "status": "ok",
            "current": nebula::VERSION,
            "latest": nebula::VERSION,
            "has_update": false,
            "notes": "",
        }),
        "get_update_status" => json!({ "status": "idle" }),
        "get_bg" => get_bg(),
        "save_bg" => save_bg(data),
        "get_dic_config" => get_dic_config(),
        "save_dic_config" => save_dic_config(data),
        "get_yunhu" => get_adapter_config("云湖"),
        "save_yunhu" => save_adapter_config("云湖", data),
        "get_feishu" => get_adapter_config("飞书"),
        "save_feishu" => save_adapter_config("飞书", data),
        "get_secluded" => get_adapter_config("Secluded"),
        "save_secluded" => save_adapter_config("Secluded", data),
        "get_qq_list" => get_qq_list(),
        "save_qq" => save_qq(data),
        "add_qq" => add_qq(),
        "del_qq" => del_qq(data),
        "file_list" => file_list(data),
        "get_dic_list" => get_dic_list(data),
        "dic_info_list" => dic_info_list(data),
        "file_read" => file_read(data),
        "file_image" => file_image(data),
        "file_write" => file_write(data),
        "file_create" => file_create(data),
        "file_delete" => file_delete(data),
        "file_mkdir" => file_mkdir(data),
        "file_rename" => file_rename(data),
        "file_search" => file_search(data),
        "file_copy" => file_copy(data),
        "file_move" => file_move(data),
        "file_upload" => file_upload(data),
        "file_upload_status" => file_upload_status(data),
        "file_upload_chunk" => file_upload_chunk(data),
        "file_upload_merge" => file_upload_merge(data),
        "file_lock_set" => file_lock_set(data),
        "file_lock_remove" => file_lock_remove(data),
        "file_unlock" => file_unlock(data),
        "file_db_tables" => file_db_tables(data),
        "file_db_query" => file_db_query(data),
        "file_db_update_cell" => file_db_update_cell(data),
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
        // 其余类型交给库注册的事件监听（`$事件.监听`），没有监听者再报未知接口。
        other => match nebula::runtime_bus::emit(other, data).into_iter().next() {
            Some(v) => v,
            None => err(format!("未知的接口类型：{other}")),
        },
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
            locked: false,
        });
    }
    entries.sort_by(|a, b| {
        if a.dir != b.dir {
            b.dir.cmp(&a.dir)
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });
    let locks = lock_load();
    for e in &mut entries {
        e.locked = locks.files.contains_key(&lock_norm(&e.path));
    }
    let list: Vec<Json> = entries.iter().map(Entry::to_json).collect();
    let root_name = nebula::layout::app_dir_path()
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    json!({ "entries": list, "root": root_name })
}

/// 词库文件浏览器：只保留子目录与 .n / .wn 文件，供调试 / 定时任务等选库用。
fn get_dic_list(data: &Json) -> Json {
    let mut out = file_list(data);
    if let Some(entries) = out.get_mut("entries").and_then(Json::as_array_mut) {
        entries.retain(|e| {
            e["dir"].as_bool().unwrap_or(false) || {
                let name = e["name"].as_str().unwrap_or("").to_ascii_lowercase();
                name.ends_with(".n") || name.ends_with(".wn")
            }
        });
    }
    out
}

struct Entry {
    name: String,
    path: String,
    dir: bool,
    size: i64,
    mtime: i64,
    locked: bool,
}

impl Entry {
    fn to_json(&self) -> Json {
        json!({
            "name": self.name,
            "path": self.path,
            "dir": self.dir,
            "size": self.size,
            "mtime": self.mtime,
            "locked": self.locked,
        })
    }
}

// ---------------------------------------------------------------------------
// 系统状态 / 面板配置 / 词库调试配置
// ---------------------------------------------------------------------------

const OPUI_CONFIG_KEY: &str = "panel/opui";
const BG_CONFIG_KEY: &str = "panel/bg";
const DIC_DEBUG_CONFIG_KEY: &str = "dic_debug/config";

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// 系统状态：CPU / 内存 / 磁盘实时指标（磁盘 IO 与温度暂不采集，返回 0）。
fn collect_sys_status() -> Json {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let mut sys = sysinfo::System::new();
    sys.refresh_cpu_usage();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    sys.refresh_cpu_usage();
    let cpu_percent = sys.global_cpu_usage() as f64;
    let cores = sys.cpus().len();
    let model = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .unwrap_or_default();
    let mut cpu = json!({ "percent": round1(cpu_percent), "cores": cores });
    if !model.is_empty() {
        cpu["model"] = json!(model);
    }

    sys.refresh_memory();
    let total = sys.total_memory();
    let used = sys.used_memory();
    let free = sys.free_memory();
    let mem_percent = if total > 0 {
        used as f64 / total as f64 * 100.0
    } else {
        0.0
    };
    let mem = json!({
        "total": total,
        "used": used,
        "free": free,
        "percent": round1(mem_percent),
    });

    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut disk = Vec::new();
    for d in disks.list() {
        let total = d.total_space();
        let free = d.available_space();
        let used = total.saturating_sub(free);
        let percent = if total > 0 {
            used as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        disk.push(json!({
            "mount": d.mount_point().to_string_lossy(),
            "fs_type": d.file_system().to_string_lossy(),
            "total": total,
            "used": used,
            "free": free,
            "percent": round1(percent),
        }));
    }

    let hostname = sysinfo::System::host_name().unwrap_or_default();
    let os = sysinfo::System::name().unwrap_or_default();
    let platform = format!(
        "{} {}",
        os,
        sysinfo::System::os_version().unwrap_or_default()
    )
    .trim()
    .to_string();
    let arch = sysinfo::System::cpu_arch().unwrap_or_else(|| std::env::consts::ARCH.to_string());
    let host = json!({
        "hostname": hostname,
        "os": os,
        "platform": platform,
        "arch": arch,
        "uptime": sysinfo::System::uptime(),
    });

    json!({
        "cpu": cpu,
        "mem": mem,
        "disk": disk,
        "disk_io": { "read_rate": 0.0, "write_rate": 0.0, "percent": 0.0 },
        "host": host,
        "overall_load": round1(0.5 * cpu_percent + 0.3 * mem_percent),
        "cpu_temp": 0,
        "app_mount": app_root().to_string_lossy(),
        "run_time": start.elapsed().as_secs() as i64,
        "time": now_secs(),
    })
}

fn globaldb_json(key: &str) -> Option<Json> {
    globaldb_text(key).and_then(|t| serde_json::from_str::<Json>(&t).ok())
}

fn globaldb_set_json(key: &str, v: &Json) -> Result<(), String> {
    nebula::globaldb::set(key, Value::Str(v.to_string())).map_err(|e| e.to_string())
}

fn get_opui() -> Json {
    let saved = globaldb_json(OPUI_CONFIG_KEY).unwrap_or(Json::Null);
    json!({
        "has_password": panel_password().is_some(),
        "version": nebula::VERSION,
        "open": saved.get("open").and_then(Json::as_bool).unwrap_or(true),
        "path": saved.get("path").and_then(Json::as_str).unwrap_or("/nebula"),
        "cors": saved.get("cors").and_then(Json::as_bool).unwrap_or(false),
        "has_quick_token": !nebula::httpd::quick_token().is_empty(),
    })
}

fn save_opui(data: &Json) -> Json {
    let v = json!({
        "open": data.get("open").and_then(Json::as_bool).unwrap_or(true),
        "path": data.get("path").and_then(Json::as_str).unwrap_or("/nebula"),
        "cors": data.get("cors").and_then(Json::as_bool).unwrap_or(false),
    });
    match globaldb_set_json(OPUI_CONFIG_KEY, &v) {
        Ok(_) => json!({ "status": "ok" }),
        Err(e) => err(format!("保存面板配置失败：{e}")),
    }
}

fn generate_quick_token(data: &Json) -> Json {
    if let Some(expected) = panel_password() {
        let given = data
            .get("auth_password")
            .and_then(Json::as_str)
            .unwrap_or("");
        if !password_matches(expected, given) {
            return err("lock_password_invalid");
        }
    }
    nebula::httpd::set_quick_token("");
    let token = nebula::httpd::ensure_quick_token();
    json!({ "token": token })
}

fn get_bg() -> Json {
    globaldb_json(BG_CONFIG_KEY).unwrap_or_else(|| {
        json!({
            "light": { "type": "", "data": "" },
            "dark": { "type": "", "data": "" },
        })
    })
}

fn save_bg(data: &Json) -> Json {
    let v = json!({
        "light": data.get("light").cloned().unwrap_or_else(|| json!({ "type": "", "data": "" })),
        "dark": data.get("dark").cloned().unwrap_or_else(|| json!({ "type": "", "data": "" })),
    });
    match globaldb_set_json(BG_CONFIG_KEY, &v) {
        Ok(_) => json!({ "status": "ok" }),
        Err(e) => err(format!("保存背景失败：{e}")),
    }
}

fn get_dic_config() -> Json {
    globaldb_json(DIC_DEBUG_CONFIG_KEY).unwrap_or_else(|| json!({}))
}

fn save_dic_config(data: &Json) -> Json {
    match globaldb_set_json(DIC_DEBUG_CONFIG_KEY, data) {
        Ok(_) => json!({ "status": "ok" }),
        Err(e) => err(format!("保存运行配置失败：{e}")),
    }
}

// ---------------------------------------------------------------------------
// config.yaml 读写（对接配置 / QQ 实例）
// ---------------------------------------------------------------------------

fn config_path() -> PathBuf {
    app_root().join("private").join("system").join("config.yaml")
}

fn cfg_section<'a>(doc: &'a ConfigDoc, section: &str) -> Option<&'a Node> {
    match &doc.root {
        Node::Map(m) => m.get(section),
        _ => None,
    }
}

fn cfg_value<'a>(doc: &'a ConfigDoc, section: &str, key: &str) -> Option<&'a Node> {
    match cfg_section(doc, section) {
        Some(Node::Map(m)) => m.get(key),
        _ => None,
    }
}

fn cfg_text(doc: &ConfigDoc, section: &str, key: &str, default: &str) -> String {
    cfg_value(doc, section, key)
        .map(Node::as_text)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn cfg_bool(doc: &ConfigDoc, section: &str, key: &str, default: bool) -> bool {
    match cfg_value(doc, section, key) {
        Some(Node::Bool(b)) => *b,
        Some(Node::Str(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        ),
        Some(Node::Int(n)) => *n != 0,
        _ => default,
    }
}

fn cfg_int(doc: &ConfigDoc, section: &str, key: &str, default: i64) -> i64 {
    match cfg_value(doc, section, key) {
        Some(Node::Int(n)) => *n,
        Some(Node::Str(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

fn json_to_node(v: &Json) -> Node {
    match v {
        Json::Null => Node::Null,
        Json::Bool(b) => Node::Bool(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Node::Int(i),
            None => Node::Float(n.as_f64().unwrap_or(0.0)),
        },
        Json::String(s) => Node::Str(s.clone()),
        Json::Array(a) => Node::Seq(a.iter().map(json_to_node).collect()),
        Json::Object(o) => {
            Node::Map(o.iter().map(|(k, v)| (k.clone(), json_to_node(v))).collect())
        }
    }
}

/// 把一组键值写进 config.yaml 的指定节（保留其余节与嵌套结构）。
fn cfg_write_section(section: &str, values: &[(String, Json)]) -> Result<(), String> {
    let path = config_path();
    let mut doc = ConfigDoc::load(&path)?;
    if !matches!(doc.root, Node::Map(_)) {
        doc.root = Node::Map(Default::default());
    }
    let root = match &mut doc.root {
        Node::Map(m) => m,
        _ => unreachable!(),
    };
    let entry = root
        .entry(section.to_string())
        .or_insert_with(|| Node::Map(Default::default()));
    if !matches!(entry, Node::Map(_)) {
        *entry = Node::Map(Default::default());
    }
    if let Node::Map(m) = entry {
        for (k, v) in values {
            m.insert(k.clone(), json_to_node(v));
        }
    }
    let text = nebula::config::yaml_dump(&doc.root, 0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    fs::write(&path, text).map_err(|e| format!("写入配置失败：{e}"))
}

fn cfg_remove_section(section: &str) -> Result<(), String> {
    let path = config_path();
    let mut doc = ConfigDoc::load(&path)?;
    if let Node::Map(m) = &mut doc.root {
        m.shift_remove(section);
    }
    let text = nebula::config::yaml_dump(&doc.root, 0);
    fs::write(&path, text).map_err(|e| format!("写入配置失败：{e}"))
}

fn get_adapter_config(section: &str) -> Json {
    let doc = match ConfigDoc::load(&config_path()) {
        Ok(d) => d,
        Err(e) => return err(format!("读取配置失败：{e}")),
    };
    match section {
        "云湖" => json!({
            "open": cfg_bool(&doc, section, "启用", false),
            "dic": cfg_text(&doc, section, "词库", "private/bot/yunhu/dic.n"),
            "path": cfg_text(&doc, section, "访问路径", "yunhu-bot"),
            "secret": cfg_text(&doc, section, "密钥", ""),
            "debug": cfg_bool(&doc, section, "调试打印", false),
        }),
        "飞书" => json!({
            "open": cfg_bool(&doc, section, "启用", false),
            "dic": cfg_text(&doc, section, "词库", "private/bot/feishu"),
            "path": cfg_text(&doc, section, "访问路径", "feishu-bot"),
            "appid": cfg_text(&doc, section, "APPID", ""),
            "secret": cfg_text(&doc, section, "密钥", ""),
            "debug": cfg_bool(&doc, section, "调试打印", false),
        }),
        "Secluded" => json!({
            "open": cfg_bool(&doc, section, "启用", false),
            "dic": cfg_text(&doc, section, "词库", "private/bot/secluded"),
            "address": cfg_text(&doc, section, "对接地址", ""),
            "token": cfg_text(&doc, section, "令牌", ""),
            "debug": cfg_bool(&doc, section, "调试打印", false),
        }),
        _ => err(format!("未知的对接配置：{section}")),
    }
}

fn save_adapter_config(section: &str, data: &Json) -> Json {
    let text = |k: &str| {
        Json::String(
            data.get(k)
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string(),
        )
    };
    let flag = |k: &str, d: bool| {
        Json::Bool(data.get(k).and_then(Json::as_bool).unwrap_or(d))
    };
    let mut values = vec![
        ("启用".to_string(), flag("open", false)),
        ("词库".to_string(), text("dic")),
        ("调试打印".to_string(), flag("debug", false)),
    ];
    match section {
        "云湖" => {
            values.push(("访问路径".to_string(), text("path")));
            values.push(("密钥".to_string(), text("secret")));
        }
        "飞书" => {
            values.push(("访问路径".to_string(), text("path")));
            values.push(("APPID".to_string(), text("appid")));
            values.push(("密钥".to_string(), text("secret")));
        }
        "Secluded" => {
            values.push(("对接地址".to_string(), text("address")));
            values.push(("令牌".to_string(), text("token")));
        }
        _ => return err(format!("未知的对接配置：{section}")),
    }
    match cfg_write_section(section, &values) {
        Ok(_) => json!({ "status": "ok" }),
        Err(e) => err(e),
    }
}

fn is_qq_section(name: &str) -> bool {
    name == "QQ" || (name.starts_with("QQ") && name.len() > 2)
}

fn qq_section_num(name: &str) -> Option<i64> {
    if name == "QQ" {
        Some(1)
    } else {
        name.strip_prefix("QQ").and_then(|r| r.parse::<i64>().ok())
    }
}

fn qq_sections(doc: &ConfigDoc) -> Vec<String> {
    match &doc.root {
        Node::Map(m) => m.keys().filter(|k| is_qq_section(k)).cloned().collect(),
        _ => Vec::new(),
    }
}

fn get_qq_list() -> Json {
    let doc = match ConfigDoc::load(&config_path()) {
        Ok(d) => d,
        Err(e) => return err(format!("读取配置失败：{e}")),
    };
    let mut names = qq_sections(&doc);
    names.sort_by_key(|n| qq_section_num(n).unwrap_or(i64::MAX));
    let mut instances = Vec::new();
    for name in names {
        let rt = nebula::runtime_bus::bot_status("qq", &name);
        let (connected, bot_name, bot_avatar) = match rt {
            Some(s) => (s.online || s.running, s.nickname, s.avatar),
            None => (false, String::new(), String::new()),
        };
        instances.push(json!({
            "section": name,
            "config": {
                "open": cfg_bool(&doc, &name, "启用", false),
                "dic": cfg_text(&doc, &name, "词库", ""),
                "path": cfg_text(&doc, &name, "访问路径", ""),
                "appid": cfg_text(&doc, &name, "APPID", ""),
                "secret": cfg_text(&doc, &name, "密钥", ""),
                "at_compat": cfg_bool(&doc, &name, "全量艾特兼容", true),
                "filter_slash": cfg_bool(&doc, &name, "过滤开头斜杠", true),
                "debug": cfg_bool(&doc, &name, "调试打印", false),
                "ws": cfg_bool(&doc, &name, "WebSocket", false),
                "ws_intents": cfg_int(&doc, &name, "监听码", 0),
                "remark": cfg_text(&doc, &name, "备注", ""),
                "robot": cfg_text(&doc, &name, "Robot", ""),
                "bot_name": bot_name,
                "bot_avatar": bot_avatar,
                "connected": connected,
            }
        }));
    }
    json!({ "instances": instances })
}

fn save_qq(data: &Json) -> Json {
    let section = {
        let x = s(data, "section");
        if x.is_empty() {
            "QQ".to_string()
        } else {
            x
        }
    };
    let cfgv = data.get("config").cloned().unwrap_or(Json::Null);
    let g = |k: &str| {
        Json::String(
            cfgv.get(k)
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string(),
        )
    };
    let gb = |k: &str, d: bool| Json::Bool(cfgv.get(k).and_then(Json::as_bool).unwrap_or(d));
    let gi = |k: &str| json!(cfgv.get(k).and_then(Json::as_i64).unwrap_or(0));
    let values = vec![
        ("启用".to_string(), gb("open", false)),
        ("词库".to_string(), g("dic")),
        ("访问路径".to_string(), g("path")),
        ("APPID".to_string(), g("appid")),
        ("密钥".to_string(), g("secret")),
        ("全量艾特兼容".to_string(), gb("at_compat", true)),
        ("过滤开头斜杠".to_string(), gb("filter_slash", true)),
        ("调试打印".to_string(), gb("debug", false)),
        ("WebSocket".to_string(), gb("ws", false)),
        ("监听码".to_string(), gi("ws_intents")),
        ("备注".to_string(), g("remark")),
        ("Robot".to_string(), g("robot")),
    ];
    if let Err(e) = cfg_write_section(&section, &values) {
        return err(format!("保存失败：{e}"));
    }
    let cfg_json = json!({
        "open": cfgv.get("open").and_then(Json::as_bool).unwrap_or(false),
        "dic": cfgv.get("dic").and_then(Json::as_str).unwrap_or(""),
        "path": cfgv.get("path").and_then(Json::as_str).unwrap_or(""),
    });
    let _ = nebula::runtime_bus::reload_bot("qq", &cfg_json);
    json!({ "status": "ok" })
}

fn add_qq() -> Json {
    let doc = match ConfigDoc::load(&config_path()) {
        Ok(d) => d,
        Err(e) => return err(format!("读取配置失败：{e}")),
    };
    let mut max_num = 0i64;
    for name in qq_sections(&doc) {
        if let Some(n) = qq_section_num(&name) {
            max_num = max_num.max(n);
        }
    }
    let section = format!("QQ{}", max_num + 1);
    let values = vec![
        ("启用".to_string(), Json::Bool(false)),
        ("词库".to_string(), Json::String(String::new())),
        ("访问路径".to_string(), Json::String(String::new())),
        ("APPID".to_string(), Json::String(String::new())),
        ("密钥".to_string(), Json::String(String::new())),
        ("全量艾特兼容".to_string(), Json::Bool(true)),
        ("过滤开头斜杠".to_string(), Json::Bool(true)),
        ("调试打印".to_string(), Json::Bool(false)),
        ("WebSocket".to_string(), Json::Bool(true)),
        ("监听码".to_string(), json!(0)),
        ("备注".to_string(), Json::String(String::new())),
        ("Robot".to_string(), Json::String(String::new())),
    ];
    if let Err(e) = cfg_write_section(&section, &values) {
        return err(format!("保存失败：{e}"));
    }
    json!({
        "section": section,
        "config": {
            "open": false,
            "dic": "",
            "path": "",
            "appid": "",
            "secret": "",
            "at_compat": true,
            "filter_slash": true,
            "debug": false,
            "ws": true,
            "ws_intents": 0,
            "remark": "",
            "robot": "",
            "bot_name": "",
            "bot_avatar": "",
            "connected": false,
        }
    })
}

fn del_qq(data: &Json) -> Json {
    let section = s(data, "section");
    if section.is_empty() {
        return err("section is empty");
    }
    match cfg_remove_section(&section) {
        Ok(_) => json!({ "status": "ok" }),
        Err(e) => err(format!("删除失败：{e}")),
    }
}

// ---------------------------------------------------------------------------
// 文件管理
// ---------------------------------------------------------------------------

const MAX_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;
const MAX_UPLOAD_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_UPLOAD_CHUNKS: i64 = 8192;
const MAX_CHUNK_BYTES: u64 = 64 * 1024 * 1024;
const UPLOAD_TMP_PREFIX: &str = "nebula_upload_";

#[derive(Clone, Serialize, Deserialize)]
struct LockStore {
    #[serde(default = "lock_default_enabled")]
    enabled: bool,
    #[serde(default)]
    password: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
}

fn lock_default_enabled() -> bool {
    true
}

impl Default for LockStore {
    fn default() -> Self {
        Self {
            enabled: true,
            password: String::new(),
            files: BTreeMap::new(),
        }
    }
}

fn lock_path() -> PathBuf {
    app_root()
        .join("private")
        .join("system")
        .join("filelock.json")
}

fn lock_load() -> LockStore {
    fs::read_to_string(lock_path())
        .ok()
        .and_then(|t| serde_json::from_str::<LockStore>(&t).ok())
        .unwrap_or_default()
}

fn lock_save(store: &LockStore) -> Result<(), String> {
    let path = lock_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())
}

fn lock_norm(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        let seg = if cfg!(windows) {
            seg.trim_end_matches([' ', '.'])
        } else {
            seg
        };
        if !seg.is_empty() {
            segs.push(seg);
        }
    }
    let joined = segs.join("/");
    if cfg!(windows) {
        joined.to_lowercase()
    } else {
        joined
    }
}

fn lock_hash(password: &str) -> String {
    let mut h = Sha256::new();
    h.update(password.as_bytes());
    format!("{:x}", h.finalize())
}

fn unlocked_slot() -> &'static Mutex<HashMap<String, Instant>> {
    static S: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_is_unlocked(path: &str) -> bool {
    let key = lock_norm(path);
    let mut g = unlocked_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match g.get(&key) {
        Some(t) if t.elapsed().as_secs() < 30 * 60 => true,
        Some(_) => {
            g.remove(&key);
            false
        }
        None => false,
    }
}

fn guard_locked(path: &str) -> Option<Json> {
    let store = lock_load();
    if store.files.contains_key(&lock_norm(path)) && !lock_is_unlocked(path) {
        Some(err("file_locked"))
    } else {
        None
    }
}

fn dic_info_list(data: &Json) -> Json {
    let paths: Vec<String> = data
        .get("paths")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut infos = serde_json::Map::new();
    for path in paths {
        let full = match check_dic_path(&path) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let Ok(dic) = NebulaDic::from_file(&full.to_string_lossy()) else {
            continue;
        };
        let Ok(all) = dic.read_info_all() else {
            continue;
        };
        let pick = |k: &str| {
            all.get(k)
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let first = |keys: &[&str]| -> String {
            keys.iter()
                .map(|k| pick(k))
                .find(|v| !v.is_empty())
                .unwrap_or_default()
        };
        let name = pick("名称");
        let desc = pick("描述");
        let price = pick("价格");
        let version = pick("版本");
        let author = pick("作者");
        let intro = first(&["介绍", "简介"]);
        let cover = first(&["背景", "背景图"]);
        let avatar = first(&["头像", "头像图"]);
        if name.is_empty()
            && desc.is_empty()
            && price.is_empty()
            && version.is_empty()
            && author.is_empty()
            && intro.is_empty()
            && cover.is_empty()
            && avatar.is_empty()
        {
            continue;
        }
        infos.insert(
            path,
            json!({
                "name": name,
                "desc": desc,
                "price": price,
                "version": version,
                "author": author,
                "intro": intro,
                "cover": cover,
                "avatar": avatar,
            }),
        );
    }
    json!({ "infos": infos })
}

fn file_read(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    if fs::metadata(&full).map(|m| m.len() > MAX_PREVIEW_BYTES).unwrap_or(false) {
        return err("文件过大，无法在面板内预览");
    }
    let bytes = match fs::read(&full) {
        Ok(d) => d,
        Err(e) => return err(format!("文件读取失败：{e}")),
    };
    let binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
    let mut resp = json!({
        "path": path,
        "size": bytes.len() as i64,
        "binary": binary,
    });
    if !binary {
        resp["content"] = json!(String::from_utf8_lossy(&bytes).to_string());
    }
    resp
}

fn file_image(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    if fs::metadata(&full).map(|m| m.len() > MAX_PREVIEW_BYTES).unwrap_or(false) {
        return err("图片过大，无法在面板内预览");
    }
    let bytes = match fs::read(&full) {
        Ok(d) => d,
        Err(e) => return err(format!("文件读取失败：{e}")),
    };
    let ext = Path::new(&path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    };
    json!({
        "path": path,
        "mime": mime,
        "data": nebula::util::base64_encode(&bytes),
    })
}

fn file_write(data: &Json) -> Json {
    let path = s(data, "path");
    let content = s(data, "content");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    match write_text(&full, &content) {
        Ok(_) => json!({}),
        Err(e) => err(e),
    }
}

fn file_create(data: &Json) -> Json {
    let path = s(data, "path");
    let content = s(data, "content");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    if full.exists() {
        return err("文件已存在");
    }
    match write_text(&full, &content) {
        Ok(_) => json!({}),
        Err(e) => err(e),
    }
}

fn file_mkdir(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if full.exists() {
        return err("已存在同名项");
    }
    match fs::create_dir_all(&full) {
        Ok(_) => json!({}),
        Err(e) => err(format!("创建文件夹失败：{e}")),
    }
}

fn file_delete(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let res = fs::remove_dir_all(&full).or_else(|e| fs::remove_file(&full).map_err(|_| e));
    match res {
        Ok(_) => json!({}),
        Err(e) => err(format!("删除失败：{e}")),
    }
}

fn file_rename(data: &Json) -> Json {
    let path = s(data, "path");
    let old = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let new_name = s(data, "newName").trim().to_string();
    if new_name.is_empty() {
        return err("名称不能为空");
    }
    if new_name == "."
        || new_name == ".."
        || new_name.contains('/')
        || new_name.contains('\\')
    {
        return err("名称不合法");
    }
    if !old.exists() {
        return err("原文件不存在");
    }
    let Some(parent) = old.parent() else {
        return err("重命名失败：无法定位父目录");
    };
    let new = parent.join(&new_name);
    if new.exists() {
        return err("已存在同名项");
    }
    match fs::rename(&old, &new) {
        Ok(_) => json!({}),
        Err(e) => err(format!("重命名失败：{e}")),
    }
}

fn file_search(data: &Json) -> Json {
    let rel = s(data, "path");
    let root = match resolve_rel(&rel) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    let kw = s(data, "keyword").trim().to_string();
    let deep = data.get("deep").and_then(Json::as_bool).unwrap_or(false);
    let use_regex = data.get("regex").and_then(Json::as_bool).unwrap_or(false);
    let compiled = if use_regex && !kw.is_empty() {
        match regex::RegexBuilder::new(&kw).case_insensitive(true).build() {
            Ok(re) => Some(re),
            Err(e) => return err(format!("正则表达式无效：{e}")),
        }
    } else {
        None
    };
    let kw_lower = kw.to_lowercase();
    let matches = |name: &str| -> bool {
        if kw.is_empty() {
            return true;
        }
        if let Some(re) = &compiled {
            return re.is_match(name);
        }
        name.to_lowercase().contains(&kw_lower)
    };
    let mut entries: Vec<Entry> = Vec::new();
    collect_entries(&root, &rel, deep, &matches, &mut entries);
    entries.sort_by(|a, b| {
        if a.dir != b.dir {
            b.dir.cmp(&a.dir)
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });
    let locks = lock_load();
    for e in &mut entries {
        e.locked = locks.files.contains_key(&lock_norm(&e.path));
    }
    let list: Vec<Json> = entries.iter().map(Entry::to_json).collect();
    json!({ "entries": list })
}

fn collect_entries(
    dir: &Path,
    rel_dir: &str,
    deep: bool,
    matches: &dyn Fn(&str) -> bool,
    out: &mut Vec<Entry>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        let Ok(md) = item.metadata() else {
            continue;
        };
        let rel = join_rel(rel_dir, &name);
        if matches(&name) {
            out.push(Entry {
                name: name.clone(),
                path: rel.clone(),
                dir: md.is_dir(),
                size: md.len() as i64,
                mtime: mtime_unix(&md),
                locked: false,
            });
        }
        if deep && md.is_dir() {
            collect_entries(&item.path(), &rel, deep, matches, out);
        }
    }
}

fn file_copy(data: &Json) -> Json {
    copy_or_move(data, false)
}

fn file_move(data: &Json) -> Json {
    copy_or_move(data, true)
}

fn copy_or_move(data: &Json, is_move: bool) -> Json {
    let paths: Vec<String> = data
        .get("paths")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if paths.is_empty() {
        return err("未选择文件");
    }
    let target = s(data, "target");
    let target_dir = match resolve_rel(&target) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Err(e) = fs::create_dir_all(&target_dir) {
        return err(format!("创建目标目录失败：{e}"));
    }
    for p in &paths {
        let src = match check_file_path(p) {
            Ok(v) => v,
            Err(e) => return err(e),
        };
        if let Some(resp) = guard_locked(p) {
            return resp;
        }
        let Some(name) = src.file_name().map(|x| x.to_string_lossy().to_string()) else {
            continue;
        };
        let dst = target_dir.join(&name);
        if dst.exists() {
            return err(format!("目标已存在同名项：{name}"));
        }
        let res = if is_move {
            if src == dst {
                continue;
            }
            fs::rename(&src, &dst)
        } else {
            copy_path(&src, &dst)
        };
        if let Err(e) = res {
            return err(format!("{}失败：{e}", if is_move { "移动" } else { "复制" }));
        }
    }
    json!({})
}

fn copy_path(src: &Path, dst: &Path) -> std::io::Result<()> {
    let md = fs::metadata(src)?;
    if !md.is_dir() {
        fs::copy(src, dst)?;
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        copy_path(&entry.path(), &dst.join(entry.file_name()))?;
    }
    Ok(())
}

fn file_upload(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let raw = match decode_upload(data, "data", MAX_UPLOAD_BYTES) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Some(parent) = full.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err(format!("创建目录失败：{e}"));
        }
    }
    match fs::write(&full, &raw) {
        Ok(_) => json!({}),
        Err(e) => err(format!("文件写入失败：{e}")),
    }
}

fn file_upload_status(data: &Json) -> Json {
    let path = s(data, "path");
    if check_file_path(&path).is_err() {
        return err("文件路径不合法");
    }
    let mut chunks = Vec::new();
    if let Ok(items) = fs::read_dir(upload_tmp_dir(&path)) {
        for e in items.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(rest) = name.strip_prefix("chunk_") {
                if let Ok(idx) = rest.parse::<i64>() {
                    chunks.push(idx);
                }
            }
        }
    }
    chunks.sort_unstable();
    json!({ "chunks": chunks })
}

fn file_upload_chunk(data: &Json) -> Json {
    let path = s(data, "path");
    if check_file_path(&path).is_err() {
        return err("文件路径不合法");
    }
    let index = data.get("index").and_then(Json::as_i64).unwrap_or(-1);
    let total = data.get("total").and_then(Json::as_i64).unwrap_or(0);
    if index < 0 || total <= 0 || index >= total {
        return err("分块参数不合法");
    }
    if total > MAX_UPLOAD_CHUNKS {
        return err("分块总数超出限制");
    }
    let raw = match decode_upload(data, "data", MAX_CHUNK_BYTES) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let tmp_dir = upload_tmp_dir(&path);
    if let Err(e) = fs::create_dir_all(&tmp_dir) {
        return err(format!("创建临时目录失败：{e}"));
    }
    match fs::write(tmp_dir.join(format!("chunk_{index}")), &raw) {
        Ok(_) => json!({}),
        Err(e) => err(format!("分块写入失败：{e}")),
    }
}

fn file_upload_merge(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let total = data.get("total").and_then(Json::as_i64).unwrap_or(0);
    if total <= 0 || total > MAX_UPLOAD_CHUNKS {
        return err("分块总数不合法");
    }
    let tmp_dir = upload_tmp_dir(&path);
    if let Some(parent) = full.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err(format!("创建目录失败：{e}"));
        }
    }
    let merged_path = tmp_dir.join("merged");
    let mut out = match fs::File::create(&merged_path) {
        Ok(f) => f,
        Err(e) => return err(format!("创建临时文件失败：{e}")),
    };
    for idx in 0..total {
        let chunk = tmp_dir.join(format!("chunk_{idx}"));
        let mut f = match fs::File::open(&chunk) {
            Ok(f) => f,
            Err(e) => {
                let _ = fs::remove_file(&merged_path);
                return err(format!("分块 {idx} 缺失或读取失败：{e}"));
            }
        };
        if let Err(e) = std::io::copy(&mut f, &mut out) {
            let _ = fs::remove_file(&merged_path);
            return err(format!("分块 {idx} 合并失败：{e}"));
        }
    }
    drop(out);
    if let Err(e) = fs::rename(&merged_path, &full) {
        let _ = fs::remove_file(&merged_path);
        return err(format!("合并文件失败：{e}"));
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    json!({})
}

fn decode_upload(data: &Json, key: &str, limit: u64) -> Result<Vec<u8>, Json> {
    if let Some(bytes) = data.get("bytes").and_then(Json::as_array) {
        if bytes.len() as u64 > limit {
            return Err(err("上传内容超出大小限制"));
        }
        return Ok(bytes
            .iter()
            .filter_map(|x| x.as_u64().map(|n| (n & 0xff) as u8))
            .collect());
    }
    let raw = s(data, key);
    if raw.len() as u64 / 4 * 3 > limit {
        return Err(err("上传内容超出大小限制"));
    }
    nebula::util::base64_decode(&raw).ok_or_else(|| err("文件内容解码失败"))
}

fn upload_tmp_dir(path: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(path.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    std::env::temp_dir().join(format!("{UPLOAD_TMP_PREFIX}{hex}"))
}

fn file_lock_set(data: &Json) -> Json {
    let path = s(data, "path");
    if check_file_path(&path).is_err() {
        return err("文件路径不合法");
    }
    let password = s(data, "password");
    let mut store = lock_load();
    store.files.insert(lock_norm(&path), lock_hash(&password));
    unlocked_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&lock_norm(&path));
    match lock_save(&store) {
        Ok(_) => json!({}),
        Err(e) => err(format!("保存锁配置失败：{e}")),
    }
}

fn file_lock_remove(data: &Json) -> Json {
    let path = s(data, "path");
    if check_file_path(&path).is_err() {
        return err("文件路径不合法");
    }
    let mut store = lock_load();
    store.files.remove(&lock_norm(&path));
    match lock_save(&store) {
        Ok(_) => json!({}),
        Err(e) => err(format!("保存锁配置失败：{e}")),
    }
}

fn file_unlock(data: &Json) -> Json {
    let path = s(data, "path");
    if check_file_path(&path).is_err() {
        return err("文件路径不合法");
    }
    let store = lock_load();
    let Some(expected) = store.files.get(&lock_norm(&path)) else {
        return json!({});
    };
    if lock_hash(&s(data, "password")) != *expected {
        return err("lock_password_invalid");
    }
    unlocked_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(lock_norm(&path), Instant::now());
    json!({})
}

fn file_db_tables(data: &Json) -> Json {
    let path = s(data, "path");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    match nebula::sqlite_tables(&full.to_string_lossy()) {
        Ok(tables) => {
            let list: Vec<Json> = tables
                .iter()
                .map(|t| json!({ "name": t.name, "type": t.kind, "sql": t.sql }))
                .collect();
            json!({ "tables": list })
        }
        Err(e) => err(e.to_string()),
    }
}

fn file_db_query(data: &Json) -> Json {
    let path = s(data, "path");
    let sql = s(data, "sql");
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    match nebula::sqlite_query(&full.to_string_lossy(), &sql, 0, 0) {
        Ok(q) if q.is_query => json!({
            "columns": q.columns,
            "rows": q.rows,
            "editable": q.editable,
            "table": q.table,
        }),
        Ok(q) => json!({
            "rows_affected": q.rows_affected,
            "last_insert_id": q.last_insert_id,
        }),
        Err(e) => json!({ "error": e.to_string() }),
    }
}

fn file_db_update_cell(data: &Json) -> Json {
    let path = s(data, "path");
    let table = s(data, "table");
    let column = s(data, "column");
    let value = s(data, "value");
    let rowid = data.get("rowid").and_then(Json::as_i64).unwrap_or(0);
    let full = match check_file_path(&path) {
        Ok(p) => p,
        Err(e) => return err(e),
    };
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    match nebula::sqlite_update_cell(
        &full.to_string_lossy(),
        &table,
        &column,
        &value,
        "rowid",
        rowid,
    ) {
        Ok(n) => json!({ "rows_affected": n }),
        Err(e) => err(e.to_string()),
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
    let auto_format = data.get("format").and_then(Json::as_bool).unwrap_or(true);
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
        views.push((t, json!({ "path": path, "size": size, "updatedAt": t })));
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
