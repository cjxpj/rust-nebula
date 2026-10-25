//! 云工具服务端：账号库 / 登录会话 / 词库商城 / 图床 / 资源审核。
//!
//! 账号、余额、商品、图片全部存全局数据库（`nebula_engine::globaldb`）；
//! 云函数由词库目录下的 `[函数]` 定义，客户端连 `/{访问路径}/{账号}` 后执行并返回结果。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use serde_json::{json, Value as J};

use nebula_engine::globaldb::{self, SqlParam, SqlValue};
use nebula_engine::httpd::WsWriter;
use nebula_engine::model::{BuildValue, ExecCtx, SingleValue, SysState};
use nebula_engine::value::{DicVal, Val, Value};
use nebula_engine::ws::{WsConn, WsMessage};
use nebula_engine::{
    httpd, interp, runner, runtime_bus, ApiRequest, ApiResponse, HttpRequest, HttpResponse,
};

use crate::{cfg_get_bool, cfg_get_int, cfg_get_str, err, i, ok, ok_status, s, split_whitelist};

// ===================== 常量 =====================

/// 云工具余额在经济系统中的类型标识。
const MONEY_TYPE: &str = "云工具余额";
const T_USERS: &str = "cloud_tool_users";
const T_SESSIONS: &str = "cloud_tool_sessions";
const T_ORDERS: &str = "cloud_tool_shop_orders";
const T_ITEMS: &str = "cloud_tool_shop_items";
const T_IMAGES: &str = "cloud_tool_images";
const IMAGE_MAX_SIZE: usize = 10 << 20;
const SHOP_PUBLISH_MAX_SIZE: usize = 8 << 20;
const REVIEW_PENDING: i64 = 0;
const REVIEW_APPROVED: i64 = 1;
const REVIEW_REJECTED: i64 = 2;
/// 会话有效期（30 天）：过期后必须重新登录。
const SESSION_TTL_SECS: i64 = 30 * 24 * 3600;
/// 登录失败限流：统计窗口与上限（按用户名）。
const LOGIN_WINDOW_SECS: i64 = 300;
const LOGIN_MAX_FAILURES: u32 = 10;

const USERNAME_RULE_ERR: &str = "账号格式不合法：仅支持字母、数字及 _ - . @，长度 1~32 位";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ===================== 配置快照 =====================

/// `[云工具服务端]` 配置快照。
pub struct ServerCfg {
    pub open: bool,
    /// 访问路径（含前导 `/`，如 `/cloudtool`）。
    pub addr: String,
    pub allow_register: bool,
    pub dic_dir: String,
    pub logout_sec: i64,
    pub debug: bool,
    pub shop_open: bool,
    pub image_host: bool,
    pub shop_review: bool,
    pub image_review: bool,
    pub whitelist: Vec<String>,
}

pub fn config() -> ServerCfg {
    let raw = cfg_get_str("云工具服务端", "访问路径");
    let raw = raw.trim().trim_start_matches('/').to_string();
    let addr = if raw.is_empty() {
        "cloudtool".to_string()
    } else {
        raw
    };
    let dic_dir = {
        let d = cfg_get_str("云工具服务端", "词库目录");
        if d.trim().is_empty() {
            "cloudtool".to_string()
        } else {
            d
        }
    };
    ServerCfg {
        open: cfg_get_bool("云工具服务端", "启用", false),
        addr: format!("/{}", addr),
        allow_register: cfg_get_bool("云工具服务端", "任意账号注册", true),
        dic_dir,
        logout_sec: cfg_get_int("云工具服务端", "断开注销时长", 30),
        debug: cfg_get_bool("云工具服务端", "调试", false),
        shop_open: cfg_get_bool("云工具服务端", "词库商城", false),
        image_host: cfg_get_bool("云工具服务端", "图床", false),
        shop_review: cfg_get_bool("云工具服务端", "词库审核", true),
        image_review: cfg_get_bool("云工具服务端", "图床审核", true),
        whitelist: split_whitelist(&cfg_get_str("云工具服务端", "白名单")),
    }
}

fn in_whitelist(cfg: &ServerCfg, username: &str) -> bool {
    cfg.whitelist.iter().any(|n| n == username)
}

// ===================== 数据表 =====================

/// 创建账号表 / 会话表 / 商品表 / 图片表 / 经济系统表。
pub fn ensure_tables() -> Result<(), String> {
    let stmts = [
        format!(
            "CREATE TABLE IF NOT EXISTS \"{T_USERS}\" (username TEXT PRIMARY KEY, password_hash TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT 0, online_seconds INTEGER NOT NULL DEFAULT 0)"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS \"{T_SESSIONS}\" (token TEXT PRIMARY KEY, username TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT 0)"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS \"{T_ORDERS}\" (username TEXT NOT NULL, item_id TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (username, item_id))"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS \"{T_ITEMS}\" (id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', price INTEGER NOT NULL DEFAULT 0, description TEXT NOT NULL DEFAULT '', content BLOB NOT NULL, created_at INTEGER NOT NULL DEFAULT 0, status INTEGER NOT NULL DEFAULT 1, uploader TEXT NOT NULL DEFAULT '', reviewed_at INTEGER NOT NULL DEFAULT 0, reviewer TEXT NOT NULL DEFAULT '', author TEXT NOT NULL DEFAULT '', intro TEXT NOT NULL DEFAULT '', cover TEXT NOT NULL DEFAULT '', avatar TEXT NOT NULL DEFAULT '')"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS \"{T_IMAGES}\" (name TEXT PRIMARY KEY, ext TEXT NOT NULL DEFAULT '', data BLOB NOT NULL, created_at INTEGER NOT NULL DEFAULT 0, status INTEGER NOT NULL DEFAULT 1, uploader TEXT NOT NULL DEFAULT '', reviewed_at INTEGER NOT NULL DEFAULT 0, reviewer TEXT NOT NULL DEFAULT '')"
        ),
    ];
    for sql in stmts {
        globaldb::exec(&sql, &[])?;
    }
    // 兼容旧表：补列（列已存在时报错忽略）
    let alters = [
        format!("ALTER TABLE \"{T_USERS}\" ADD COLUMN online_seconds INTEGER NOT NULL DEFAULT 0"),
        format!("ALTER TABLE \"{T_USERS}\" ADD COLUMN reviewer INTEGER NOT NULL DEFAULT 0"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN status INTEGER NOT NULL DEFAULT 1"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN uploader TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN reviewed_at INTEGER NOT NULL DEFAULT 0"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN reviewer TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN author TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN intro TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN cover TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_ITEMS}\" ADD COLUMN avatar TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_IMAGES}\" ADD COLUMN status INTEGER NOT NULL DEFAULT 1"),
        format!("ALTER TABLE \"{T_IMAGES}\" ADD COLUMN uploader TEXT NOT NULL DEFAULT ''"),
        format!("ALTER TABLE \"{T_IMAGES}\" ADD COLUMN reviewed_at INTEGER NOT NULL DEFAULT 0"),
        format!("ALTER TABLE \"{T_IMAGES}\" ADD COLUMN reviewer TEXT NOT NULL DEFAULT ''"),
    ];
    for sql in alters {
        let _ = globaldb::exec(&sql, &[]);
    }
    ensure_money()
}

/// 确保 `money` 表存在。
fn ensure_money() -> Result<(), String> {
    globaldb::exec(
        "CREATE TABLE IF NOT EXISTS \"money\" (type TEXT NOT NULL, account TEXT NOT NULL, balance INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (type, account))",
        &[],
    )
    .map(|_| ())
}

// ===================== 云工具词库 =====================

static DIC: OnceLock<Mutex<Option<(Arc<BuildValue>, String)>>> = OnceLock::new();

fn dic_slot() -> &'static Mutex<Option<(Arc<BuildValue>, String)>> {
    DIC.get_or_init(|| Mutex::new(None))
}

fn current_dic() -> Option<(Arc<BuildValue>, String)> {
    dic_slot().lock().unwrap().clone()
}

/// 首次运行时创建词库目录并写入示例词库。
fn ensure_dic_files(dir: &str) -> Result<(), String> {
    let full = std::path::Path::new("private").join(dir);
    if full.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(&full).map_err(|e| e.to_string())?;
    let example = full.join("示例.n");
    if !example.exists() {
        let _ = std::fs::write(
            &example,
            "// 云工具词库目录：此目录下的 .n 文件都会被自动加载\n",
        );
    }
    Ok(())
}

/// 编译云工具词库目录（`$引入 ./*$` 聚合同目录全部 .n）并热替换。
fn build_and_store(dir: &str) -> Result<(), String> {
    let entry = format!("private/{}/main.n", dir);
    let text = "$引入 ./*$".to_string();
    let nd = runner::NebulaDic::from_text(&entry, &text);
    *dic_slot().lock().unwrap() = Some((nd.data.clone(), entry));
    Ok(())
}

