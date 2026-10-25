//! 杂项域。
//!
//! 覆盖：管理面板鉴权 / 登录事件通知 / 机器人面板聚合 / 组件安装卸载 / 在线更新 / 开机自启 /
//! API 注册表自省 / SQLite 浏览（占位）。
//!
//!   - 鉴权对齐 Go 版：面板密码与快捷登录码的 bcrypt 哈希都写入全局数据库
//!     `<数据目录>/database/data.db` 的 `opui_auth` 表（键 `password` / `quick_token`），
//!     值为**裸哈希文本**（不带引擎键值表的类型标签），与 Go 版逐字节互通；
//!     快捷登录码明文只驻内存，用于启动时打印 `WebUI：…?key=`。
//!   - 配置读写：本文件内置覆盖扁平
//!     「节 → 键 → 值」结构的最小 YAML 读写，与本仓库 `builtins/config.rs` 语义一致。
//!   - OPUI WebSocket 广播经引擎 `runtime_bus` 下发；运行中机器人的重配置/移除/沙箱/调试经
//!     `runtime_bus` 机器人注册表驱动；在线更新与面板卸载的自替换重启、开机自启按平台实现。

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use once_cell::sync::Lazy;
use serde_json::{json, Map, Value};

use nebula_engine::runtime_bus;
use nebula_engine::util::random_string;
use nebula_engine::{globaldb, ApiRequest, ApiResponse, OpuiRegistry, PluginContext};

use crate::common::{app_dir, b, data_dir, err, ok, reg, s};

/// 随机串字符集。
const CHARSET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

// ===================== 配置读写（统一走 crate::config） =====================

fn load_config() -> Value {
    crate::config::read_value()
}

fn save_config(root: &Value) -> Result<(), String> {
    crate::config::write_value(root)
}

fn sec_map<'a>(root: &'a Value, sec: &str) -> Option<&'a Map<String, Value>> {
    root.get(sec).and_then(|v| v.as_object())
}

fn cfg_str(root: &Value, sec: &str, key: &str) -> String {
    sec_map(root, sec)
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn parse_bool(s: &str, def: bool) -> bool {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" => true,
        "0" | "false" | "f" | "no" => false,
        _ => def,
    }
}

fn cfg_bool(root: &Value, sec: &str, key: &str, def: bool) -> bool {
    match sec_map(root, sec)
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
    {
        Some(v) => parse_bool(v, def),
        None => def,
    }
}

fn cfg_int(root: &Value, sec: &str, key: &str, def: i64) -> i64 {
    sec_map(root, sec)
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(def)
}

fn cfg_set(root: &mut Value, sec: &str, key: &str, value: &str) {
    if !root.is_object() {
        *root = Value::Object(Map::new());
    }
    let obj = root.as_object_mut().unwrap();
    let entry = obj
        .entry(sec.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry
        .as_object_mut()
        .unwrap()
        .insert(key.to_string(), Value::String(value.to_string()));
}

fn cfg_del_section(root: &mut Value, sec: &str) {
    if let Some(o) = root.as_object_mut() {
        o.remove(sec);
    }
}

fn cfg_sections(root: &Value) -> Vec<String> {
    root.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

// ===================== QQ 节名辅助 =====================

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

fn sort_sections(mut v: Vec<String>) -> Vec<String> {
    v.sort_by(|a, b| match (qq_section_num(a), qq_section_num(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        _ => a.cmp(b),
    });
    v
}

fn load_qq_bot_info_cache(dic: &str) -> Option<(String, String)> {
    if dic.is_empty() {
        return None;
    }
    let mut p = PathBuf::from(dic);
    if !p.is_absolute() {
        p = app_dir().join(dic);
    }
    p = p.join("botinfo.json");
    let text = fs::read_to_string(p).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let u = v
        .get("username")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let a = v
        .get("avatar")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    Some((u, a))
}

/// 从引擎 `runtime_bus` 取机器人运行期状态：优先按 `account` 精确匹配，否则取该平台首个。
fn bot_rt(platform: &str, account: &str) -> Option<runtime_bus::BotStatus> {
    let all = runtime_bus::bot_statuses();
    if account.is_empty() {
        // 未指定账号：取该平台任意一个实例（单账号平台，如 NapCat / 飞书）。
        return all.into_iter().find(|s| s.platform == platform);
    }
    // 指定账号：按 `(平台, 账号)` **精确匹配**，不回落——避免多账号（QQ / QQ2 / …）显示为同一实例。
    all.into_iter()
        .find(|s| s.platform == platform && s.account == account)
}

// ===================== 鉴权（bcrypt + 全局数据库） =====================
//
// 对齐 Go 版（`server/opui_auth.go`）：密码与快捷登录码的 bcrypt 哈希都存全局数据库的
// `opui_auth` 表，共用同一个 `data.db`；表结构、键名、裸文本值格式与 Go 版完全一致，
// 故两个版本可互相读写对方设置的密码/快捷码。

/// 面板鉴权表名（对齐 Go 版）。
const OPUI_AUTH_TABLE: &str = "opui_auth";
/// 登录密码哈希在 `opui_auth` 表中的键。
const OPUI_PASSWORD_KEY: &str = "password";
/// 快捷登录码哈希在 `opui_auth` 表中的键。
const OPUI_QUICK_TOKEN_KEY: &str = "quick_token";
/// bcrypt 代价因子（对齐 Go 的 `bcrypt.DefaultCost`）。
const OPUI_BCRYPT_COST: u32 = 10;

/// 建表（幂等）：与全局库其它表同结构 `key/data/updated_at`。
fn opui_auth_table() -> Result<(), String> {
    globaldb::execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)",
        OPUI_AUTH_TABLE
    ))
}

/// 读 `opui_auth` 中的裸文本值：键不存在返回 `Ok(None)`，数据库异常返回 `Err`。
fn opui_auth_get(key: &str) -> Result<Option<String>, String> {
    opui_auth_table()?;
    let row = globaldb::query_row(
        &format!("SELECT data FROM \"{}\" WHERE key = ?1", OPUI_AUTH_TABLE),
        &[globaldb::SqlParam::text(key)],
    )?;
    let text = row
        .and_then(|r| r.into_iter().next())
        .map(|v| v.as_str())
        .unwrap_or_default();
    let t = text.trim().to_string();
    Ok(if t.is_empty() { None } else { Some(t) })
}

/// 写 `opui_auth`（裸文本 upsert，与 Go 版同 SQL）。
fn opui_auth_set(key: &str, value: &str) -> Result<(), String> {
    opui_auth_table()?;
    globaldb::exec(
        &format!(
            "INSERT INTO \"{}\" (key, data, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(key) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
            OPUI_AUTH_TABLE
        ),
        &[
            globaldb::SqlParam::text(key),
            globaldb::SqlParam::text(value),
            globaldb::SqlParam::int(chrono::Local::now().timestamp()),
        ],
    )
    .map(|_| ())
}

/// bcrypt 哈希（超 72 字节报错，与 Go 的 `GenerateFromPassword` 行为一致）。
fn bcrypt_hash(plain: &str) -> Result<String, String> {
    bcrypt::non_truncating_hash(plain, OPUI_BCRYPT_COST).map_err(|e| e.to_string())
}

/// bcrypt 校验（哈希非法、密码过长一律视为不匹配）。
fn bcrypt_verify(plain: &str, hash: &str) -> bool {
    bcrypt::non_truncating_verify(plain, hash).unwrap_or(false)
}

/// 供文件锁复用：bcrypt 哈希。
pub(crate) fn hash_password(plain: &str) -> Result<String, String> {
    bcrypt_hash(plain)
}

/// 供文件锁复用：bcrypt 校验。
pub(crate) fn verify_password_hash(plain: &str, hash: &str) -> bool {
    bcrypt_verify(plain, hash)
}

/// 供文件锁回退校验面板登录密码。
///
/// 未设置面板登录密码时**直接拒绝**：否则任意非空密码都能解锁，
/// 文件锁形同虚设（此时应先设置锁密码或面板密码）。
pub(crate) fn verify_panel_password(plain: &str) -> bool {
    if plain.is_empty() || !opui_has_password() {
        return false;
    }
    opui_verify_password(plain).unwrap_or(false)
}

/// 是否已设置面板登录密码（供文件锁判断回退策略是否可用）。
pub(crate) fn has_panel_password() -> bool {
    opui_has_password()
}

/// 读登录密码哈希：`Ok(None)` = 未设置；`Err` = 数据库异常（调用方应拒绝访问）。
fn opui_password_hash() -> Result<Option<String>, String> {
    opui_auth_get(OPUI_PASSWORD_KEY)
}

fn opui_set_password(pw: &str) -> Result<(), String> {
    opui_auth_set(OPUI_PASSWORD_KEY, &bcrypt_hash(pw)?)?;
    invalidate_panel_auth_cache();
    Ok(())
}

/// 是否已设置登录密码。
///
/// 数据库异常按「已设置」处理（fail-closed）：读不到鉴权表时宁可要求登录，也不能把面板放开。
fn opui_has_password() -> bool {
    !matches!(opui_password_hash(), Ok(None))
}

/// 「面板是否需要登录」的短时缓存（每条 WS 消息都会判断，避免每次都查数据库）。
static PANEL_AUTH_CACHE: Lazy<Mutex<Option<(Instant, bool)>>> = Lazy::new(|| Mutex::new(None));

fn invalidate_panel_auth_cache() {
    *PANEL_AUTH_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 面板是否需要登录：设置过登录密码或快捷登录码。都没有时为「开放面板」。
pub(crate) fn panel_auth_required() -> bool {
    let mut c = PANEL_AUTH_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, v)) = *c {
        if t.elapsed() < Duration::from_secs(2) {
            return v;
        }
    }
    let v = opui_has_password() || opui_has_quick_token();
    *c = Some((Instant::now(), v));
    v
}

/// 校验登录密码：未设置密码返回 true（放行）；数据库异常返回 Err。
fn opui_verify_password(pw: &str) -> Result<bool, String> {
    match opui_password_hash()? {
        None => Ok(true),
        Some(hash) => Ok(!pw.is_empty() && bcrypt_verify(pw, &hash)),
    }
}