/// 读取配置并启动/热更新云工具服务端。
pub fn start() {
    let cfg = config();
    if !cfg.open {
        return;
    }
    if let Err(e) = ensure_tables() {
        nebula_engine::log_plugin_err("cloudtool", &format!("云工具 初始化数据表失败: {}", e));
        return;
    }
    if let Err(e) = ensure_dic_files(&cfg.dic_dir) {
        nebula_engine::log_plugin_err("cloudtool", &format!("云工具 初始化词库目录失败: {}", e));
        return;
    }
    if let Err(e) = build_and_store(&cfg.dic_dir) {
        nebula_engine::log_plugin_err("cloudtool", &format!("云工具 编译词库失败: {}", e));
        return;
    }
    if cfg.debug {
        nebula_engine::log_plugin(
            "cloudtool",
            &format!(
                "云工具 内置服务已启动: 路径={} 词库={} 任意注册={} 白名单={:?}",
                cfg.addr, cfg.dic_dir, cfg.allow_register, cfg.whitelist
            ),
        );
    }
}

/// 热更新云工具词库并向全部在线连接推送「词库已更新」。
pub fn reload_dic() -> Result<(), String> {
    let cfg = config();
    if !cfg.open {
        return Err("云工具服务未开启".to_string());
    }
    ensure_dic_files(&cfg.dic_dir)?;
    build_and_store(&cfg.dic_dir)?;
    notify_dic_updated();
    Ok(())
}

fn notify_dic_updated() {
    let writers = all_writers();
    for w in writers {
        let _ = w.send_text(&json!({ "type": "dic_updated" }).to_string());
    }
}

fn all_writers() -> Vec<WsWriter> {
    let g = conns().lock().unwrap();
    g.values()
        .flat_map(|m| m.values())
        .filter_map(|e| e.lock().ok().map(|e| e.writer.clone()))
        .collect()
}

// ===================== 在线连接与在线时长 =====================

/// 单个在线连接的计时状态。
struct ConnEntry {
    start: Instant,
    flushed: i64,
    writer: WsWriter,
}

static CONNS: OnceLock<Mutex<HashMap<String, HashMap<u64, Arc<Mutex<ConnEntry>>>>>> =
    OnceLock::new();
static CONN_SEQ: AtomicU64 = AtomicU64::new(1);

fn conns() -> &'static Mutex<HashMap<String, HashMap<u64, Arc<Mutex<ConnEntry>>>>> {
    CONNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn elapsed_secs(st: &ConnEntry) -> i64 {
    let total = st.start.elapsed().as_secs() as i64;
    if total <= st.flushed {
        0
    } else {
        total - st.flushed
    }
}

fn add_conn(username: &str, writer: WsWriter) -> u64 {
    let id = CONN_SEQ.fetch_add(1, Ordering::SeqCst);
    let entry = Arc::new(Mutex::new(ConnEntry {
        start: Instant::now(),
        flushed: 0,
        writer,
    }));
    conns()
        .lock()
        .unwrap()
        .entry(username.to_string())
        .or_default()
        .insert(id, entry);
    start_flush_ticker();
    id
}

/// 移除连接并返回其未落库的在线秒数。
fn remove_conn(username: &str, id: u64) -> i64 {
    let mut g = conns().lock().unwrap();
    let Some(set) = g.get_mut(username) else {
        return 0;
    };
    let Some(entry) = set.remove(&id) else {
        return 0;
    };
    if set.is_empty() {
        g.remove(username);
    }
    let st = entry.lock().unwrap();
    elapsed_secs(&st)
}

/// 指定账号当前未落库的在线秒数（account_info 用）。
fn elapsed_online(username: &str) -> i64 {
    let g = conns().lock().unwrap();
    let Some(set) = g.get(username) else {
        return 0;
    };
    set.values().map(|e| elapsed_secs(&e.lock().unwrap())).sum()
}

fn conn_counts() -> HashMap<String, usize> {
    conns()
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.len()))
        .collect()
}

fn start_flush_ticker() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(30));
            flush_online();
        });
    });
}

/// 把全部活跃连接的进行中时长结算落库。
fn flush_online() {
    let mut batch: Vec<(String, i64)> = Vec::new();
    {
        let g = conns().lock().unwrap();
        for (username, set) in g.iter() {
            let mut secs = 0i64;
            for e in set.values() {
                let mut st = e.lock().unwrap();
                let d = elapsed_secs(&st);
                st.flushed += d;
                secs += d;
            }
            if secs > 0 {
                batch.push((username.clone(), secs));
            }
        }
    }
    for (username, secs) in batch {
        add_online_seconds(&username, secs);
    }
}

fn online_seconds(username: &str) -> i64 {
    globaldb::query_row(
        &format!("SELECT online_seconds FROM \"{T_USERS}\" WHERE username=?"),
        &[SqlParam::text(username)],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .unwrap_or(0)
}

fn add_online_seconds(username: &str, secs: i64) {
    if secs <= 0 {
        return;
    }
    let _ = globaldb::exec(
        &format!("UPDATE \"{T_USERS}\" SET online_seconds = online_seconds + ? WHERE username=?"),
        &[SqlParam::int(secs), SqlParam::text(username)],
    );
}

// ===================== 账号 / 会话 =====================

fn valid_username(username: &str) -> bool {
    let mut n = 0usize;
    for c in username.chars() {
        if !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@')) {
            return false;
        }
        n += 1;
    }
    (1..=32).contains(&n)
}

fn password_hash(password: &str) -> String {
    // 客户端提交的是口令摘要；服务端再加随机盐后存哈希，避免库内哈希被直接复用。
    let salt = random_hex(16);
    format!("sha256${salt}${}", sha256_hex(&format!("{salt}{password}")))
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    hex(&h.finalize())
}

/// 常量时间字符串比较（长度不同直接判否）。
fn ct_eq(a: &str, b: &str) -> bool {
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

/// 校验口令摘要：返回 `(是否匹配, 是否需要把旧格式升级为加盐格式)`。
fn verify_password(stored: &str, phash: &str) -> (bool, bool) {
    if let Some(rest) = stored.strip_prefix("sha256$") {
        if let Some((salt, expected)) = rest.split_once('$') {
            let got = sha256_hex(&format!("{salt}{phash}"));
            return (ct_eq(&got, expected), false);
        }
    }
    // 旧数据：无盐单轮 SHA-256，首次成功登录时升级。
    (ct_eq(stored, phash), true)
}

/// 登录失败计数（用户名 -> (次数, 窗口起点)）。
fn login_failures() -> &'static Mutex<HashMap<String, (u32, i64)>> {
    static M: OnceLock<Mutex<HashMap<String, (u32, i64)>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn login_blocked(username: &str) -> bool {
    let mut m = login_failures().lock().unwrap();
    match m.get(username) {
        Some((n, t)) if now_secs() - *t <= LOGIN_WINDOW_SECS => *n >= LOGIN_MAX_FAILURES,
        Some(_) => {
            m.remove(username);
            false
        }
        None => false,
    }
}

fn note_login_failure(username: &str) {
    let mut m = login_failures().lock().unwrap();
    let e = m
        .entry(username.to_string())
        .or_insert((0, now_secs()));
    if now_secs() - e.1 > LOGIN_WINDOW_SECS {
        *e = (0, now_secs());
    }
    e.0 += 1;
}

fn clear_login_failures(username: &str) {
    login_failures().lock().unwrap().remove(username);
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn random_hex(n: usize) -> String {
    use rand::RngCore;
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    hex(&b)
}

/// 登录或注册。
fn login_or_register(cfg: &ServerCfg, username: &str, phash: &str) -> Result<bool, String> {
    let username = username.trim();
    if username.is_empty() || phash.is_empty() {
        return Err("账号和密码不能为空".to_string());
    }
    if !valid_username(username) {
        return Err(USERNAME_RULE_ERR.to_string());
    }
    if !cfg.whitelist.is_empty() && !in_whitelist(cfg, username) {
        return Err("账号不在白名单".to_string());
    }
    if login_blocked(username) {
        return Err("登录失败次数过多，请稍后重试".to_string());
    }
    let stored = globaldb::query_row(
        &format!("SELECT password_hash FROM \"{T_USERS}\" WHERE username=?"),
        &[SqlParam::text(username)],
    )
    .map_err(|e| e)?;
    if let Some(row) = stored {
        let s = row.first().map(|v| v.as_str()).unwrap_or_default();
        let (ok, needs_upgrade) = verify_password(&s, phash);
        if !ok {
            note_login_failure(username);
            return Err("账号或密码错误".to_string());
        }
        if needs_upgrade {
            // 旧的无盐哈希：登录成功后立即升级为加盐格式。
            let _ = globaldb::exec(
                &format!("UPDATE \"{T_USERS}\" SET password_hash=? WHERE username=?"),
                &[
                    SqlParam::text(password_hash(phash)),
                    SqlParam::text(username),
                ],
            );
        }
        clear_login_failures(username);
        return Ok(false);
    }
    if !cfg.allow_register {
        return Err("账号未注册且未开启任意账号注册".to_string());
    }
    globaldb::exec(
        &format!(
            "INSERT INTO \"{T_USERS}\" (username, password_hash, created_at) VALUES (?, ?, ?)"
        ),
        &[
            SqlParam::text(username),
            SqlParam::text(password_hash(phash)),
            SqlParam::int(now_secs()),
        ],
    )
    .map_err(|_| "注册失败".to_string())?;
    Ok(true)
}

fn create_token(username: &str) -> Result<String, String> {
    let token = random_hex(16);
    globaldb::exec(
        &format!("INSERT INTO \"{T_SESSIONS}\" (token, username, created_at) VALUES (?, ?, ?)"),
        &[
            SqlParam::text(token.clone()),
            SqlParam::text(username),
            SqlParam::int(now_secs()),
        ],
    )?;
    Ok(token)
}

fn validate_token(token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let row = globaldb::query_row(
        &format!("SELECT username, created_at FROM \"{T_SESSIONS}\" WHERE token=?"),
        &[SqlParam::text(token)],
    )
    .ok()
    .flatten()?;
    let username = row.first().map(|v| v.as_str()).unwrap_or_default();
    let created = row.get(1).map(|v| v.as_i64()).unwrap_or(0);
    if username.is_empty() || now_secs() - created > SESSION_TTL_SECS {
        return None;
    }
    Some(username)
}

fn delete_token(token: &str) {
    let _ = globaldb::exec(
        &format!("DELETE FROM \"{T_SESSIONS}\" WHERE token=?"),
        &[SqlParam::text(token)],
    );
}

fn is_reviewer(username: &str) -> bool {
    globaldb::query_row(
        &format!("SELECT reviewer FROM \"{T_USERS}\" WHERE username=?"),
        &[SqlParam::text(username)],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .map(|v| v != 0)
    .unwrap_or(false)
}

// ===================== 余额 =====================

fn money_balance(username: &str) -> String {
    globaldb::query_row(
        "SELECT balance FROM \"money\" WHERE type=? AND account=?",
        &[SqlParam::text(MONEY_TYPE), SqlParam::text(username)],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .map(|b| b.to_string())
    .unwrap_or_else(|| "0".to_string())
}

/// 直接设置账号余额（不存在则创建）。面板手动改余额用。
pub fn set_balance(username: &str, balance: i64) -> Result<(), String> {
    let username = username.trim();
    if username.is_empty() {
        return Err("账号不能为空".to_string());
    }
    if balance < 0 {
        return Err("余额不能为负数".to_string());
    }
    ensure_money()?;
    let n = globaldb::exec(
        "UPDATE \"money\" SET balance=? WHERE type=? AND account=?",
        &[
            SqlParam::int(balance),
            SqlParam::text(MONEY_TYPE),
            SqlParam::text(username),
        ],
    )?;
    if n == 0 {
        globaldb::exec(
            "INSERT INTO \"money\" (type, account, balance) VALUES (?, ?, ?)",
            &[
                SqlParam::text(MONEY_TYPE),
                SqlParam::text(username),
                SqlParam::int(balance),
            ],
        )?;
    }
    Ok(())
}

// ===================== 词库商城 =====================

/// 规范化商品 ID。
fn shop_safe_id(name: &str) -> String {
    let name = name.trim();
    let name = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | ' ') {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    let out = out.trim_matches(|c| c == '.' || c == ' ').to_string();
    if out.is_empty() || out == "." || out == ".." {
        return String::new();
    }
    out.chars().take(60).collect()
}

/// 去掉内容开头已有的 `//@` 元数据行。
fn shop_strip_meta(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut i = 0;
    while i < lines.len() && i < 50 {
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with("//@") {
            i += 1;
            continue;
        }
        break;
    }
    lines[i..].join("\n")
}

fn shop_exists(id: &str) -> bool {
    globaldb::query_row(
        &format!("SELECT COUNT(*) FROM \"{T_ITEMS}\" WHERE id=?"),
        &[SqlParam::text(id)],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .unwrap_or(0)
        > 0
}

fn shop_purchased(username: &str, id: &str) -> bool {
    globaldb::query_row(
        &format!("SELECT COUNT(*) FROM \"{T_ORDERS}\" WHERE username=? AND item_id=?"),
        &[SqlParam::text(username), SqlParam::text(id)],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .unwrap_or(0)
        > 0
}

struct ShopItem {
    id: String,
    name: String,
    price: i64,
    desc: String,
    author: String,
    intro: String,
    cover: String,
    avatar: String,
}

fn shop_list_items() -> Vec<ShopItem> {
    let rows = globaldb::query(
        &format!(
            "SELECT id, name, price, description, author, intro, cover, avatar FROM \"{T_ITEMS}\" WHERE status=? ORDER BY id"
        ),
        &[SqlParam::int(REVIEW_APPROVED)],
    )
    .unwrap_or_default();
    rows.into_iter()
        .map(|r| ShopItem {
            id: r.first().map(|v| v.as_str()).unwrap_or_default(),
            name: r.get(1).map(|v| v.as_str()).unwrap_or_default(),
            price: r.get(2).map(|v| v.as_i64()).unwrap_or(0),
            desc: r.get(3).map(|v| v.as_str()).unwrap_or_default(),
            author: r.get(4).map(|v| v.as_str()).unwrap_or_default(),
            intro: r.get(5).map(|v| v.as_str()).unwrap_or_default(),
            cover: r.get(6).map(|v| v.as_str()).unwrap_or_default(),
            avatar: r.get(7).map(|v| v.as_str()).unwrap_or_default(),
        })
        .collect()
}

fn shop_find(id: &str) -> Option<ShopItem> {
    let row = globaldb::query_row(
        &format!(
            "SELECT id, name, price, description, author, intro, cover, avatar FROM \"{T_ITEMS}\" WHERE id=? AND status=?"
        ),
        &[SqlParam::text(id), SqlParam::int(REVIEW_APPROVED)],
    )
    .ok()
    .flatten()?;
    Some(ShopItem {
        id: row.first().map(|v| v.as_str()).unwrap_or_default(),
        name: row.get(1).map(|v| v.as_str()).unwrap_or_default(),
        price: row.get(2).map(|v| v.as_i64()).unwrap_or(0),
        desc: row.get(3).map(|v| v.as_str()).unwrap_or_default(),
        author: row.get(4).map(|v| v.as_str()).unwrap_or_default(),
        intro: row.get(5).map(|v| v.as_str()).unwrap_or_default(),
        cover: row.get(6).map(|v| v.as_str()).unwrap_or_default(),
        avatar: row.get(7).map(|v| v.as_str()).unwrap_or_default(),
    })
}

fn shop_list_json(username: &str) -> String {
    let list: Vec<J> = shop_list_items()
        .into_iter()
        .map(|it| {
            json!({
                "id": it.id,
                "name": it.name,
                "price": it.price,
                "desc": it.desc,
                "author": it.author,
                "intro": it.intro,
                "cover": it.cover,
                "avatar": it.avatar,
                "purchased": shop_purchased(username, &it.id),
            })
        })
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string())
}

fn shop_buy(username: &str, item_id: &str) -> Result<(), String> {
    let item_id = item_id.trim();
    if item_id.is_empty() {
        return Err("商品不能为空".to_string());
    }
    let Some(it) = shop_find(item_id) else {
        return Err("商品不存在".to_string());
    };
    if shop_purchased(username, item_id) {
        return Ok(());
    }
    if it.price > 0 {
        let n = globaldb::exec(
            "UPDATE \"money\" SET balance = balance - ? WHERE type=? AND account=? AND balance >= ?",
            &[
                SqlParam::int(it.price),
                SqlParam::text(MONEY_TYPE),
                SqlParam::text(username),
                SqlParam::int(it.price),
            ],
        )?;
        if n == 0 {
            return Err("余额不足".to_string());
        }
    }
    globaldb::exec(
        &format!(
            "INSERT OR IGNORE INTO \"{T_ORDERS}\" (username, item_id, created_at) VALUES (?, ?, ?)"
        ),
        &[
            SqlParam::text(username),
            SqlParam::text(item_id),
            SqlParam::int(now_secs()),
        ],
    )?;
    Ok(())
}

fn shop_download(username: &str, item_id: &str) -> Result<String, String> {
    let item_id = item_id.trim();
    if item_id.is_empty() {
        return Err("商品不能为空".to_string());
    }
    let Some(it) = shop_find(item_id) else {
        return Err("商品不存在".to_string());
    };
    if it.price > 0 && !shop_purchased(username, item_id) {
        return Err("尚未购买该词库".to_string());
    }
    let row = globaldb::query_row(
        &format!("SELECT content FROM \"{T_ITEMS}\" WHERE id=?"),
        &[SqlParam::text(item_id)],
    )
    .map_err(|_| "读取词库失败".to_string())?;
    Ok(row
        .and_then(|r| r.first().map(|v| v.as_str()))
        .unwrap_or_default())
}

/// 发布词库。
fn shop_publish(cfg: &ServerCfg, username: &str, msg: &J) -> Result<String, String> {
    let data = j_str(msg, "data");
    if data.trim().is_empty() {
        return Err("词库内容不能为空".to_string());
    }
    let raw = decode_b64(&data).ok_or_else(|| "词库内容不是合法的 base64".to_string())?;
    if raw.is_empty() {
        return Err("词库内容为空".to_string());
    }
    if raw.len() > SHOP_PUBLISH_MAX_SIZE {
        return Err("词库过大（最大 8MB）".to_string());
    }
    let file_name = j_args(msg)
        .first()
        .cloned()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let id = shop_safe_id(&file_name);
    if id.is_empty() {
        return Err("词库文件名不合法".to_string());
    }
    if shop_exists(&id) {
        return Err("同名词库已存在，请修改文件名后重试".to_string());
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    let nd = runner::NebulaDic::from_text(&id, &text);
    let info = nd.read_info().map_err(|e| e.to_string())?;
    // 发布弹窗传来的自定义信息（名称 / 价格 / 描述 / 作者 / 介绍 / 背景 / 头像），空则回退到词库信息。
    let args = j_args(msg);
    let arg = |i: usize| {
        args.get(i)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let all = nd.read_info_all().unwrap_or(serde_json::Value::Null);
    let pick = |k: &str| {
        all.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let first = |keys: &[&str]| {
        keys.iter()
            .map(|k| pick(k))
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    let mut name = arg(1);
    if name.is_empty() {
        name = info
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
    }
    if name.is_empty() {
        name = id.clone();
    }
    let price = match arg(2).parse::<i64>() {
        Ok(p) if p >= 0 => p,
        _ => info.get("price").and_then(|v| v.as_i64()).unwrap_or(0),
    };
    let desc = match arg(3) {
        v if !v.is_empty() => v,
        _ => info
            .get("desc")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    };
    let author = match arg(4) {
        v if !v.is_empty() => v,
        _ => pick("作者"),
    };
    let intro = match arg(5) {
        v if !v.is_empty() => v,
        _ => {
            let v = first(&["介绍", "简介"]);
            if v.is_empty() {
                desc.clone()
            } else {
                v
            }
        }
    };
    let cover = match arg(6) {
        v if !v.is_empty() => v,
        _ => first(&["背景", "背景图"]),
    };
    let avatar = match arg(7) {
        v if !v.is_empty() => v,
        _ => first(&["头像", "头像图"]),
    };
    // 元数据行按行存储，去掉值里的换行
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    let status = if cfg.shop_review {
        REVIEW_PENDING
    } else {
        REVIEW_APPROVED
    };
    let content = format!(
        "//@名称: {}\n//@价格: {}\n//@描述: {}\n//@作者: {}\n//@介绍: {}\n//@背景: {}\n//@头像: {}\n{}",
        one_line(&name),
        price,
        one_line(&desc),
        one_line(&author),
        one_line(&intro),
        one_line(&cover),
        one_line(&avatar),
        shop_strip_meta(&text)
    );
    globaldb::exec(
        &format!("INSERT INTO \"{T_ITEMS}\" (id, name, price, description, content, created_at, status, uploader, author, intro, cover, avatar) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
        &[
            SqlParam::text(id),
            SqlParam::text(name),
            SqlParam::int(price),
            SqlParam::text(desc),
            SqlParam::blob(content.into_bytes()),
            SqlParam::int(now_secs()),
            SqlParam::int(status),
            SqlParam::text(username),
            SqlParam::text(author),
            SqlParam::text(intro),
            SqlParam::text(cover),
            SqlParam::text(avatar),
        ],
    )?;
    if status == REVIEW_PENDING {
        Ok("发布成功，等待审核通过后上架".to_string())
    } else {
        Ok("发布成功".to_string())
    }
}

// ===================== 图床 =====================

fn image_ext_by_type(content_type: &str) -> &'static str {
    match content_type.split(';').next().unwrap_or("").trim() {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/bmp" => ".bmp",
        "image/svg+xml" => ".svg",
        _ => "",
    }
}

fn image_ext_by_name(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    for ext in [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg"] {
        if lower.ends_with(ext) {
            return ext;
        }
    }
    ""
}

fn image_mime_by_ext(ext: &str) -> &'static str {
    match ext.to_lowercase().as_str() {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".bmp" => "image/bmp",
        ".svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// 上传图片并返回外链 URL。
fn image_upload(
    cfg: &ServerCfg,
    host: &str,
    username: &str,
    msg: &J,
) -> Result<(String, bool), String> {
    let data = j_str(msg, "data");
    if data.is_empty() {
        return Err("图片数据不能为空".to_string());
    }
    let raw = decode_b64(&data).ok_or_else(|| "图片数据不是合法的 base64".to_string())?;
    if raw.is_empty() {
        return Err("图片数据为空".to_string());
    }
    if raw.len() > IMAGE_MAX_SIZE {
        return Err("图片过大（最大 10MB）".to_string());
    }
    let mut ext = image_ext_by_type(detect_content_type(&raw));
    if let Some(a) = j_args(msg).first() {
        let e = image_ext_by_name(a);
        if !e.is_empty() {
            ext = e;
        }
    }
    if ext.is_empty() {
        return Err("不支持的图片类型".to_string());
    }
    let status = if cfg.image_review {
        REVIEW_PENDING
    } else {
        REVIEW_APPROVED
    };
    let name = format!("{}_{}{}", now_nanos(), random_hex(6), ext);
    globaldb::exec(
        &format!("INSERT INTO \"{T_IMAGES}\" (name, ext, data, created_at, status, uploader) VALUES (?, ?, ?, ?, ?, ?)"),
        &[
            SqlParam::text(name.clone()),
            SqlParam::text(ext),
            SqlParam::blob(raw),
            SqlParam::int(now_secs()),
            SqlParam::int(status),
            SqlParam::text(username),
        ],
    )?;
    let url = format!("http://{}{}/image/{}", host, cfg.addr, name);
    Ok((url, status == REVIEW_PENDING))
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// 极简图片类型探测（常见子集）。
fn detect_content_type(data: &[u8]) -> &'static str {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        return "image/png";
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if data.starts_with(b"GIF8") {
        return "image/gif";
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return "image/webp";
    }
    if data.starts_with(b"BM") {
        return "image/bmp";
    }
    let head = String::from_utf8_lossy(&data[..data.len().min(200)]);
    if head.trim_start().starts_with("<svg") || head.contains("<svg") {
        return "image/svg+xml";
    }
    "application/octet-stream"
}

// ===================== 资源管理 / 审核 =====================

/// 资源表名与主键列。
fn resource_table(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "shop" => Some((T_ITEMS, "id")),
        "image" => Some((T_IMAGES, "name")),
        _ => None,
    }
}

struct ResourceFilter {
    where_sql: String,
    args: Vec<SqlParam>,
}

/// 按状态（-1 全部）与关键字拼查询条件。
fn resource_where(keyword: &str, status: i64) -> ResourceFilter {
    let mut conds: Vec<String> = Vec::new();
    let mut args: Vec<SqlParam> = Vec::new();
    if status >= 0 {
        conds.push("status=?".to_string());
        args.push(SqlParam::int(status));
    }
    let keyword = keyword.trim();
    if !keyword.is_empty() {
        conds.push("name LIKE ?".to_string());
        args.push(SqlParam::text(format!("%{}%", keyword)));
    }
    let where_sql = if conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conds.join(" AND "))
    };
    ResourceFilter { where_sql, args }
}

fn norm_page(page: i64, page_size: i64) -> (i64, i64) {
    (
        if page < 1 { 1 } else { page },
        if page_size <= 0 { 20 } else { page_size },
    )
}

fn list_shop_resources(
    keyword: &str,
    status: i64,
    page: i64,
    page_size: i64,
) -> Result<(Vec<J>, i64), String> {
    let f = resource_where(keyword, status);
    let total = globaldb::query_row(
        &format!("SELECT COUNT(*) FROM \"{T_ITEMS}\"{}", f.where_sql),
        &f.args,
    )?
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .unwrap_or(0);
    let (page, page_size) = norm_page(page, page_size);
    let mut args = f.args.clone();
    args.push(SqlParam::int(page_size));
    args.push(SqlParam::int((page - 1) * page_size));
    let rows = globaldb::query(
        &format!(
            "SELECT id, name, price, description, uploader, created_at, status, reviewer, reviewed_at FROM \"{T_ITEMS}\"{} ORDER BY created_at DESC, id ASC LIMIT ? OFFSET ?",
            f.where_sql
        ),
        &args,
    )?;
    let list = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": sv(&r, 0), "name": sv(&r, 1), "price": si(&r, 2), "desc": sv(&r, 3),
                "uploader": sv(&r, 4), "created_at": si(&r, 5), "status": si(&r, 6),
                "reviewer": sv(&r, 7), "reviewed_at": si(&r, 8),
            })
        })
        .collect();
    Ok((list, total))
}

fn list_image_resources(
    keyword: &str,
    status: i64,
    page: i64,
    page_size: i64,
) -> Result<(Vec<J>, i64), String> {
    let f = resource_where(keyword, status);
    let total = globaldb::query_row(
        &format!("SELECT COUNT(*) FROM \"{T_IMAGES}\"{}", f.where_sql),
        &f.args,
    )?
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .unwrap_or(0);
    let (page, page_size) = norm_page(page, page_size);
    let addr = config().addr;
    let mut args = f.args.clone();
    args.push(SqlParam::int(page_size));
    args.push(SqlParam::int((page - 1) * page_size));
    let rows = globaldb::query(
        &format!(
            "SELECT name, LENGTH(data), uploader, created_at, status, reviewer, reviewed_at FROM \"{T_IMAGES}\"{} ORDER BY created_at DESC, name ASC LIMIT ? OFFSET ?",
            f.where_sql
        ),
        &args,
    )?;
    let list = rows
        .into_iter()
        .map(|r| {
            let name = sv(&r, 0);
            json!({
                "name": name, "path": format!("{}/image/{}", addr, name), "size": si(&r, 1),
                "uploader": sv(&r, 2), "created_at": si(&r, 3), "status": si(&r, 4),
                "reviewer": sv(&r, 5), "reviewed_at": si(&r, 6),
            })
        })
        .collect();
    Ok((list, total))
}

/// 分页列出资源（kind: shop|image）。
pub fn list_resources(
    kind: &str,
    keyword: &str,
    status: i64,
    page: i64,
    page_size: i64,
) -> Result<(Vec<J>, i64), String> {
    ensure_tables()?;
    match kind {
        "shop" => list_shop_resources(keyword, status, page, page_size),
        "image" => list_image_resources(keyword, status, page, page_size),
        _ => Err("资源类型不合法".to_string()),
    }
}

/// 审核动作（approve|reject|delete）。
pub fn review_resource(kind: &str, id: &str, action: &str, reviewer: &str) -> Result<(), String> {
    ensure_tables()?;
    let (table, id_col) = resource_table(kind).ok_or_else(|| "资源类型不合法".to_string())?;
    let id = id.trim();
    if id.is_empty() {
        return Err("资源标识不能为空".to_string());
    }
    match action {
        "delete" => {
            globaldb::exec(
                &format!("DELETE FROM \"{}\" WHERE {}=?", table, id_col),
                &[SqlParam::text(id)],
            )?;
            Ok(())
        }
        "approve" | "reject" => {
            let status = if action == "reject" {
                REVIEW_REJECTED
            } else {
                REVIEW_APPROVED
            };
            let n = globaldb::exec(
                &format!(
                    "UPDATE \"{}\" SET status=?, reviewer=?, reviewed_at=? WHERE {}=?",
                    table, id_col
                ),
                &[
                    SqlParam::int(status),
                    SqlParam::text(reviewer),
                    SqlParam::int(now_secs()),
                    SqlParam::text(id),
                ],
            )?;
            if n == 0 {
                return Err("资源不存在".to_string());
            }
            Ok(())
        }
        _ => Err("审核动作不合法".to_string()),
    }
}

/// 资源内容预览：词库返回文本，图床返回 base64 data URL。
pub fn resource_content(kind: &str, id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("资源标识不能为空".to_string());
    }
    match kind {
        "shop" => {
            let row = globaldb::query_row(
                &format!("SELECT content FROM \"{T_ITEMS}\" WHERE id=?"),
                &[SqlParam::text(id)],
            )?;
            let content = row
                .and_then(|r| r.first().map(|v| v.as_blob()))
                .ok_or_else(|| "词库不存在".to_string())?;
            const MAX_PREVIEW: usize = 256 << 10;
            if content.len() > MAX_PREVIEW {
                let mut s = String::from_utf8_lossy(&content[..MAX_PREVIEW]).into_owned();
                s.push_str("\n\n……（内容过长，仅显示前 256KB）");
                Ok(s)
            } else {
                Ok(String::from_utf8_lossy(&content).into_owned())
            }
        }
        "image" => {
            let row = globaldb::query_row(
                &format!("SELECT data, ext FROM \"{T_IMAGES}\" WHERE name=?"),
                &[SqlParam::text(id)],
            )?;
            let r = row.ok_or_else(|| "图片不存在".to_string())?;
            let data = r.first().map(|v| v.as_blob()).unwrap_or_default();
            let ext = r.get(1).map(|v| v.as_str()).unwrap_or_default();
            if data.len() > 4 << 20 {
                return Err("图片过大（超过 4MB），无法预览".to_string());
            }
            Ok(format!(
                "data:{};base64,{}",
                image_mime_by_ext(&ext),
                B64.encode(&data)
            ))
        }
        _ => Err("资源类型不合法".to_string()),
    }
}

// ===================== 账号管理（面板） =====================

/// 分页列出账号（含实时连接状态、白名单、审核员、余额）。
pub fn list_accounts(keyword: &str, page: i64, page_size: i64) -> Result<(Vec<J>, i64), String> {
    ensure_tables()?;
    let cfg = config();
    let counts = conn_counts();
    let keyword = keyword.trim();
    let where_sql = if keyword.is_empty() {
        String::new()
    } else {
        " WHERE u.username LIKE ?".to_string()
    };
    let mut where_args: Vec<SqlParam> = Vec::new();
    if !keyword.is_empty() {
        where_args.push(SqlParam::text(format!("%{}%", keyword)));
    }
    let total = globaldb::query_row(
        &format!("SELECT COUNT(*) FROM \"{T_USERS}\" u{}", where_sql),
        &where_args,
    )?
    .and_then(|r| r.first().map(|v| v.as_i64()))
    .unwrap_or(0);
    let (page, page_size) = norm_page(page, page_size);
    let mut args: Vec<SqlParam> = vec![SqlParam::text(MONEY_TYPE)];
    args.extend(where_args);
    args.push(SqlParam::int(page_size));
    args.push(SqlParam::int((page - 1) * page_size));
    let rows = globaldb::query(
        &format!(
            "SELECT u.username, u.created_at, u.online_seconds, u.reviewer, IFNULL(m.balance, 0) \
             FROM \"{T_USERS}\" u LEFT JOIN \"money\" m ON m.type=? AND m.account=u.username{} \
             ORDER BY u.created_at DESC, u.username ASC LIMIT ? OFFSET ?",
            where_sql
        ),
        &args,
    )?;
    let list = rows
        .into_iter()
        .map(|r| {
            let username = sv(&r, 0);
            let conn_count = counts.get(&username).copied().unwrap_or(0);
            json!({
                "username": username,
                "created_at": si(&r, 1),
                "online_seconds": si(&r, 2),
                "online": conn_count > 0,
                "conn_count": conn_count,
                "whitelisted": in_whitelist(&cfg, &sv(&r, 0)),
                "reviewer": si(&r, 3) != 0,
                "balance": si(&r, 4).to_string(),
            })
        })
        .collect();
    Ok((list, total))
}

/// 强制断开账号：删除其 token 并关闭全部在线连接。
pub fn disconnect_account(username: &str) -> Result<(), String> {
    let username = username.trim();
    if username.is_empty() {
        return Err("账号不能为空".to_string());
    }
    let _ = globaldb::exec(
        &format!("DELETE FROM \"{T_SESSIONS}\" WHERE username=?"),
        &[SqlParam::text(username)],
    );
    let entries: Vec<Arc<Mutex<ConnEntry>>> = {
        let mut g = conns().lock().unwrap();
        g.remove(username)
            .map(|m| m.into_values().collect())
            .unwrap_or_default()
    };
    let mut secs = 0i64;
    for e in entries {
        {
            let st = e.lock().unwrap();
            secs += elapsed_secs(&st);
            let _ = st.writer.send_close();
            st.writer.shutdown();
        }
    }
    if secs > 0 {
        add_online_seconds(username, secs);
    }
    Ok(())
}

/// 删除账号（可选同时删除余额）。
pub fn delete_account(username: &str, delete_balance: bool) -> Result<(), String> {
    disconnect_account(username)?;
    let username = username.trim();
    if delete_balance {
        ensure_money()?;
        globaldb::exec(
            "DELETE FROM \"money\" WHERE type=? AND account=?",
            &[SqlParam::text(MONEY_TYPE), SqlParam::text(username)],
        )?;
    }
    globaldb::exec(
        &format!("DELETE FROM \"{T_USERS}\" WHERE username=?"),
        &[SqlParam::text(username)],
    )?;
    Ok(())
}

/// 清空全部账号（白名单内保留），返回 (删除数, 保留数)。
pub fn clear_accounts() -> Result<(i64, i64), String> {
    let cfg = config();
    ensure_tables()?;
    let rows = globaldb::query(&format!("SELECT username FROM \"{T_USERS}\""), &[])?;
    let mut del = Vec::new();
    let mut kept = 0i64;
    for r in rows {
        let u = sv(&r, 0);
        if in_whitelist(&cfg, &u) {
            kept += 1;
        } else {
            del.push(u);
        }
    }
    let n = del.len() as i64;
    for u in del {
        delete_account(&u, true)?;
    }
    Ok((n, kept))
}

/// 重命名账号（先断连，白名单与余额迁移）。
pub fn rename_account(old: &str, new: &str) -> Result<(), String> {
    let old = old.trim();
    let new = new.trim();
    if old.is_empty() || new.is_empty() {
        return Err("账号不能为空".to_string());
    }
    if !valid_username(new) {
        return Err(USERNAME_RULE_ERR.to_string());
    }
    if old == new {
        return Ok(());
    }
    ensure_tables()?;
    let exists = |u: &str| -> i64 {
        globaldb::query_row(
            &format!("SELECT COUNT(*) FROM \"{T_USERS}\" WHERE username=?"),
            &[SqlParam::text(u)],
        )
        .ok()
        .flatten()
        .and_then(|r| r.first().map(|v| v.as_i64()))
        .unwrap_or(0)
    };
    if exists(old) == 0 {
        return Err("账号不存在".to_string());
    }
    if exists(new) > 0 {
        return Err("新账号名已存在".to_string());
    }
    disconnect_account(old)?;
    let cfg = config();
    if in_whitelist(&cfg, old) {
        set_whitelist(old, false)?;
        set_whitelist(new, true)?;
    }
    globaldb::exec(
        "UPDATE \"money\" SET account=? WHERE type=? AND account=?",
        &[
            SqlParam::text(new),
            SqlParam::text(MONEY_TYPE),
            SqlParam::text(old),
        ],
    )?;
    globaldb::exec(
        &format!("UPDATE \"{T_USERS}\" SET username=? WHERE username=?"),
        &[SqlParam::text(new), SqlParam::text(old)],
    )?;
    Ok(())
}

/// 重置密码（明文 → SHA-256 落库；先断连）。
pub fn reset_password(username: &str, password: &str) -> Result<(), String> {
    let username = username.trim();
    if username.is_empty() {
        return Err("账号不能为空".to_string());
    }
    let password = password.trim();
    if password.len() < 3 || password.len() > 64 {
        return Err("密码长度需为 3~64 位".to_string());
    }
    disconnect_account(username)?;
    ensure_tables()?;
    let n = globaldb::exec(
        &format!("UPDATE \"{T_USERS}\" SET password_hash=? WHERE username=?"),
        &[
            SqlParam::text(password_hash(password)),
            SqlParam::text(username),
        ],
    )?;
    if n == 0 {
        return Err("账号不存在".to_string());
    }
    Ok(())
}

/// 授予/取消审核权限。
pub fn set_reviewer(username: &str, reviewer: bool) -> Result<(), String> {
    let username = username.trim();
    if username.is_empty() {
        return Err("账号不能为空".to_string());
    }
    ensure_tables()?;
    let n = globaldb::exec(
        &format!("UPDATE \"{T_USERS}\" SET reviewer=? WHERE username=?"),
        &[
            SqlParam::int(if reviewer { 1 } else { 0 }),
            SqlParam::text(username),
        ],
    )?;
    if n == 0 {
        return Err("账号不存在".to_string());
    }
    Ok(())
}

// ===================== 白名单 =====================

/// 加入/移出白名单（写回 config.yaml，立即生效）。
pub fn set_whitelist(username: &str, add: bool) -> Result<bool, String> {
    let username = username.trim();
    if username.is_empty() {
        return Err("账号不能为空".to_string());
    }
    if !valid_username(username) {
        return Err(USERNAME_RULE_ERR.to_string());
    }
    let current = cfg_get_str("云工具服务端", "白名单");
    let mut list = split_whitelist(&current);
    let present = list.iter().any(|n| n == username);
    if present == add {
        return Ok(present);
    }
    if add {
        list.push(username.to_string());
    } else {
        list.retain(|n| n != username);
    }
    crate::cfg_set("云工具服务端", "白名单", &list.join(",")).map_err(|e| e)?;
    Ok(add)
}

/// 分页列出白名单（按账号名排序）。
pub fn list_whitelist(keyword: &str, page: i64, page_size: i64) -> (Vec<String>, i64) {
    let keyword = keyword.trim();
    let mut names: Vec<String> = split_whitelist(&cfg_get_str("云工具服务端", "白名单"))
        .into_iter()
        .filter(|n| keyword.is_empty() || n.contains(keyword))
        .collect();
    names.sort();
    let total = names.len() as i64;
    let (page, page_size) = norm_page(page, page_size);
    let start = (page - 1) * page_size;
    if start >= total {
        return (Vec::new(), total);
    }
    let end = (start + page_size).min(total);
    (names[start as usize..end as usize].to_vec(), total)
}

// ===================== 云函数执行 =====================

/// 扫描词库全部 `[函数]` / `[公开函数]`，返回 名称 -> {rule, desc} JSON。
fn list_funcs_json() -> String {
    let Some((data, _)) = current_dic() else {
        return "{}".to_string();
    };
    let mut m = serde_json::Map::new();
    for cat in ["函数", "公开函数"] {
        if let Some(items) = data.dic_funcs.get(cat) {
            for item in items {
                let rule = if item.param_rule.is_empty() {
                    "0".to_string()
                } else {
                    item.param_rule.clone()
                };
                let mut info = serde_json::Map::new();
                info.insert("rule".to_string(), J::String(rule));
                if !item.desc.is_empty() {
                    info.insert("desc".to_string(), J::String(item.desc.clone()));
                }
                m.insert(item.trigger.clone(), J::Object(info));
            }
        }
    }
    J::Object(m).to_string()
}

/// 执行云函数 `[函数] name`（注入 `%账号%` 与 `%参数1%..%参数N%`）。
fn call_func(username: &str, name: &str, args: &[String]) -> Result<String, String> {
    let Some((data, dic_path)) = current_dic() else {
        return Err("云工具词库未就绪".to_string());
    };
    let idx = data.get_func_index();
    let entry = match interp::run_func_indexed(&idx, name, args.len(), None) {
        interp::FuncLookup::Found { entry, .. } => entry,
        interp::FuncLookup::ParamErr { rule, .. } => {
            return Err(format!("参数数量错误(需要{}，实际{})", rule, args.len()))
        }
        interp::FuncLookup::None => return Err(format!("未找到云函数: {}", name)),
    };
    let mut full = vec![name.to_string()];
    full.extend(args.iter().cloned());
    let text = full.join(" ");
    let trigger = entry.trigger.clone();

    let g = Val::arc();
    g.set_raw("_词库路径_", Value::Str(dic_path));
    let p = Val::arc();
    p.set("触发", Value::Str(trigger.clone()));
    p.set("触发词", Value::Str(text.clone()));
    p.set("账号", Value::Str(username.to_string()));
    fill_trigger_vars(&p, &text, &trigger);

    let ctx = ExecCtx {
        dic: data.clone(),
        val: DicVal {
            scope: {
                if p.parent().is_none() {
                    p.set_parent(Some(g));
                }
                p
            },
        },
        sys: SysState::new(),
        output: SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: entry.owner.clone(),
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);
    Ok(interp::dic_run_line(&ctx, &entry.text, &entry.line_nums))
}

/// 由服务端内部触发 `[系统]` 事件（注入 `%账号%`，不经函数索引）。
fn call_event(username: &str, trigger: &str) -> Result<String, String> {
    let Some((data, dic_path)) = current_dic() else {
        return Err("云工具词库未就绪".to_string());
    };
    let entry = interp::run_for(
        data.dic_funcs
            .get("系统")
            .map(|v| v.as_slice())
            .unwrap_or(&[]),
        trigger,
        0,
    );
    let owner = match &entry {
        Some((_, _, i)) => data
            .dic_funcs
            .get("系统")
            .and_then(|v| v.get(*i))
            .and_then(|e| e.owner.clone()),
        None => None,
    };
    let (text, mt) = match entry {
        Some((t, tt, _)) => (t, tt),
        None => (Vec::new(), String::new()),
    };
    let g = Val::arc();
    g.set_raw("_词库路径_", Value::Str(dic_path));
    let p = Val::arc();
    p.set("账号", Value::Str(username.to_string()));
    p.set("触发词", Value::Str(trigger.to_string()));
    p.set("触发", Value::Str(mt));
    let ctx = ExecCtx {
        dic: data.clone(),
        val: DicVal {
            scope: {
                if p.parent().is_none() {
                    p.set_parent(Some(g));
                }
                p
            },
        },
        sys: SysState::new(),
        output: SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner,
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);
    Ok(interp::dic_run_line(&ctx, &text, &[]))
}

/// 设置 括号0/括号N 与 参数0..N。
fn fill_trigger_vars(p: &Val, msg: &str, trigger: &str) {
    p.set("括号0", Value::Str(msg.to_string()));
    if let Ok(re) = regex::Regex::new(&format!("^{}$", trigger)) {
        if let Some(caps) = re.captures(msg) {
            for i in 1..caps.len() {
                if let Some(m) = caps.get(i) {
                    p.set(&format!("括号{}", i), Value::Str(m.as_str().to_string()));
                }
            }
        }
    }
    for (i, part) in msg.split(' ').enumerate() {
        p.set(&format!("参数{}", i), Value::Str(part.to_string()));
    }
}

/// 待审核资源列表（审核员查看）。
fn review_list(username: &str) -> Result<String, String> {
    if !is_reviewer(username) {
        return Err("无审核权限".to_string());
    }
    let (shop, _) = list_shop_resources("", REVIEW_PENDING, 1, 200)?;
    let (image, _) = list_image_resources("", REVIEW_PENDING, 1, 200)?;
    Ok(json!({ "shop": shop, "image": image }).to_string())
}

// ===================== WebSocket 处理 =====================

fn j_str(v: &J, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn j_args(v: &J) -> Vec<String> {
    v.get("args")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn sv(row: &[SqlValue], i: usize) -> String {
    row.get(i).map(|v| v.as_str()).unwrap_or_default()
}

fn si(row: &[SqlValue], i: usize) -> i64 {
    row.get(i).map(|v| v.as_i64()).unwrap_or(0)
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    B64.decode(s)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(s))
        .ok()
}

fn ws_write(writer: &WsWriter, v: J) {
    let _ = writer.send_text(&v.to_string());
}

/// 处理一条云工具 WS 连接（`/{访问路径}/{账号}`）。
pub fn ws_handler(mut conn: WsConn, req: &HttpRequest) {
    let cfg = config();
    if !cfg.open {
        return;
    }
    let Some(writer) = httpd::current_ws_writer() else {
        return;
    };

    // 图床 GET 不在此链路（由 HTTP 路由处理）。

    if current_dic().is_none() {
        return;
    }

    // 路径中的账号（`/{addr}/{username}`）。
    let path_username = req
        .path
        .strip_prefix(&format!("{}/", cfg.addr))
        .unwrap_or("")
        .trim()
        .to_string();

    let (username, token) = match auth(&mut conn, &writer, &cfg, &path_username) {
        Some(x) => x,
        None => return,
    };
    if username.is_empty() {
        return;
    }
    let host = req.headers.get("host").cloned().unwrap_or_default();
    let login_at = Instant::now();
    let logout_after = cfg.logout_sec;
    let conn_id = add_conn(&username, writer.clone());

    message_loop(&mut conn, &writer, &cfg, &username, &token, &host);

    // 连接结束：结算在线时长并移除连接。
    add_online_seconds(&username, remove_conn(&username, conn_id));

    // 在线时长过短视为异常连接，自动注销（删除 token）。
    if logout_after > 0 && login_at.elapsed() < Duration::from_secs(logout_after as u64) {
        ws_write(
            &writer,
            json!({ "type": "logout_ok", "msg": "在线时间过短已自动注销" }),
        );
        delete_token(&token);
    }
}

/// 首条消息认证（`auth` 密码登录 / `resume` token 恢复）。返回 (账号, token)。
fn auth(
    conn: &mut WsConn,
    writer: &WsWriter,
    cfg: &ServerCfg,
    path_username: &str,
) -> Option<(String, String)> {
    let raw = match conn.read_message() {
        Ok(Some(WsMessage::Text(t))) => t,
        _ => return None,
    };
    let msg: J = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => {
            ws_write(
                writer,
                json!({ "type": "auth_fail", "msg": "认证消息错误" }),
            );
            return None;
        }
    };
    let mut username = path_username.to_string();
    let m = j_str(&msg, "username");
    if !m.is_empty() {
        username = m;
    }
    match j_str(&msg, "type").as_str() {
        "auth" => {
            let username = username.trim().to_string();
            if username.is_empty() {
                ws_write(
                    writer,
                    json!({ "type": "auth_fail", "msg": "账号不能为空" }),
                );
                return None;
            }
            let registered = match login_or_register(cfg, &username, &j_str(&msg, "data")) {
                Ok(r) => r,
                Err(e) => {
                    ws_write(writer, json!({ "type": "auth_fail", "msg": e }));
                    return None;
                }
            };
            let token = match create_token(&username) {
                Ok(t) => t,
                Err(_) => {
                    ws_write(writer, json!({ "type": "auth_fail", "msg": "登录失败" }));
                    return None;
                }
            };
            let mut info = String::new();
            if registered {
                if let Ok(s) = call_event(&username, "用户注册") {
                    info = s;
                }
            }
            ws_write(
                writer,
                json!({ "type": "auth_ok", "data": token, "msg": info }),
            );
            Some((username, token))
        }
        "resume" => {
            let token = j_str(&msg, "data");
            let Some(found) = validate_token(&token) else {
                ws_write(writer, json!({ "type": "auth_fail", "msg": "登录已过期" }));
                return None;
            };
            if !username.is_empty() && username != found {
                ws_write(writer, json!({ "type": "auth_fail", "msg": "账号不匹配" }));
                return None;
            }
            ws_write(writer, json!({ "type": "auth_ok", "data": token }));
            Some((found, token))
        }
        _ => {
            ws_write(
                writer,
                json!({ "type": "auth_fail", "msg": "认证消息错误" }),
            );
            None
        }
    }
}

/// 消息循环：读取并分派，直到对端断开。
fn message_loop(
    conn: &mut WsConn,
    writer: &WsWriter,
    cfg: &ServerCfg,
    username: &str,
    token: &str,
    host: &str,
) {
    loop {
        match conn.read_message() {
            Ok(Some(WsMessage::Text(text))) => {
                let msg: J = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => {
                        ws_write(writer, json!({ "type": "error", "msg": "消息格式错误" }));
                        continue;
                    }
                };
                if !dispatch(writer, cfg, username, token, host, &msg) {
                    return;
                }
            }
            Ok(Some(WsMessage::Ping(p))) => {
                let _ = writer.send_pong(&p);
            }
            Ok(Some(WsMessage::Pong(_))) => {}
            Ok(Some(WsMessage::Close)) | Ok(None) => return,
            Ok(Some(_)) => {}
            Err(_) => return,
        }
    }
}

/// 分派一条消息；返回 false 表示需结束连接（logout）。
fn dispatch(
    writer: &WsWriter,
    cfg: &ServerCfg,
    username: &str,
    token: &str,
    host: &str,
    msg: &J,
) -> bool {
    let id = j_str(msg, "id");
    let typ = j_str(msg, "type");
    if cfg.debug {
        nebula_engine::log_plugin(
            "cloudtool",
            &format!(
                "云工具 收到: username={} type={} func={} id={}",
                username,
                typ,
                j_str(msg, "func"),
                id
            ),
        );
    }
    match typ.as_str() {
        "exec" => match call_func(username, &j_str(msg, "func"), &j_args(msg)) {
            Ok(res) => ws_write(writer, json!({ "type": "result", "id": id, "data": res })),
            Err(e) => ws_write(writer, json!({ "type": "error", "id": id, "msg": e })),
        },
        "list_funcs" => ws_write(
            writer,
            json!({ "type": "result", "id": id, "data": list_funcs_json() }),
        ),
        "shop_list" => shop_guard(cfg, writer, &id, || Ok(shop_list_json(username))),
        "shop_buy" => shop_guard(cfg, writer, &id, || {
            shop_buy(username, &j_str(msg, "func")).map(|_| "购买成功".to_string())
        }),
        "shop_download" => shop_guard(cfg, writer, &id, || {
            shop_download(username, &j_str(msg, "func"))
        }),
        "shop_publish" => shop_guard(cfg, writer, &id, || shop_publish(cfg, username, msg)),
        "image_upload" => {
            if !cfg.image_host {
                ws_write(
                    writer,
                    json!({ "type": "error", "id": id, "msg": "图床未开启" }),
                );
            } else {
                match image_upload(cfg, host, username, msg) {
                    Ok((url, pending)) => {
                        if pending {
                            ws_write(
                                writer,
                                json!({ "type": "result", "id": id, "data": "", "msg": "上传成功，等待审核通过后可访问外链" }),
                            );
                        } else {
                            ws_write(writer, json!({ "type": "result", "id": id, "data": url }));
                        }
                    }
                    Err(e) => ws_write(writer, json!({ "type": "error", "id": id, "msg": e })),
                }
            }
        }
        "account_info" => {
            let online = online_seconds(username) + elapsed_online(username);
            let money = money_balance(username);
            let data = json!({
                "username": username,
                "money": money,
                "coupon": "0",
                "total_money": money,
                "type": MONEY_TYPE,
                "online_seconds": online,
                "reviewer": is_reviewer(username),
            });
            ws_write(
                writer,
                json!({ "type": "result", "id": id, "data": data.to_string() }),
            );
        }
        "review_list" => match review_list(username) {
            Ok(data) => ws_write(writer, json!({ "type": "result", "id": id, "data": data })),
            Err(e) => ws_write(writer, json!({ "type": "error", "id": id, "msg": e })),
        },
        "review_action" => {
            if !is_reviewer(username) {
                ws_write(
                    writer,
                    json!({ "type": "error", "id": id, "msg": "无审核权限" }),
                );
            } else {
                let action = j_args(msg).first().cloned().unwrap_or_default();
                match review_resource(&j_str(msg, "func"), &id, &action, username) {
                    Ok(()) => ws_write(
                        writer,
                        json!({ "type": "result", "id": id, "data": "操作成功" }),
                    ),
                    Err(e) => ws_write(writer, json!({ "type": "error", "id": id, "msg": e })),
                }
            }
        }
        "logout" => {
            delete_token(token);
            ws_write(writer, json!({ "type": "logout_ok" }));
            return false;
        }
        other => ws_write(
            writer,
            json!({ "type": "error", "id": id, "msg": format!("未知消息类型: {}", other) }),
        ),
    }
    true
}

fn shop_guard(
    cfg: &ServerCfg,
    writer: &WsWriter,
    id: &str,
    f: impl FnOnce() -> Result<String, String>,
) {
    if !cfg.shop_open {
        ws_write(
            writer,
            json!({ "type": "error", "id": id, "msg": "词库商城未开启" }),
        );
        return;
    }
    match f() {
        Ok(data) => ws_write(writer, json!({ "type": "result", "id": id, "data": data })),
        Err(e) => ws_write(writer, json!({ "type": "error", "id": id, "msg": e })),
    }
}

// ===================== 图片 HTTP 路由 =====================

/// 处理 `GET /{访问路径}/image/{文件名}`。
pub fn image_handler(req: &HttpRequest) -> HttpResponse {
    let cfg = config();
    if !cfg.open || !cfg.image_host {
        return HttpResponse::not_found();
    }
    let prefix = format!("{}/image/", cfg.addr);
    let Some(name) = req.path.strip_prefix(&prefix) else {
        return HttpResponse::not_found();
    };
    let row = globaldb::query_row(
        &format!("SELECT data FROM \"{T_IMAGES}\" WHERE name=? AND status=?"),
        &[SqlParam::text(name), SqlParam::int(REVIEW_APPROVED)],
    )
    .ok()
    .flatten();
    let Some(data) = row.and_then(|r| r.first().map(|v| v.as_blob())) else {
        return HttpResponse::not_found();
    };
    // SVG 可内联脚本：按二进制下载返回，避免在图床同源下执行脚本（配合 httpd 的 nosniff）。
    let detected = detect_content_type(&data);
    let content_type = if detected == "image/svg+xml" {
        "application/octet-stream"
    } else {
        detected
    };
    HttpResponse {
        status: 200,
        content_type: content_type.to_string(),
        body: data,
    }
}

// ===================== 路由注册 =====================

static ROUTE_ADDR: OnceLock<Mutex<String>> = OnceLock::new();

fn route_addr() -> &'static Mutex<String> {
    ROUTE_ADDR.get_or_init(|| Mutex::new(String::new()))
}