fn opui_set_quick_token(token: &str) -> Result<(), String> {
    opui_auth_set(OPUI_QUICK_TOKEN_KEY, &bcrypt_hash(token)?)?;
    invalidate_panel_auth_cache();
    Ok(())
}

/// 是否已设置快捷登录码。
///
/// 数据库异常按「已设置」处理（fail-closed），与 [`opui_has_password`] 一致。
fn opui_has_quick_token() -> bool {
    !matches!(opui_auth_get(OPUI_QUICK_TOKEN_KEY), Ok(None))
}

fn opui_verify_quick_token(token: &str) -> Result<bool, String> {
    if token.is_empty() {
        return Ok(false);
    }
    match opui_auth_get(OPUI_QUICK_TOKEN_KEY)? {
        None => Ok(false),
        Some(hash) => Ok(bcrypt_verify(token, &hash)),
    }
}

/// 先匹配登录密码，再匹配快捷登录码。
fn opui_verify_key(key: &str) -> Result<bool, String> {
    if opui_verify_password(key)? {
        return Ok(true);
    }
    opui_verify_quick_token(key)
}

// ---------- 登录失败限流（按来源 IP） ----------

/// 窗口内允许的登录失败次数。
const LOGIN_MAX_FAILS: u32 = 10;
/// 登录失败计数窗口。
const LOGIN_FAIL_WINDOW: Duration = Duration::from_secs(5 * 60);

static LOGIN_FAILS: Lazy<Mutex<HashMap<String, (u32, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// 该来源是否因连续登录失败被临时限流。
fn login_throttled(ip: &str) -> bool {
    let mut m = LOGIN_FAILS.lock().unwrap_or_else(|e| e.into_inner());
    match m.get(ip) {
        Some((n, first)) if first.elapsed() < LOGIN_FAIL_WINDOW => *n >= LOGIN_MAX_FAILS,
        Some(_) => {
            m.remove(ip);
            false
        }
        None => false,
    }
}

fn login_record_failure(ip: &str) {
    let mut m = LOGIN_FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let e = m.entry(ip.to_string()).or_insert((0, Instant::now()));
    if e.1.elapsed() >= LOGIN_FAIL_WINDOW {
        *e = (1, Instant::now());
    } else {
        e.0 = e.0.saturating_add(1);
    }
}

fn login_clear(ip: &str) {
    LOGIN_FAILS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(ip);
}

/// 二次验证当前登录密码（不匹配快捷登录码）。
fn opui_verify_auth_password(pw: &str) -> bool {
    if pw.is_empty() {
        return false;
    }
    opui_verify_password(pw).unwrap_or(false)
}

/// 生成新的快捷登录码：bcrypt 哈希入库 + 明文同步到引擎（供 WebUI 地址拼 `?key=`）。
fn ensure_opui_quick_token() -> String {
    let token = random_string(CHARSET, 32);
    if token.is_empty() {
        return String::new();
    }
    if opui_set_quick_token(&token).is_err() {
        return String::new();
    }
    // 同步到引擎侧：使 `$插件变量 opui.核心服务器$` 打印的 WebUI 链接（`?key=`）与本模块校验一致。
    nebula_engine::httpd::set_quick_token(&token);
    token
}

// ===================== 登录事件 / 安全信息 =====================

static LOGIN_EVENTS: Lazy<Mutex<Vec<Value>>> = Lazy::new(|| Mutex::new(Vec::new()));
static SERVER_START_STR: Lazy<String> =
    Lazy::new(|| chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
static SERVER_START_INSTANT: Lazy<Instant> = Lazy::new(Instant::now);

fn add_login_event(event_type: &str, detail: &str, ip: &str) {
    let time = chrono::Local::now().format("%m-%d %H:%M:%S").to_string();
    let mut list = LOGIN_EVENTS.lock().unwrap();
    list.push(json!({
        "time": time,
        "type": event_type,
        "detail": detail,
        "ip": ip,
    }));
    if list.len() > 50 {
        let n = list.len() - 50;
        list.drain(0..n);
    }
    // 广播 login_event 由 opui 插件 WS 层负责：它持有连接上下文并可用
    // `with_broadcast_exclude` 排除发起者自己。
    // 本模块仅有事件记录职责，若在此再广播会造成重复且无法排除发起连接。
}

fn format_duration(d: Duration) -> String {
    if d < Duration::from_secs(60) {
        return "刚刚启动".to_string();
    }
    let total_min = d.as_secs() / 60;
    let h = total_min / 60;
    let m = total_min % 60;
    if h > 0 {
        format!("{}小时{}分钟", h, m)
    } else {
        format!("{}分钟", m)
    }
}

// ===================== 安装任务管理（异步） =====================

struct InstallTask {
    component: String,
    state: Mutex<InstallState>,
    cancelled: AtomicBool,
}

struct InstallState {
    status: String,
    output: Vec<String>,
    error: String,
    progress: f64,
}

static INSTALL_TASKS: Lazy<Mutex<HashMap<String, Arc<InstallTask>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static TASK_SEQ: AtomicU64 = AtomicU64::new(0);

fn new_task_id() -> String {
    let seq = TASK_SEQ.fetch_add(1, Ordering::SeqCst);
    format!("{}{}", chrono::Local::now().timestamp_millis(), seq)
}

fn task_push(task: &Arc<InstallTask>, msg: &str) {
    task.state.lock().unwrap().output.push(msg.to_string());
}

fn find_running_task(component: &str) -> Option<String> {
    let tasks = INSTALL_TASKS.lock().unwrap();
    for (id, t) in tasks.iter() {
        if t.component == component && t.state.lock().unwrap().status == "running" {
            return Some(id.clone());
        }
    }
    None
}

fn spawn_install(
    component: &str,
    urls: Vec<String>,
    dest: PathBuf,
    label: &'static str,
    qq: &str,
) -> String {
    let id = new_task_id();
    let task = Arc::new(InstallTask {
        component: component.to_string(),
        state: Mutex::new(InstallState {
            status: "running".to_string(),
            output: Vec::new(),
            error: String::new(),
            progress: 0.0,
        }),
        cancelled: AtomicBool::new(false),
    });
    INSTALL_TASKS
        .lock()
        .unwrap()
        .insert(id.clone(), task.clone());

    let id_for_cleanup = id.clone();
    let qq = qq.to_string();
    std::thread::spawn(move || {
        let res = run_install(&task, &urls, &dest, label, &qq);
        {
            let mut st = task.state.lock().unwrap();
            if task.cancelled.load(Ordering::SeqCst) {
                st.status = "cancelled".to_string();
                st.error = "用户取消".to_string();
            } else if let Err(e) = res {
                st.status = "failed".to_string();
                st.error = e;
            } else {
                st.status = "completed".to_string();
                st.progress = 100.0;
            }
        }
        // 3 分钟后自动清理，给前端足够时间轮询到最终状态。
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(180));
            INSTALL_TASKS.lock().unwrap().remove(&id_for_cleanup);
        });
    });
    id
}

fn run_install(
    task: &Arc<InstallTask>,
    urls: &[String],
    dest: &Path,
    label: &str,
    qq: &str,
) -> Result<(), String> {
    task_push(task, &format!("正在下载 {} ...", label));
    let tmp_dir = data_dir().join("temp");
    fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let zip_path = tmp_dir.join(format!("{}.zip", label));

    let mut last_err = String::new();
    let mut downloaded = false;
    for u in urls {
        if task.cancelled.load(Ordering::SeqCst) {
            return Ok(());
        }
        match download_file(u, &zip_path, task) {
            Ok(()) => {
                downloaded = true;
                break;
            }
            Err(e) => last_err = e,
        }
    }
    if !downloaded {
        return Err(format!("下载失败: {}", last_err));
    }

    task_push(task, "下载完成，正在解压...");
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    extract_zip(&zip_path, dest)?;
    let _ = fs::remove_file(&zip_path);
    task_push(
        task,
        &format!("✅ {} 安装成功，路径：{}", label, dest.display()),
    );

    // NapCat 安装完成后按其 QQ 号初始化 onebot11 配置模板。
    if task.component == "napcat_bot" && !qq.is_empty() {
        write_napcat_config(qq, task)?;
    }
    Ok(())
}

/// NapCat 机器人配置模板（落盘于 `private/bot/napcat/onebot11_<qq>.json`）。
///
/// `httpServers[0].token` 与 `httpClients[0].token` 各自随机生成；客户端上报地址指向核心服务器。
fn write_napcat_config(qq: &str, task: &Arc<InstallTask>) -> Result<(), String> {
    task_push(task, "正在初始化 NapCat 配置文件 ...");
    let server_token = rand_token(16);
    let client_token = rand_token(16);

    // 客户端上报地址：优先核心服务器地址（`127.0.0.1:<端口>`），否则回退 127.0.0.1:8080。
    let host = nebula_engine::httpd::core_server()
        .map(|s| s.addr())
        .map(|a| {
            a.rsplit_once(':')
                .map(|(_, p)| p.to_string())
                .unwrap_or_default()
        })
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "8080".to_string());
    let report_url = format!("http://127.0.0.1:{}/napcat", host);

    let cfg = json!({
        "network": {
            "httpServers": [{
                "enable": true,
                "name": "msg",
                "host": "127.0.0.1",
                "port": 3000,
                "enableCors": true,
                "enableWebsocket": false,
                "messagePostFormat": "array",
                "token": server_token,
                "debug": false,
            }],
            "httpSseServers": [],
            "httpClients": [{
                "enable": true,
                "name": "nebula",
                "url": report_url,
                "reportSelfMessage": false,
                "messagePostFormat": "array",
                "token": client_token,
                "debug": false,
            }],
            "websocketServers": [],
            "websocketClients": [],
            "plugins": [],
        },
        "musicSignUrl": "",
        "enableLocalFile2Url": false,
        "parseMultMsg": false,
    });

    let dir = app_dir().join("private").join("bot").join("napcat");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("onebot11_{}.json", qq));
    let text = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())?;
    task_push(
        task,
        &format!("✅ NapCat 配置文件写入成功：{}", path.display()),
    );
    task_push(
        task,
        &format!(
            "HTTP服务器Token：{}（每个账号独立，切换账号需重新配置）",
            cfg["network"]["httpServers"][0]["token"]
                .as_str()
                .unwrap_or("")
        ),
    );
    Ok(())
}