/// 按配置的访问路径注册 WS + 图床路由（重复调用会先注销旧的）。
pub fn register_routes() {
    let cfg = config();
    let addr = cfg.addr.clone();
    let routes = httpd::routes();
    let mut cur = route_addr().lock().unwrap();
    if !cur.is_empty() && *cur != addr {
        routes.unregister_ws(&format!("{}/*", cur));
        routes.unregister("GET", &format!("{}/image/*", cur));
    }
    *cur = addr.clone();
    drop(cur);

    routes.register_ws(&format!("{}/*", addr), Arc::new(ws_handler));
    routes.register(
        "GET",
        &format!("{}/image/*", addr),
        Arc::new(|req: &HttpRequest| image_handler(req)),
    );
}

// ===================== 面板 API（服务端管理） =====================

pub fn api_reload_dic(_req: &ApiRequest) -> ApiResponse {
    match reload_dic() {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_list_accounts(req: &ApiRequest) -> ApiResponse {
    let keyword = s(req, "keyword");
    let mut page = i(req, "page");
    if page < 1 {
        page = 1;
    }
    let mut page_size = i(req, "page_size");
    if page_size <= 0 {
        page_size = 20;
    }
    if page_size > 100 {
        page_size = 100;
    }
    match list_accounts(&keyword, page, page_size) {
        Ok((items, total)) => ok(json!({ "items": items, "total": total })),
        Err(e) => err(e),
    }
}

pub fn api_disconnect_account(req: &ApiRequest) -> ApiResponse {
    match disconnect_account(&s(req, "username")) {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_delete_account(req: &ApiRequest) -> ApiResponse {
    let delete_balance = req
        .data
        .get("delete_balance")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    match delete_account(&s(req, "username"), delete_balance) {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_rename_account(req: &ApiRequest) -> ApiResponse {
    match rename_account(&s(req, "username"), &s(req, "new_name")) {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_reset_password(req: &ApiRequest) -> ApiResponse {
    match reset_password(&s(req, "username"), &s(req, "new_password")) {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_set_balance(req: &ApiRequest) -> ApiResponse {
    let balance = i(req, "balance");
    match set_balance(&s(req, "username"), balance) {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_set_reviewer(req: &ApiRequest) -> ApiResponse {
    let reviewer = req
        .data
        .get("reviewer")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    match set_reviewer(&s(req, "username"), reviewer) {
        Ok(()) => ok(json!({ "reviewer": reviewer })),
        Err(e) => err(e),
    }
}

pub fn api_clear_accounts(_req: &ApiRequest) -> ApiResponse {
    match clear_accounts() {
        Ok((deleted, kept)) => ok(json!({ "deleted": deleted, "kept": kept })),
        Err(e) => err(e),
    }
}

pub fn api_list_resources(req: &ApiRequest) -> ApiResponse {
    let kind = s(req, "kind");
    let keyword = s(req, "keyword");
    let status = i(req, "status");
    let mut page = i(req, "page");
    if page < 1 {
        page = 1;
    }
    let mut page_size = i(req, "page_size");
    if page_size <= 0 {
        page_size = 20;
    }
    if page_size > 100 {
        page_size = 100;
    }
    match list_resources(&kind, &keyword, status, page, page_size) {
        Ok((items, total)) => ok(json!({ "items": items, "total": total })),
        Err(e) => err(e),
    }
}

pub fn api_review_resource(req: &ApiRequest) -> ApiResponse {
    match review_resource(&s(req, "kind"), &s(req, "id"), &s(req, "action"), "面板") {
        Ok(()) => ok_status(),
        Err(e) => err(e),
    }
}

pub fn api_resource_content(req: &ApiRequest) -> ApiResponse {
    match resource_content(&s(req, "kind"), &s(req, "id")) {
        Ok(content) => ok(json!({ "content": content })),
        Err(e) => err(e),
    }
}

pub fn api_list_whitelist(req: &ApiRequest) -> ApiResponse {
    let mut page = i(req, "page");
    if page < 1 {
        page = 1;
    }
    let mut page_size = i(req, "page_size");
    if page_size <= 0 {
        page_size = 20;
    }
    if page_size > 100 {
        page_size = 100;
    }
    let (items, total) = list_whitelist(&s(req, "keyword"), page, page_size);
    ok(json!({ "items": items, "total": total }))
}

pub fn api_add_whitelist(req: &ApiRequest) -> ApiResponse {
    match set_whitelist(&s(req, "username"), true) {
        Ok(w) => ok(json!({ "whitelisted": w })),
        Err(e) => err(e),
    }
}

pub fn api_remove_whitelist(req: &ApiRequest) -> ApiResponse {
    match set_whitelist(&s(req, "username"), false) {
        Ok(w) => ok(json!({ "whitelisted": w })),
        Err(e) => err(e),
    }
}

/// 供外部模块触发的「已停用」通知（避免未使用告警）。
pub fn notify_toggle(open: bool) {
    runtime_bus::notify(
        "cloudtool",
        if open {
            "云工具服务端已启用"
        } else {
            "云工具服务端已停用"
        },
    );
}

#[cfg(test)]
mod security_tests {
    use super::*;

    /// 新口令哈希必须加盐（同口令两次结果不同），且能正确校验。
    #[test]
    fn password_hash_is_salted_and_verifies() {
        let h1 = password_hash("abc123");
        let h2 = password_hash("abc123");
        assert_ne!(h1, h2, "同一口令应生成不同盐值");
        assert_eq!(verify_password(&h1, "abc123"), (true, false));
        assert_eq!(verify_password(&h1, "abc124"), (false, false));
    }

    /// 旧的无盐哈希仍可登录，但会标记为「需要升级」。
    #[test]
    fn legacy_hash_requires_upgrade() {
        let legacy = sha256_hex("abc123");
        // 旧协议里客户端提交的就是口令摘要，服务端直接比较。
        assert_eq!(verify_password(&legacy, &legacy), (true, true));
        assert_eq!(verify_password(&legacy, "deadbeef"), (false, true));
    }
}