/// 生成随机 token。
fn rand_token(n: usize) -> String {
    const LETTERS: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz@]{}";
    random_string(LETTERS, n)
}

fn download_file(url: &str, dest: &Path, task: &Arc<InstallTask>) -> Result<(), String> {
    let resp = ureq::get(url)
        .timeout(Duration::from_secs(60))
        .call()
        .map_err(|e| e.to_string())?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = resp.into_reader();
    let mut file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        if task.cancelled.load(Ordering::SeqCst) {
            return Ok(());
        }
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if total > 0 {
            let mut st = task.state.lock().unwrap();
            st.progress = done as f64 * 100.0 / total as f64;
        }
    }
    Ok(())
}

fn extract_zip(zip: &Path, dest: &Path) -> Result<(), String> {
    if cfg!(windows) {
        let cmd = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            zip.display(),
            dest.display()
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("解压失败".to_string())
        }
    } else {
        let status = std::process::Command::new("unzip")
            .args([
                "-o",
                &zip.display().to_string(),
                "-d",
                &dest.display().to_string(),
            ])
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("解压失败".to_string())
        }
    }
}

// ===================== 安装路径 / 状态 =====================

fn ext_dir() -> PathBuf {
    app_dir().join("private").join("extensions")
}

fn find_file_recursive(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(name))
                .unwrap_or(false)
            {
                return Some(p);
            }
        }
    }
    None
}

fn ffmpeg_installed() -> bool {
    find_file_recursive(&ext_dir().join("ffmpeg"), "ffmpeg.exe").is_some()
}

fn install_installed(component: &str) -> bool {
    match component {
        "ffmpeg" => ffmpeg_installed(),
        "silk_v3" => ext_dir()
            .join("silk_v3")
            .join("silk_v3_encoder.exe")
            .is_file(),
        "napcat_bot" => ext_dir()
            .join("NapCat.Shell")
            .join("launcher.bat")
            .is_file(),
        _ => false,
    }
}

fn installed_label(component: &str) -> String {
    match component {
        "ffmpeg" => "FFmpeg 已安装",
        "silk_v3" => "silk_v3 已安装",
        "napcat_bot" => "napcat_bot 已安装",
        _ => "已安装",
    }
    .to_string()
}

fn install_urls(component: &str) -> Vec<String> {
    let v: &[&str] = match component {
        "ffmpeg" => &[
            "https://cjxpj.com/download/ffmpeg-release-essentials.zip",
            "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
        ],
        "silk_v3" => &[
            "https://cjxpj.com/download/silk_v3.zip",
            "https://mirror.cjxpj.com/silk_v3.zip",
        ],
        "napcat_bot" => &[
            "https://gh-proxy.org/github.com/NapNeko/NapCatQQ/releases/download/v4.9.81/NapCat.Shell.zip",
            "https://cjxpj.com/download/NapCat.Shell.zip",
        ],
        _ => &[],
    };
    v.iter().map(|s| s.to_string()).collect()
}

fn install_dest(component: &str) -> PathBuf {
    let e = ext_dir();
    match component {
        "ffmpeg" => e.join("ffmpeg"),
        "silk_v3" => e.clone(),
        "napcat_bot" => e.join("NapCat.Shell"),
        _ => e,
    }
}

fn install_label(component: &str) -> &'static str {
    match component {
        "ffmpeg" => "FFmpeg",
        "silk_v3" => "silk_v3",
        "napcat_bot" => "NapCat",
        _ => "组件",
    }
}

fn handle_install(component: &str, req: &ApiRequest) -> ApiResponse {
    let windows_only = matches!(component, "ffmpeg" | "silk_v3" | "napcat_bot");
    if windows_only && !cfg!(windows) {
        return err("该组件仅支持 Windows 端");
    }
    if install_installed(component) {
        return ApiResponse::ok(json!({"status": "ok", "output": [installed_label(component)]}));
    }
    if let Some(id) = find_running_task(component) {
        return ApiResponse::ok(json!({"status": "ok", "task_id": id}));
    }
    let mut qq = String::new();
    if component == "napcat_bot" {
        qq = req
            .data
            .get("params")
            .and_then(|p| p.get("qq"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if qq.is_empty() {
            return ApiResponse::ok(json!({"status": "error", "error": "missing qq parameter"}));
        }
        // 安装完成后按 qq 初始化 onebot11_<qq>.json 配置（见 run_install → write_napcat_config）。
    }
    let dest = install_dest(component);
    let id = spawn_install(
        component,
        install_urls(component),
        dest,
        install_label(component),
        &qq,
    );
    ApiResponse::ok(json!({"status": "ok", "task_id": id}))
}

fn handle_uninstall(req: &ApiRequest) -> ApiResponse {
    let component = req
        .data
        .get("component")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !cfg!(windows) {
        return ApiResponse::ok(json!({"status": "error", "error": "该组件仅支持 Windows 端"}));
    }
    let e = ext_dir();
    let rm_dir = match component.as_str() {
        "ffmpeg" => e.join("ffmpeg"),
        "silk_v3" => e.join("silk_v3"),
        "napcat_bot" => e.join("NapCat.Shell"),
        _ => {
            return ApiResponse::ok(json!({"status": "error", "error": "unknown component"}));
        }
    };
    if let Err(error) = fs::remove_dir_all(&rm_dir) {
        return ApiResponse::ok(json!({
            "status": "error",
            "error": format!("卸载失败: {}", error),
        }));
    }
    ApiResponse::ok(json!({"status": "ok", "output": [format!("{} 已卸载", component)]}))
}

// ===================== 在线更新 =====================

struct UpdateState {
    status: String,
    total: u64,
    done: u64,
    error: String,
    down_url: String,
    tag: String,
    tmp_file: String,
    exe_path: String,
    stop: Option<Arc<AtomicBool>>,
}

static UPD: Lazy<Mutex<UpdateState>> = Lazy::new(|| {
    Mutex::new(UpdateState {
        status: "idle".to_string(),
        total: 0,
        done: 0,
        error: String::new(),
        down_url: String::new(),
        tag: String::new(),
        tmp_file: String::new(),
        exe_path: String::new(),
        stop: None,
    })
});
static UPD_RUNNING: AtomicBool = AtomicBool::new(false);

fn update_status_value() -> Value {
    let st = UPD.lock().unwrap();
    let mut percent = if st.total > 0 {
        (st.done * 100 / st.total) as i64
    } else {
        0
    };
    if percent < 0 {
        percent = 0;
    }
    if percent > 100 {
        percent = 100;
    }
    json!({
        "status": st.status,
        "total": st.total,
        "downloaded": st.done,
        "percent": percent,
        "error": st.error,
    })
}

fn parse_version(v: &str) -> [i64; 3] {
    let mut out = [0i64; 3];
    for (i, part) in v
        .trim()
        .trim_start_matches('v')
        .split('.')
        .enumerate()
        .take(3)
    {
        out[i] = part.trim().parse::<i64>().unwrap_or(0);
    }
    out
}

fn compare_versions(a: &str, b: &str) -> i32 {
    let pa = parse_version(a);
    let pb = parse_version(b);
    for i in 0..3 {
        if pa[i] > pb[i] {
            return 1;
        }
        if pa[i] < pb[i] {
            return -1;
        }
    }
    0
}

fn fetch_release(url: &str) -> Option<(String, String, String, Vec<Value>)> {
    let resp = ureq::get(url)
        .set("User-Agent", "Nebula-Client/1.0")
        .set("Accept", "application/json")
        .timeout(Duration::from_secs(8))
        .call()
        .ok()?;
    let v: Value = resp.into_json::<Value>().ok()?;
    let tag = v
        .get("tag_name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    if tag.is_empty() {
        return None;
    }
    let html = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let body = v
        .get("body")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let assets = v
        .get("assets")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    Some((tag, html, body, assets))
}

fn pick_binary_for_platform(assets: &[Value]) -> Option<String> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let os_keys: &[&str] = match os {
        "windows" => &["windows", "win64", "win32"],
        "linux" => &["linux"],
        "android" => &["android", "apk"],
        _ => &[],
    };
    let arch_keys: &[&str] = match arch {
        "x86_64" => &["amd64", "x86_64", "x64"],
        "aarch64" => &["arm64", "aarch64"],
        "arm" => &["arm", "armv7"],
        "x86" => &["386", "i386"],
        _ => &[],
    };
    if os_keys.is_empty() || arch_keys.is_empty() {
        return None;
    }
    let mut exact: Vec<String> = Vec::new();
    for o in os_keys {
        for a in arch_keys {
            exact.push(format!("{}_{}", o, a));
            exact.push(format!("{}-{}", o, a));
        }
    }

    let mut best: Option<(String, i32)> = None;
    for a in assets {
        let name = a
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_lowercase();
        let url = a
            .get("browser_download_url")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if url.is_empty()
            || name.ends_with(".zip")
            || name.ends_with(".tar.gz")
            || name.ends_with(".tar")
        {
            continue;
        }
        let os_match = os_keys.iter().any(|k| name.contains(*k));
        let arch_match = arch_keys.iter().any(|k| name.contains(*k));
        let mut rank = 0;
        if os_match && arch_match {
            rank = 3;
            if exact.iter().any(|p| name.contains(p)) {
                rank = 5;
            }
        } else if os_match {
            rank = 2;
        } else if arch_match {
            rank = 1;
        }
        if rank > 0 && best.as_ref().map(|(_, r)| rank > *r).unwrap_or(true) {
            best = Some((url, rank));
        }
    }
    if let Some((u, _)) = best {
        return Some(u);
    }

    for a in assets {
        let name = a
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_lowercase();
        let url = a
            .get("browser_download_url")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if url.is_empty() {
            continue;
        }
        match os {
            "windows" => {
                if name.ends_with(".exe") {
                    return Some(url.to_string());
                }
            }
            "android" => {
                if name.ends_with(".apk") {
                    return Some(url.to_string());
                }
            }
            "linux" => {
                if !name.ends_with(".exe")
                    && !name.ends_with(".apk")
                    && !name.ends_with(".zip")
                    && !name.ends_with(".tar.gz")
                    && !name.ends_with(".tar")
                    && !name.starts_with("source")
                {
                    return Some(url.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn check_update_value() -> Value {
    let current = nebula_engine::VERSION.to_string();
    let fetched = fetch_release("https://gitee.com/api/v5/repos/cjxpj/nebula/releases/latest")
        .or_else(|| fetch_release("https://api.github.com/repos/cjxpj/nebula/releases/latest"));
    let Some((tag, html, body, assets)) = fetched else {
        return json!({
            "status": "error",
            "current": current,
            "latest": "",
            "update": false,
            "big_update": false,
            "url": "",
            "notes": "",
            "down_url": "",
            "error": "无法获取最新版本，请检查网络后重试",
        });
    };
    let latest = tag.trim_start_matches('v').to_string();
    let url = if html.is_empty() {
        "https://github.com/cjxpj/nebula/releases".to_string()
    } else {
        html
    };
    let down = pick_binary_for_platform(&assets).unwrap_or_default();
    let has_update = compare_versions(&latest, &current) > 0;
    let big_update = parse_version(&latest)[0] > parse_version(&current)[0];
    json!({
        "status": "ok",
        "current": current,
        "latest": latest,
        "update": has_update,
        "big_update": big_update,
        "url": url,
        "notes": body,
        "down_url": down,
        "error": "",
    })
}

fn set_update_paused() {
    let mut st = UPD.lock().unwrap();
    st.status = "paused".to_string();
    st.error = String::new();
}

fn set_update_failed(e: &str) {
    let mut st = UPD.lock().unwrap();
    st.status = "failed".to_string();
    st.error = e.to_string();
}

fn prepare_update_targets() -> Result<(String, String, String), String> {
    let fetched = fetch_release("https://gitee.com/api/v5/repos/cjxpj/nebula/releases/latest")
        .or_else(|| fetch_release("https://api.github.com/repos/cjxpj/nebula/releases/latest"))
        .ok_or_else(|| "无法获取最新版本或未找到当前平台的二进制文件".to_string())?;
    let (tag, _, _, assets) = fetched;
    let latest = tag.trim_start_matches('v').to_string();
    if compare_versions(&latest, nebula_engine::VERSION) <= 0 {
        return Err(format!("当前已是最新版本 ({})", nebula_engine::VERSION));
    }
    let down = pick_binary_for_platform(&assets)
        .ok_or_else(|| "无法获取最新版本或未找到当前平台的二进制文件".to_string())?;
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径: {}", e))?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let tmp = match (exe.parent(), exe.file_name()) {
        (Some(dir), Some(name)) => dir.join(format!("{}.new", name.to_string_lossy())),
        _ => PathBuf::from("nebula.new"),
    };
    {
        let mut st = UPD.lock().unwrap();
        st.tag = tag;
        st.down_url = down.clone();
        st.tmp_file = tmp.display().to_string();
        st.exe_path = exe.display().to_string();
        st.status = "downloading".to_string();
    }
    Ok((down, tmp.display().to_string(), exe.display().to_string()))
}

/// 流式下载：返回 Ok(true)=完成，Ok(false)=被暂停中断。
fn stream_update_download(url: &str, dest: &Path, stop: &Arc<AtomicBool>) -> Result<bool, String> {
    let resp = ureq::get(url)
        .set("User-Agent", "Nebula-Client/1.0")
        .timeout(Duration::from_secs(30))
        .call()
        .map_err(|e| e.to_string())?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = resp.into_reader();
    let mut file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        {
            let mut st = UPD.lock().unwrap();
            st.status = "downloading".to_string();
            st.done = done;
            st.total = total;
        }
    }
    Ok(true)
}

fn run_update_download() {
    let (down, tmp, exe) = {
        let st = UPD.lock().unwrap();
        (
            st.down_url.clone(),
            st.tmp_file.clone(),
            st.exe_path.clone(),
        )
    };
    let prepared = if down.is_empty() || tmp.is_empty() {
        prepare_update_targets()
    } else {
        Ok((down, tmp, exe))
    };
    let (down, tmp, exe) = match prepared {
        Ok(v) => v,
        Err(e) => {
            set_update_failed(&e);
            return;
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    UPD.lock().unwrap().stop = Some(stop.clone());

    let tmp_path = PathBuf::from(&tmp);
    if let Some(d) = tmp_path.parent() {
        let _ = fs::create_dir_all(d);
    }

    loop {
        if stop.load(Ordering::SeqCst) {
            set_update_paused();
            return;
        }
        match stream_update_download(&down, &tmp_path, &stop) {
            Ok(true) => break,
            Ok(false) => {
                set_update_paused();
                return;
            }
            Err(e) => {
                {
                    let mut st = UPD.lock().unwrap();
                    st.status = "downloading".to_string();
                    st.error = e;
                }
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }

    {
        let mut st = UPD.lock().unwrap();
        st.status = "completed".to_string();
        if st.total > 0 {
            st.done = st.total;
        }
    }
    {
        let mut st = UPD.lock().unwrap();
        st.status = "installing".to_string();
    }
    // 替换程序本体并重启：成功时本进程退出，不会返回。
    if let Err(e) = replace_and_restart(&exe, &tmp) {
        set_update_failed(&format!("替换程序失败: {}", e));
    }
}

/// 用下载好的新二进制替换当前程序本体并重启。
///
/// Windows 下运行中的 exe 无法被覆盖/删除，但允许**改名**：先把自身改名为 `.old`，
/// 再由一个分离的批处理等待进程退出（文件解锁）后删除 `.old`、把 `.new` 移到位并启动新版本。
/// 其它平台直接以 shell 脚本等待本进程退出后 `mv` 覆盖并重启。
/// 该函数成功时调用 `std::process::exit(0)`，**不会返回**。
#[cfg(windows)]
fn replace_and_restart(exe_path: &str, new_exe: &str) -> Result<(), String> {
    let old_exe = format!("{}.old", exe_path);
    let bat = std::env::temp_dir().join("nebula_update.bat");
    let script = format!(
        "@echo off\r\nchcp 65001 >nul\r\n:wait\r\ntimeout /t 1 /nobreak >nul\r\n\
         del /f \"{old}\" >nul 2>&1\r\nif exist \"{old}\" goto wait\r\n\
         move /y \"{new}\" \"{exe}\"\r\nstart \"\" \"{exe}\"\r\ndel \"%~f0\" & exit\r\n",
        old = old_exe,
        new = new_exe,
        exe = exe_path
    );
    fs::write(&bat, script).map_err(|e| format!("创建更新脚本失败: {}", e))?;
    fs::rename(exe_path, &old_exe).map_err(|e| {
        let _ = fs::remove_file(&bat);
        format!("准备更新失败: {}", e)
    })?;
    std::process::Command::new("cmd")
        .args(["/c", &bat.to_string_lossy()])
        .spawn()
        .map_err(|e| format!("启动更新脚本失败: {}", e))?;
    std::process::exit(0);
}

#[cfg(not(windows))]
fn replace_and_restart(exe_path: &str, new_exe: &str) -> Result<(), String> {
    let sh = std::env::temp_dir().join("nebula_update.sh");
    let script = format!(
        "#!/bin/sh\nwhile kill -0 {pid} 2>/dev/null; do sleep 1; done\n\
         mv -f '{new}' '{exe}'\nchmod +x '{exe}'\nnohup '{exe}' >/dev/null 2>&1 &\nrm -- \"$0\"\n",
        pid = std::process::id(),
        new = new_exe,
        exe = exe_path
    );
    fs::write(&sh, script).map_err(|e| format!("创建更新脚本失败: {}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&sh, fs::Permissions::from_mode(0o755));
    }
    std::process::Command::new("sh")
        .arg(&sh)
        .spawn()
        .map_err(|e| format!("启动更新脚本失败: {}", e))?;
    std::process::exit(0);
}

fn start_online_update() {
    if UPD_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    {
        let mut st = UPD.lock().unwrap();
        if st.status == "completed" || st.status == "installing" {
            UPD_RUNNING.store(false, Ordering::SeqCst);
            return;
        }
        st.status = "downloading".to_string();
        st.error = String::new();
    }
    std::thread::spawn(|| {
        run_update_download();
        UPD_RUNNING.store(false, Ordering::SeqCst);
    });
}

fn pause_online_update() {
    let mut st = UPD.lock().unwrap();
    if st.status == "downloading" || st.status == "preparing" {
        st.status = "paused".to_string();
    }
    if let Some(f) = &st.stop {
        f.store(true, Ordering::SeqCst);
    }
}

// ===================== 开机自启 =====================
//
// Windows 写注册表 `HKCU\...\Run`；Linux 写 systemd 用户单元；
// macOS 写 `~/Library/LaunchAgents` 下的 plist。均以 `--autostart` 参数启动本程序。

#[cfg(windows)]
const AUTOSTART_APP: &str = "NebulaApp";
#[cfg(windows)]
const AUTOSTART_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "linux")]
const SYSTEMD_UNIT: &str = "nebula.service";
#[cfg(target_os = "macos")]
const LAUNCHD_LABEL: &str = "com.nebula.app";

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

// ---------- Windows：注册表 ----------

#[cfg(windows)]
fn autostart_get() -> bool {
    std::process::Command::new("reg")
        .args(["query", AUTOSTART_KEY, "/v", AUTOSTART_APP])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn autostart_set() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let val = format!("\"{}\" --autostart", exe.display());
    let out = std::process::Command::new("reg")
        .args([
            "add",
            AUTOSTART_KEY,
            "/v",
            AUTOSTART_APP,
            "/t",
            "REG_SZ",
            "/d",
            &val,
            "/f",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(windows)]
fn autostart_cancel() -> Result<(), String> {
    // 值不存在时 reg delete 返回非 0，视为已取消。
    let _ = std::process::Command::new("reg")
        .args(["delete", AUTOSTART_KEY, "/v", AUTOSTART_APP, "/f"])
        .output()
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------- Linux：systemd 用户单元 ----------

#[cfg(target_os = "linux")]
fn systemd_unit_path() -> Option<PathBuf> {
    home_dir().map(|h| {
        h.join(".config")
            .join("systemd")
            .join("user")
            .join(SYSTEMD_UNIT)
    })
}

#[cfg(target_os = "linux")]
fn autostart_get() -> bool {
    systemd_unit_path().map(|p| p.is_file()).unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn autostart_set() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let p = systemd_unit_path().ok_or_else(|| "未找到 HOME 目录".to_string())?;
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let unit = format!(
        "[Unit]\nDescription=Nebula\nAfter=network.target\n\n[Service]\nType=simple\nExecStart=\"{}\" --autostart\nRestart=on-failure\n\n[Install]\nWantedBy=default.target\n",
        exe.display()
    );
    fs::write(&p, unit).map_err(|e| e.to_string())?;
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    let out = std::process::Command::new("systemctl")
        .args(["--user", "enable", "--now", SYSTEMD_UNIT])
        .output()
        .map_err(|e| format!("执行 systemctl 失败: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "启用 systemd 服务失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn autostart_cancel() -> Result<(), String> {
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "disable", "--now", SYSTEMD_UNIT])
        .status();
    if let Some(p) = systemd_unit_path() {
        let _ = fs::remove_file(p);
    }
    Ok(())
}

// ---------- macOS：LaunchAgents ----------

#[cfg(target_os = "macos")]
fn launchd_plist_path() -> Option<PathBuf> {
    home_dir().map(|h| {
        h.join("Library")
            .join("LaunchAgents")
            .join(format!("{}.plist", LAUNCHD_LABEL))
    })
}

#[cfg(target_os = "macos")]
fn autostart_get() -> bool {
    launchd_plist_path().map(|p| p.is_file()).unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn autostart_set() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let p = launchd_plist_path().ok_or_else(|| "未找到 HOME 目录".to_string())?;
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n\t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{exe}</string>\n\t\t<string>--autostart</string>\n\t</array>\n\
         \t<key>RunAtLoad</key>\n\t<true/>\n</dict>\n</plist>\n",
        label = LAUNCHD_LABEL,
        exe = exe.display()
    );
    fs::write(&p, plist).map_err(|e| e.to_string())?;
    let _ = std::process::Command::new("launchctl")
        .arg("unload")
        .arg(&p)
        .status();
    let out = std::process::Command::new("launchctl")
        .arg("load")
        .arg(&p)
        .output()
        .map_err(|e| format!("执行 launchctl 失败: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "加载 LaunchAgent 失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn autostart_cancel() -> Result<(), String> {
    if let Some(p) = launchd_plist_path() {
        let _ = std::process::Command::new("launchctl")
            .arg("unload")
            .arg(&p)
            .status();
        let _ = fs::remove_file(p);
    }
    Ok(())
}

// ---------- 其它平台 ----------

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn autostart_get() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn autostart_set() -> Result<(), String> {
    Err("开机自启不支持当前系统".to_string())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn autostart_cancel() -> Result<(), String> {
    Err("开机自启不支持当前系统".to_string())
}

// ===================== 注册 =====================

// 鉴权 / 密码 / 快捷码
fn register_auth(ctx: &PluginContext) {
    reg(ctx, &["get_opui"], |_req: &ApiRequest| {
        let cfg = load_config();
        ApiResponse::ok(json!({
            "open": cfg_bool(&cfg, "管理面板", "启用", false),
            "path": cfg_str(&cfg, "管理面板", "访问路径"),
            "password": "",
            "has_password": opui_has_password(),
            "has_quick_token": opui_has_quick_token(),
            "cors": cfg_bool(&cfg, "管理面板", "跨域", false),
        }))
    });

    reg(ctx, &["save_opui"], |req: &ApiRequest| {
        let open = b(req, "open");
        let path = s(req, "path");
        let cors = b(req, "cors");
        let password = s(req, "password");
        let auth_password = s(req, "auth_password");
        if !password.is_empty() {
            if !opui_verify_auth_password(&auth_password) {
                return ApiResponse::error(401, "auth_password_invalid");
            }
            if let Err(e) = opui_set_password(&password) {
                return err(format!("set password failed: {}", e));
            }
        }
        let mut cfg = load_config();
        cfg_set(&mut cfg, "管理面板", "启用", &open.to_string());
        cfg_set(&mut cfg, "管理面板", "访问路径", &path);
        cfg_set(&mut cfg, "管理面板", "跨域", &cors.to_string());
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        // 广播配置变更；运行期 OPUI 启用状态由宿主在下次启动时读取本配置。
        runtime_bus::notify(
            "opui_config",
            &format!("管理面板配置已保存（启用={}，路径={}）", open, path),
        );
        ok(json!({}))
    });

    reg(ctx, &["reset_opui_password"], |req: &ApiRequest| {
        let auth_password = s(req, "auth_password");
        if !opui_verify_auth_password(&auth_password) {
            return ApiResponse::error(401, "auth_password_invalid");
        }
        let pwd = random_string(CHARSET, 16);
        if pwd.is_empty() {
            return err("generate password failed");
        }
        if let Err(e) = opui_set_password(&pwd) {
            return err(format!("set password failed: {}", e));
        }
        ApiResponse::ok(json!({"password": pwd}))
    });

    reg(ctx, &["generate_quick_token"], |req: &ApiRequest| {
        let auth_password = s(req, "auth_password");
        if !opui_verify_auth_password(&auth_password) {
            return ApiResponse::error(401, "auth_password_invalid");
        }
        let token = ensure_opui_quick_token();
        if token.is_empty() {
            return err("generate token failed");
        }
        ApiResponse::ok(json!({"token": token}))
    });

    reg(ctx, &["check_opui_key"], |req: &ApiRequest| {
        let ip = req.remote_addr.clone();
        // 连续失败限流：避免 bcrypt 校验被无限次尝试。
        if login_throttled(&ip) {
            add_login_event("admin_login_fail", "OPUI 登录失败: 尝试过于频繁", &ip);
            return ApiResponse::error(429, "login_throttled");
        }
        if req.data.is_null() {
            return ApiResponse::ok(json!({"valid": false}));
        }
        let key = s(req, "key");
        let valid = opui_verify_key(&key).unwrap_or(false);
        if valid {
            login_clear(&ip);
            add_login_event("admin_login", "OPUI 管理员登录成功", &ip);
        } else {
            login_record_failure(&ip);
            add_login_event("admin_login_fail", "OPUI 登录失败: 密码错误", &ip);
        }
        ApiResponse::ok(json!({"valid": valid}))
    });

    // 内部：首次启动生成管理面板初始登录密码（由 opui 插件的启动引导在运行启动词库前调用，
    // 供 `start.n` 打印初始密码）。与 Go 版一致：仅在「确实未设置」时生成，
    // 数据库异常时返回错误而不生成，避免误覆盖用户已设置的密码。
    reg(
        ctx,
        &["ensure_opui_init"],
        |_req: &ApiRequest| match opui_password_hash() {
            Err(e) => ApiResponse::error(500, format!("read password failed: {}", e)),
            Ok(Some(_)) => ApiResponse::ok(json!({"password": ""})),
            Ok(None) => {
                let pwd = random_string(CHARSET, 16);
                if pwd.is_empty() {
                    return err("generate password failed");
                }
                if let Err(e) = opui_set_password(&pwd) {
                    return err(format!("set password failed: {}", e));
                }
                ApiResponse::ok(json!({"password": pwd}))
            }
        },
    );

    // 内部：启动时刷新管理面板快捷登录码（bcrypt 哈希写入全局数据库 `opui_auth`，明文同步到
    // 引擎侧供 `start.n` 打印的 WebUI 链接拼 `?key=`）。由 opui 插件的启动引导调用。
    reg(ctx, &["ensure_opui_quick_init"], |_req: &ApiRequest| {
        ApiResponse::ok(json!({ "token": ensure_opui_quick_token() }))
    });
}

// ===================== 邮箱绑定 / 邮箱验证码找回（面板密码） =====================
//
// 管理面板绑定一个邮箱账号（SMTP 参数与 `创建邮件` 一致：服务器/端口/账号/密码/昵称），
// 绑定与更换邮箱均需向该邮箱发送验证码验证；忘记面板密码时也可向已绑定邮箱发送验证码后重置。
// 配置落盘于 `private/system/config.yaml` 的「邮箱」节；验证码仅存内存，5 分钟有效。

/// 邮箱绑定配置所在节名（config.yaml）。
const EMAIL_SEC: &str = "邮箱";
/// 验证码有效期（秒）。
const EMAIL_CODE_TTL: i64 = 300;
/// 同一场景两次发送验证码的最小间隔（秒）。
const EMAIL_SEND_COOLDOWN: i64 = 60;
/// 单个验证码允许的最大错误次数：超过即作废，防止在线枚举。
const EMAIL_CODE_MAX_ATTEMPTS: u32 = 5;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 待验证的「绑定/更换邮箱」申请：验证码 + 待保存的 SMTP 参数。
struct PendingBind {
    code: String,
    expire: i64,
    /// 已输错的次数（达到上限即作废）。
    attempts: u32,
    server: String,
    port: String,
    account: String,
    password: String,
    nickname: String,
}

/// 待验证的「邮箱重置面板密码」申请。
struct PendingReset {
    code: String,
    expire: i64,
    /// 已输错的次数（达到上限即作废）。
    attempts: u32,
}

static PENDING_BIND: Lazy<Mutex<Option<PendingBind>>> = Lazy::new(|| Mutex::new(None));
static PENDING_RESET: Lazy<Mutex<Option<PendingReset>>> = Lazy::new(|| Mutex::new(None));
static EMAIL_LAST_SEND: Lazy<Mutex<HashMap<String, i64>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// 读取已绑定的邮箱配置：`(服务器, 端口, 账号, 密码, 昵称)`。
fn email_binding() -> (String, String, String, String, String) {
    let root = load_config();
    (
        cfg_str(&root, EMAIL_SEC, "服务器"),
        cfg_str(&root, EMAIL_SEC, "端口"),
        cfg_str(&root, EMAIL_SEC, "账号"),
        cfg_str(&root, EMAIL_SEC, "密码"),
        cfg_str(&root, EMAIL_SEC, "昵称"),
    )
}

/// 保存邮箱绑定到 config.yaml。
fn save_email_binding(
    server: &str,
    port: &str,
    account: &str,
    password: &str,
    nickname: &str,
) -> Result<(), String> {
    let mut root = load_config();
    cfg_set(&mut root, EMAIL_SEC, "服务器", server);
    cfg_set(&mut root, EMAIL_SEC, "端口", port);
    cfg_set(&mut root, EMAIL_SEC, "账号", account);
    cfg_set(&mut root, EMAIL_SEC, "密码", password);
    cfg_set(&mut root, EMAIL_SEC, "昵称", nickname);
    save_config(&root)
}

fn valid_email(s: &str) -> bool {
    let s = s.trim();
    if s.contains(' ') {
        return false;
    }
    match s.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        }
        None => false,
    }
}

/// 脱敏邮箱：`a***@qq.com`。
fn mask_email(s: &str) -> String {
    match s.split_once('@') {
        Some((local, domain)) => {
            let first = local
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default();
            format!("{}***@{}", first, domain)
        }
        None => s.to_string(),
    }
}

fn cooldown_left(scene: &str) -> i64 {
    let now = now_secs();
    EMAIL_LAST_SEND
        .lock()
        .unwrap()
        .get(scene)
        .map(|&t| (EMAIL_SEND_COOLDOWN - (now - t)).max(0))
        .unwrap_or(0)
}

fn mark_sent(scene: &str) {
    EMAIL_LAST_SEND
        .lock()
        .unwrap()
        .insert(scene.to_string(), now_secs());
}

fn gen_email_code() -> String {
    // 8 位数字（一亿种组合），配合次数上限把在线枚举难度压到不可行。
    random_string("0123456789", 8)
}

/// 常量时间字符串比较（验证码定长，长度不同直接判否）。
fn code_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 用给定 SMTP 参数向 `to` 发送验证码邮件（复用引擎 `创建邮件` 的同源实现）。
fn send_email_code(
    server: &str,
    port: &str,
    account: &str,
    password: &str,
    nickname: &str,
    to: &str,
    code: &str,
) -> Result<(), String> {
    let addr = format!("{}:{}", server.trim(), port.trim());
    let body = format!(
        "您的验证码是：{}\n\n{} 分钟内有效，请勿泄露给他人。",
        code,
        EMAIL_CODE_TTL / 60
    );
    nebula_engine::builtins::ext::send_mail(
        &addr,
        account,
        password,
        nickname,
        to,
        "星云管理面板验证码",
        &body,
        false,
    )
    .map_err(|e| e.to_string())
}

/// 邮箱绑定 / 验证码找回
fn register_email(ctx: &PluginContext) {
    // 查询当前绑定邮箱（不返回 SMTP 密码）。
    reg(ctx, &["get_opui_email"], |_req: &ApiRequest| {
        let (server, port, account, _password, nickname) = email_binding();
        ok(json!({
            "bound": !account.trim().is_empty(),
            "server": server,
            "port": port,
            "account": account,
            "nickname": nickname,
        }))
    });

    // 发送绑定/更换邮箱验证码：入参为新的 SMTP 参数，验证码发往该邮箱账号。
    reg(ctx, &["send_bind_email_code"], |req: &ApiRequest| {
        let server = s(req, "server").trim().to_string();
        let port = s(req, "port").trim().to_string();
        let account = s(req, "account").trim().to_string();
        let password = s(req, "password");
        let nickname = s(req, "nickname").trim().to_string();
        if server.is_empty() || port.is_empty() || account.is_empty() || password.is_empty() {
            return err("邮件服务器、端口、邮箱账号、密码均不能为空");
        }
        if !valid_email(&account) {
            return err("邮箱账号格式不正确");
        }
        let left = cooldown_left("bind");
        if left > 0 {
            return err(format!("发送过于频繁，请 {} 秒后重试", left));
        }
        let code = gen_email_code();
        if let Err(e) = send_email_code(
            &server, &port, &account, &password, &nickname, &account, &code,
        ) {
            return err(format!("验证码发送失败：{}", e));
        }
        mark_sent("bind");
        *PENDING_BIND.lock().unwrap() = Some(PendingBind {
            code,
            expire: now_secs() + EMAIL_CODE_TTL,
            attempts: 0,
            server,
            port,
            account: account.clone(),
            password,
            nickname,
        });
        ok(json!({ "account": account, "ttl": EMAIL_CODE_TTL }))
    });

    // 确认绑定邮箱：校验验证码，通过后落盘配置。
    reg(ctx, &["confirm_bind_email"], |req: &ApiRequest| {
        let code = s(req, "code").trim().to_string();
        if code.is_empty() {
            return err("请输入验证码");
        }
        let mut guard = PENDING_BIND.lock().unwrap();
        let Some(mut p) = guard.take() else {
            return err("请先发送验证码");
        };
        if now_secs() > p.expire {
            return err("验证码已过期，请重新发送");
        }
        if !code_eq(&p.code, &code) {
            p.attempts += 1;
            if p.attempts >= EMAIL_CODE_MAX_ATTEMPTS {
                return err("验证码错误次数过多，请重新发送");
            }
            *guard = Some(p);
            return err("验证码错误");
        }
        let (server, port, account, password, nickname) = (
            p.server.clone(),
            p.port.clone(),
            p.account.clone(),
            p.password.clone(),
            p.nickname.clone(),
        );
        drop(guard);
        if let Err(e) = save_email_binding(&server, &port, &account, &password, &nickname) {
            return err(format!("保存失败: {}", e));
        }
        add_login_event("email_bind", "OPUI 绑定邮箱成功", &req.remote_addr);
        ok(json!({ "account": account }))
    });

    // 发送密码找回验证码：发往已绑定邮箱（未绑定时报错）。
    reg(ctx, &["send_reset_email_code"], |_req: &ApiRequest| {
        let (server, port, account, password, nickname) = email_binding();
        if account.trim().is_empty() {
            return err("尚未绑定邮箱，无法通过邮箱找回密码");
        }
        let left = cooldown_left("reset");
        if left > 0 {
            return err(format!("发送过于频繁，请 {} 秒后重试", left));
        }
        let code = gen_email_code();
        if let Err(e) = send_email_code(
            &server, &port, &account, &password, &nickname, &account, &code,
        ) {
            return err(format!("验证码发送失败：{}", e));
        }
        mark_sent("reset");
        *PENDING_RESET.lock().unwrap() = Some(PendingReset {
            code,
            expire: now_secs() + EMAIL_CODE_TTL,
            attempts: 0,
        });
        ok(json!({ "account": mask_email(&account), "ttl": EMAIL_CODE_TTL }))
    });

    // 校验验证码并强制重设面板登录密码。
    reg(
        ctx,
        &["reset_opui_password_by_email"],
        |req: &ApiRequest| {
            let code = s(req, "code").trim().to_string();
            let new_password = s(req, "new_password");
            if code.is_empty() {
                return err("请输入验证码");
            }
            if new_password.trim().len() < 6 {
                return err("新密码长度不能少于 6 位");
            }
            let mut guard = PENDING_RESET.lock().unwrap();
            let Some(mut p) = guard.take() else {
                return err("请先发送验证码");
            };
            if now_secs() > p.expire {
                return err("验证码已过期，请重新发送");
            }
            if !code_eq(&p.code, &code) {
                p.attempts += 1;
                if p.attempts >= EMAIL_CODE_MAX_ATTEMPTS {
                    return err("验证码错误次数过多，请重新发送");
                }
                *guard = Some(p);
                return err("验证码错误");
            }
            drop(guard);
            if let Err(e) = opui_set_password(&new_password) {
                return err(format!("set password failed: {}", e));
            }
            add_login_event(
                "admin_password_reset",
                "OPUI 通过邮箱验证码重置了登录密码",
                &req.remote_addr,
            );
            ok(json!({}))
        },
    );
}

// 通知 / 安全信息
fn register_notify(ctx: &PluginContext) {
    reg(ctx, &["security_info"], |_req: &ApiRequest| {
        ApiResponse::ok(json!({
            "server_start": SERVER_START_STR.clone(),
            "uptime": format_duration(SERVER_START_INSTANT.elapsed()),
            "login_events": login_events_json(),
            "online_list": online_list_json(),
        }))
    });
}

/// 登录事件列表（供 `security_info` 使用）。
pub(crate) fn login_events_json() -> Value {
    Value::Array(LOGIN_EVENTS.lock().unwrap().clone())
}

/// 在线 OPUI 连接列表（数据来自引擎 `runtime_bus`）。
pub(crate) fn online_list_json() -> Value {
    Value::Array(
        runtime_bus::clients()
            .iter()
            .map(|c| {
                let name = if c.ip.is_empty() {
                    "未知".to_string()
                } else {
                    c.ip.clone()
                };
                json!({
                    "name": name,
                    "type": "opui",
                    "online": true,
                    "detail": format!("已连接（{}）", c.login_at),
                })
            })
            .collect(),
    )
}

// 机器人平台配置
fn register_robot(ctx: &PluginContext) {
    reg(ctx, &["get_qq", "get_qq_list"], |_req: &ApiRequest| {
        let cfg = load_config();
        let names: Vec<String> = sort_sections(
            cfg_sections(&cfg)
                .into_iter()
                .filter(|n| is_qq_section(n))
                .collect(),
        );
        let mut instances = Vec::new();
        for name in names {
            let dic = cfg_str(&cfg, &name, "词库");
            let appid = cfg_str(&cfg, &name, "APPID");
            let (cache_name, cache_avatar) = match load_qq_bot_info_cache(&dic) {
                Some((u, a)) => (u, a),
                None => (String::new(), String::new()),
            };
            // 运行期状态来自引擎 runtime_bus：按**节名**（QQ / QQ2 / …，与库侧注入类 `机器人` 的 `$机.注册` 账号一致）
            // 精确取本账号状态，避免多账号回落到同一实例；连接/昵称/头像优先取运行时，回退本地缓存。
            let rt = bot_rt("qq", &name);
            let connected = rt.as_ref().map(|s| s.online || s.running).unwrap_or(false);
            let (bot_name, bot_avatar) = match &rt {
                Some(s) => (
                    if s.nickname.is_empty() {
                        cache_name
                    } else {
                        s.nickname.clone()
                    },
                    if s.avatar.is_empty() {
                        cache_avatar
                    } else {
                        s.avatar.clone()
                    },
                ),
                None => (cache_name, cache_avatar),
            };
            instances.push(json!({
                "section": name,
                "config": {
                    "open": cfg_bool(&cfg, &name, "启用", false),
                    "dic": dic,
                    "path": cfg_str(&cfg, &name, "访问路径"),
                    "appid": appid,
                    "secret": cfg_str(&cfg, &name, "密钥"),
                    "at_compat": cfg_bool(&cfg, &name, "全量艾特兼容", true),
                    "filter_slash": cfg_bool(&cfg, &name, "过滤开头斜杠", true),
                    "debug": cfg_bool(&cfg, &name, "调试打印", false),
                    "ws": cfg_bool(&cfg, &name, "WebSocket", false),
                    "ws_intents": cfg_int(&cfg, &name, "监听码", 0),
                    "remark": cfg_str(&cfg, &name, "备注"),
                    "robot": cfg_str(&cfg, &name, "Robot"),
                    "bot_name": bot_name,
                    "bot_avatar": bot_avatar,
                    "connected": connected,
                }
            }));
        }
        ApiResponse::ok(json!({"instances": instances}))
    });

    reg(ctx, &["save_qq"], |req: &ApiRequest| {
        let cfgv = req.data.get("config").cloned().unwrap_or(Value::Null);
        let section = {
            let x = s(req, "section");
            if x.is_empty() {
                "QQ".to_string()
            } else {
                x
            }
        };
        let remark = cfgv
            .get("remark")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut cfg = load_config();
        if !remark.is_empty() {
            for name in cfg_sections(&cfg) {
                if name != section && is_qq_section(&name) && cfg_str(&cfg, &name, "备注") == remark
                {
                    return ApiResponse::error(409, "备注名已存在");
                }
            }
        }
        let g = |k: &str| -> String {
            cfgv.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let gb = |k: &str, d: bool| -> bool { cfgv.get(k).and_then(|v| v.as_bool()).unwrap_or(d) };
        let gi = |k: &str| -> i64 { cfgv.get(k).and_then(|v| v.as_i64()).unwrap_or(0) };
        cfg_set(&mut cfg, &section, "启用", &gb("open", false).to_string());
        cfg_set(&mut cfg, &section, "词库", &g("dic"));
        cfg_set(&mut cfg, &section, "访问路径", &g("path"));
        cfg_set(&mut cfg, &section, "APPID", &g("appid"));
        cfg_set(&mut cfg, &section, "密钥", &g("secret"));
        cfg_set(
            &mut cfg,
            &section,
            "全量艾特兼容",
            &gb("at_compat", true).to_string(),
        );
        cfg_set(
            &mut cfg,
            &section,
            "过滤开头斜杠",
            &gb("filter_slash", true).to_string(),
        );
        cfg_set(
            &mut cfg,
            &section,
            "调试打印",
            &gb("debug", false).to_string(),
        );
        cfg_set(
            &mut cfg,
            &section,
            "WebSocket",
            &gb("ws", false).to_string(),
        );
        cfg_set(&mut cfg, &section, "监听码", &gi("ws_intents").to_string());
        cfg_set(&mut cfg, &section, "备注", &g("remark"));
        cfg_set(&mut cfg, &section, "Robot", &g("robot"));
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        // 重载运行中 bot；无运行中实例时静默忽略。
        let cfg_json = json!({
            "section": section,
            "open": gb("open", false),
            "dic": g("dic"),
            "path": g("path"),
            "appid": g("appid"),
            "secret": g("secret"),
            "at_compat": gb("at_compat", true),
            "filter_slash": gb("filter_slash", true),
            "debug": gb("debug", false),
            "ws": gb("ws", false),
            "ws_intents": gi("ws_intents"),
            "remark": g("remark"),
            "robot": g("robot"),
        });
        let _ = runtime_bus::reload_bot("qq", &cfg_json);
        ok(json!({}))
    });

    reg(ctx, &["toggle_qq_debug"], |req: &ApiRequest| {
        let section = s(req, "section");
        let debug = b(req, "debug");
        let mut cfg = load_config();
        cfg_set(&mut cfg, &section, "调试打印", &debug.to_string());
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        // 同步运行中 bot 的 Debug 标志（经引擎 runtime_bus 广播给机器人插件）。
        runtime_bus::set_bot_debug("qq", debug);
        ok(json!({}))
    });

    reg(ctx, &["add_qq"], |_req: &ApiRequest| {
        let mut cfg = load_config();
        let mut max_num = 0i64;
        for name in cfg_sections(&cfg) {
            if let Some(n) = qq_section_num(&name) {
                if n > max_num {
                    max_num = n;
                }
            }
        }
        let new_num = max_num + 1;
        let section = format!("QQ{}", new_num);
        // 初始配置一律留空，由用户自行填写词库 / 访问路径等（不预填示例数据）。
        let dic = String::new();
        let path = String::new();
        cfg_set(&mut cfg, &section, "启用", "false");
        cfg_set(&mut cfg, &section, "词库", &dic);
        cfg_set(&mut cfg, &section, "访问路径", &path);
        cfg_set(&mut cfg, &section, "APPID", "");
        cfg_set(&mut cfg, &section, "密钥", "");
        cfg_set(&mut cfg, &section, "全量艾特兼容", "true");
        cfg_set(&mut cfg, &section, "过滤开头斜杠", "true");
        cfg_set(&mut cfg, &section, "调试打印", "false");
        cfg_set(&mut cfg, &section, "WebSocket", "true");
        cfg_set(&mut cfg, &section, "监听码", "0");
        cfg_set(&mut cfg, &section, "备注", "");
        cfg_set(&mut cfg, &section, "Robot", "");
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        ApiResponse::ok(json!({
            "section": section,
            "config": {
                "open": false,
                "dic": dic,
                "path": path,
                "appid": "",
                "secret": "",
                "at_compat": true,
                "filter_slash": true,
                "debug": false,
                "ws": true,
                "ws_intents": 0,
                "remark": "",
                "bot_name": "",
                "bot_avatar": "",
                "robot": "",
                "connected": false,
            }
        }))
    });

    reg(ctx, &["del_qq"], |req: &ApiRequest| {
        let section = s(req, "section");
        if section.is_empty() {
            return err("section is empty");
        }
        let mut cfg = load_config();
        // 记录待移除 bot 的账号（APPID），用于从运行中精确移除。
        let appid = cfg_str(&cfg, &section, "APPID");
        cfg_del_section(&mut cfg, &section);
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        // 从运行中移除对应 bot（account 为空时移除该平台全部）。
        let _ = runtime_bus::remove_bot("qq", &appid);
        ok(json!({}))
    });

    reg(
        ctx,
        &["qq_sandbox_run"],
        |req: &ApiRequest| match runtime_bus::bot_sandbox("qq", &req.data) {
            Ok(v) => ApiResponse::ok(json!({"status": "ok", "result": v})),
            Err(e) => err(e),
        },
    );

    reg(ctx, &["get_napcat"], |_req: &ApiRequest| {
        let cfg = load_config();
        let rt = bot_rt("napcat", "");
        ApiResponse::ok(json!({
            "open": cfg_bool(&cfg, "NapCat", "启用", false),
            "dic": cfg_str(&cfg, "NapCat", "词库"),
            "path": cfg_str(&cfg, "NapCat", "访问路径"),
            "api": cfg_str(&cfg, "NapCat", "发送消息接口"),
            "secret": cfg_str(&cfg, "NapCat", "密钥"),
            "debug": cfg_bool(&cfg, "NapCat", "调试打印", false),
            "connected": rt.as_ref().map(|s| s.online || s.running).unwrap_or(false),
            "bot_name": rt.as_ref().map(|s| s.nickname.clone()).unwrap_or_default(),
            "bot_avatar": rt.as_ref().map(|s| s.avatar.clone()).unwrap_or_default(),
        }))
    });

    reg(ctx, &["save_napcat"], |req: &ApiRequest| {
        let mut cfg = load_config();
        cfg_set(&mut cfg, "NapCat", "启用", &b(req, "open").to_string());
        cfg_set(&mut cfg, "NapCat", "词库", &s(req, "dic"));
        cfg_set(&mut cfg, "NapCat", "访问路径", &s(req, "path"));
        cfg_set(&mut cfg, "NapCat", "密钥", &s(req, "secret"));
        cfg_set(&mut cfg, "NapCat", "发送消息接口", &s(req, "api"));
        cfg_set(&mut cfg, "NapCat", "调试打印", &b(req, "debug").to_string());
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        let cfg_json = json!({
            "open": b(req, "open"), "dic": s(req, "dic"), "path": s(req, "path"),
            "secret": s(req, "secret"), "api": s(req, "api"), "debug": b(req, "debug"),
        });
        let _ = runtime_bus::reload_bot("napcat", &cfg_json);
        ok(json!({}))
    });

    reg(ctx, &["get_yunhu"], |_req: &ApiRequest| {
        let cfg = load_config();
        ApiResponse::ok(json!({
            "open": cfg_bool(&cfg, "云湖", "启用", false),
            "dic": cfg_str(&cfg, "云湖", "词库"),
            "path": cfg_str(&cfg, "云湖", "访问路径"),
            "secret": cfg_str(&cfg, "云湖", "密钥"),
            "debug": cfg_bool(&cfg, "云湖", "调试打印", false),
        }))
    });

    reg(ctx, &["save_yunhu"], |req: &ApiRequest| {
        let mut cfg = load_config();
        cfg_set(&mut cfg, "云湖", "启用", &b(req, "open").to_string());
        cfg_set(&mut cfg, "云湖", "词库", &s(req, "dic"));
        cfg_set(&mut cfg, "云湖", "访问路径", &s(req, "path"));
        cfg_set(&mut cfg, "云湖", "密钥", &s(req, "secret"));
        cfg_set(&mut cfg, "云湖", "调试打印", &b(req, "debug").to_string());
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        let cfg_json = json!({
            "open": b(req, "open"), "dic": s(req, "dic"),
            "path": s(req, "path"), "secret": s(req, "secret"), "debug": b(req, "debug"),
        });
        let _ = runtime_bus::reload_bot("yunhu", &cfg_json);
        ok(json!({}))
    });

    reg(ctx, &["get_feishu"], |_req: &ApiRequest| {
        let cfg = load_config();
        ApiResponse::ok(json!({
            "open": cfg_bool(&cfg, "飞书", "启用", false),
            "dic": cfg_str(&cfg, "飞书", "词库"),
            "path": cfg_str(&cfg, "飞书", "访问路径"),
            "appid": cfg_str(&cfg, "飞书", "APPID"),
            "secret": cfg_str(&cfg, "飞书", "密钥"),
            "debug": cfg_bool(&cfg, "飞书", "调试打印", false),
        }))
    });

    reg(ctx, &["save_feishu"], |req: &ApiRequest| {
        let mut cfg = load_config();
        cfg_set(&mut cfg, "飞书", "启用", &b(req, "open").to_string());
        cfg_set(&mut cfg, "飞书", "词库", &s(req, "dic"));
        cfg_set(&mut cfg, "飞书", "访问路径", &s(req, "path"));
        cfg_set(&mut cfg, "飞书", "APPID", &s(req, "appid"));
        cfg_set(&mut cfg, "飞书", "密钥", &s(req, "secret"));
        cfg_set(&mut cfg, "飞书", "调试打印", &b(req, "debug").to_string());
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        let cfg_json = json!({
            "open": b(req, "open"), "dic": s(req, "dic"), "path": s(req, "path"),
            "appid": s(req, "appid"), "secret": s(req, "secret"), "debug": b(req, "debug"),
        });
        let _ = runtime_bus::reload_bot("feishu", &cfg_json);
        ok(json!({}))
    });

    reg(ctx, &["get_secluded"], |_req: &ApiRequest| {
        let cfg = load_config();
        ApiResponse::ok(json!({
            "open": cfg_bool(&cfg, "Secluded", "启用", false),
            "dic": cfg_str(&cfg, "Secluded", "词库"),
            "address": cfg_str(&cfg, "Secluded", "对接地址"),
            "token": cfg_str(&cfg, "Secluded", "令牌"),
            "debug": cfg_bool(&cfg, "Secluded", "调试打印", false),
        }))
    });

    reg(ctx, &["save_secluded"], |req: &ApiRequest| {
        let mut cfg = load_config();
        cfg_set(&mut cfg, "Secluded", "启用", &b(req, "open").to_string());
        cfg_set(&mut cfg, "Secluded", "词库", &s(req, "dic"));
        cfg_set(&mut cfg, "Secluded", "对接地址", &s(req, "address"));
        cfg_set(&mut cfg, "Secluded", "令牌", &s(req, "token"));
        cfg_set(
            &mut cfg,
            "Secluded",
            "调试打印",
            &b(req, "debug").to_string(),
        );
        if let Err(e) = save_config(&cfg) {
            return err(format!("保存失败: {}", e));
        }
        // 依 open 启停/重载运行中的 secludedbot（经引擎 runtime_bus 驱动宿主机器人插件）。
        let cfg_json = json!({
            "open": b(req, "open"), "dic": s(req, "dic"),
            "address": s(req, "address"), "token": s(req, "token"), "debug": b(req, "debug"),
        });
        let _ = runtime_bus::reload_bot("secluded", &cfg_json);
        ok(json!({}))
    });
}

// 组件安装 / 卸载
fn register_install(ctx: &PluginContext) {
    reg(ctx, &["install_ffmpeg"], |req: &ApiRequest| {
        handle_install("ffmpeg", req)
    });
    reg(ctx, &["install_silk_v3"], |req: &ApiRequest| {
        handle_install("silk_v3", req)
    });
    reg(ctx, &["install_napcat_bot"], |req: &ApiRequest| {
        handle_install("napcat_bot", req)
    });

    reg(ctx, &["get_install_status"], |_req: &ApiRequest| {
        ApiResponse::ok(json!({
            "napcat_bot": install_installed("napcat_bot"),
            "ffmpeg": install_installed("ffmpeg"),
            "silk_v3": install_installed("silk_v3"),
        }))
    });

    reg(ctx, &["install_progress"], |req: &ApiRequest| {
        let id = s(req, "task_id");
        match INSTALL_TASKS.lock().unwrap().get(&id).cloned() {
            Some(t) => {
                let st = t.state.lock().unwrap();
                ApiResponse::ok(json!({
                    "status": st.status,
                    "component": t.component,
                    "output": st.output,
                    "error": st.error,
                    "progress": st.progress,
                }))
            }
            None => ApiResponse::ok(json!({"status": "not_found", "error": "task not found"})),
        }
    });

    reg(ctx, &["install_cancel"], |req: &ApiRequest| {
        let id = s(req, "task_id");
        match INSTALL_TASKS.lock().unwrap().get(&id).cloned() {
            Some(t) => {
                t.cancelled.store(true, Ordering::SeqCst);
                ok(json!({}))
            }
            None => ApiResponse::ok(json!({"status": "not_found", "error": "task not found"})),
        }
    });

    reg(ctx, &["uninstall"], handle_uninstall);
}

// 在线更新

/// 启动在线更新（供 sys 域 `online_update` / `resume_update` 复用），返回当前状态。
pub(crate) fn online_update_start() -> Value {
    start_online_update();
    update_status_value()
}

/// 暂停在线更新（供 sys 域 `pause_update` 复用），返回当前状态。
pub(crate) fn online_update_pause() -> Value {
    pause_online_update();
    update_status_value()
}

fn register_update(ctx: &PluginContext) {
    reg(ctx, &["check_update"], |_req: &ApiRequest| {
        ApiResponse::ok(check_update_value())
    });

    reg(ctx, &["online_update"], |_req: &ApiRequest| {
        start_online_update();
        let status = update_status_value();
        ok(json!({"msg": "开始下载更新", "data": status}))
    });

    reg(ctx, &["pause_update"], |_req: &ApiRequest| {
        pause_online_update();
        ok(json!({"data": update_status_value()}))
    });

    reg(ctx, &["resume_update"], |_req: &ApiRequest| {
        start_online_update();
        ok(json!({"data": update_status_value()}))
    });

    reg(ctx, &["get_update_status"], |_req: &ApiRequest| {
        ApiResponse::ok(update_status_value())
    });
}

// 开机自启
fn register_autostart(ctx: &PluginContext) {
    reg(ctx, &["get_autostart"], |_req: &ApiRequest| {
        ApiResponse::ok(json!({"enabled": autostart_get()}))
    });

    reg(
        ctx,
        &["set_autostart"],
        |_req: &ApiRequest| match autostart_set() {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
    );

    reg(
        ctx,
        &["cancel_autostart"],
        |_req: &ApiRequest| match autostart_cancel() {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
    );
}

// API 注册表自省
fn register_registry(ctx: &PluginContext) {
    let registry: Arc<OpuiRegistry> = ctx.opui_registry();
    reg(ctx, &["get_opui_apis"], move |_req: &ApiRequest| {
        let mut types = registry.types();
        types.sort();
        ok(json!({"types": types}))
    });
}

// 注：`file_db_tables/file_db_query/file_db_update_cell` 的真实现
// 由 `file.rs` 注册（引擎已导出 sqlite 访问 API），本模块不再保留占位实现。

// ===================== 文件锁（全局开关 / 锁密码） =====================
//
// 文件锁配置存 `private/system/config.yaml` 的「文件锁」节（见 `crate::filelock`）；
// 这里只暴露面板设置页用到的两个接口。

fn register_file_lock(ctx: &PluginContext) {
    reg(ctx, &["get_file_lock"], |_req: &ApiRequest| {
        ApiResponse::ok(json!({
            "enabled": crate::filelock::enabled(),
            "has_password": crate::filelock::global_hash().is_some(),
        }))
    });

    reg(ctx, &["save_file_lock"], |req: &ApiRequest| {
        let enabled_field = req.data.get("enabled").and_then(|v| v.as_bool());
        let password_field = req.data.get("password").and_then(|v| v.as_str());
        if enabled_field.is_none() && password_field.is_none() {
            return err("没有需要保存的文件锁配置");
        }
        // 连续试错限流（全局锁密码作用域）。
        if crate::filelock::is_throttled("") {
            return ApiResponse::error(429, "lock_password_throttled");
        }
        // 关闭文件锁需要锁密码（未单独设置锁密码时使用面板登录密码）
        if enabled_field == Some(false) && crate::filelock::enabled() {
            if !crate::filelock::verify_global(&s(req, "lock_password")) {
                crate::filelock::record_failure("");
                return ApiResponse::error(401, "lock_password_invalid");
            }
            crate::filelock::clear_failures("");
        }
        // 修改锁密码需二次验证面板登录密码（未设置面板密码时无从验证，跳过）
        if let Some(pwd) = password_field {
            if crate::misc::has_panel_password()
                && !opui_verify_auth_password(&s(req, "auth_password"))
            {
                return ApiResponse::error(401, "auth_password_invalid");
            }
            if let Err(e) = crate::filelock::set_global_password(pwd) {
                return err(format!("保存锁密码失败: {}", e));
            }
        }
        if let Some(on) = enabled_field {
            // 开启文件锁时必须有可用的锁密码：独立锁密码或面板登录密码。
            if on && crate::filelock::global_hash().is_none() && !crate::misc::has_panel_password() {
                return err("请先设置文件锁密码（当前未设置面板登录密码）");
            }
            if let Err(e) = crate::filelock::set_enabled(on) {
                return err(format!("保存文件锁开关失败: {}", e));
            }
        }
        ApiResponse::ok(json!({
            "enabled": crate::filelock::enabled(),
            "has_password": crate::filelock::global_hash().is_some(),
        }))
    });
}

pub fn register(ctx: &PluginContext) {
    register_auth(ctx);
    register_email(ctx);
    register_notify(ctx);
    register_robot(ctx);
    register_install(ctx);
    register_update(ctx);
    register_autostart(ctx);
    register_registry(ctx);
    register_file_lock(ctx);
    // 注：`file_db_tables/file_db_query/file_db_update_cell` 由 `file.rs` 注册真实现，
    // 此处不再重复注册占位版本（否则后注册的占位会覆盖真实现）。
}

// 避免未使用告警：保留对应占位
#[allow(dead_code)]
fn _port_notes() {
    // 服务器启动事件 / Ngrok 隧道由宿主启动词库负责，非本面板 API 范围。
    // type -> handler 分派表已由引擎 `OpuiRegistry` 实现。
}
