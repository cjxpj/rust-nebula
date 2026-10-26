use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};

use crate::common::app_dir;

const DEFAULT_LOCKED: &str = "private/system/config.yaml";
const UNLOCK_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_FAILS: u32 = 5;
const FAIL_WINDOW: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LockFile {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    password: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
}

fn default_true() -> bool {
    true
}

impl Default for LockFile {
    fn default() -> Self {
        LockFile {
            enabled: true,
            password: String::new(),
            files: BTreeMap::new(),
        }
    }
}

static STORE: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
static UNLOCKED: Lazy<Mutex<HashMap<String, Instant>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static FAILS: Lazy<Mutex<HashMap<String, (u32, Instant)>>> = Lazy::new(|| Mutex::new(HashMap::new()));

fn store_path() -> PathBuf {
    app_dir()
        .join("private")
        .join("system")
        .join("filelock.json")
}

/// 路径归一：统一 /，去掉空段与 . 段；Windows 下再统一小写。
pub(crate) fn norm(path: &str) -> String {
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

fn load() -> LockFile {
    match fs::read_to_string(store_path()) {
        Ok(t) => serde_json::from_str::<LockFile>(&t).unwrap_or_default(),
        Err(_) => LockFile::default(),
    }
}

fn save(file: &LockFile) -> Result<(), String> {
    let p = store_path();
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    fs::write(&p, text).map_err(|e| e.to_string())
}

/// 读 → 改 → 写（持锁）。
fn update(f: impl FnOnce(&mut LockFile) -> Result<(), String>) -> Result<(), String> {
    let _g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = load();
    f(&mut file)?;
    save(&file)
}

/// 只读访问（持锁，避免读到写了一半的文件）。
fn with_file<R>(f: impl FnOnce(&LockFile) -> R) -> R {
    let _g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    f(&load())
}

/// 读取旧版 config.yaml 的「文件锁」节（仅当 JSON 尚不存在）。
fn migrate_legacy() -> Option<LockFile> {
    if store_path().exists() {
        return None;
    }
    let sections = crate::config::read();
    let sec = sections.get("文件锁")?;
    if sec.is_empty() {
        return None;
    }
    let mut file = LockFile::default();
    for (k, v) in sec {
        match k.as_str() {
            "启用" => file.enabled = parse_bool(v),
            "密码" => file.password = v.clone(),
            _ => {
                file.files.insert(norm(k), v.clone());
            }
        }
    }
    Some(file)
}

/// 首次启动写入默认锁：仅在锁文件不存在时创建， 避免用户手动取消 config.yaml 锁定后又被重新加锁。
pub fn ensure_defaults() {
    let _g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if store_path().exists() {
        return;
    }
    let migrated = migrate_legacy();
    let mut file = migrated.clone().unwrap_or_default();
    file.files
        .entry(DEFAULT_LOCKED.to_string())
        .or_insert_with(String::new);
    if save(&file).is_ok() && migrated.is_some() {
        let _ = crate::config::remove_section("文件锁");
    }
}

fn parse_bool(v: &str) -> bool {
    matches!(
        v.trim().to_lowercase().as_str(),
        "true" | "1" | "yes" | "on"
    )
}

/// 全局开关（缺省启用）。
pub fn enabled() -> bool {
    with_file(|f| f.enabled)
}

/// 全局锁密码哈希（未设置为 None）。
pub fn global_hash() -> Option<String> {
    with_file(|f| {
        let h = f.password.trim();
        if h.is_empty() {
            None
        } else {
            Some(h.to_string())
        }
    })
}

/// 文件是否配置了锁（不看全局开关与解锁状态）。
pub fn lock_exists(path: &str) -> bool {
    with_file(|f| f.files.contains_key(&norm(path)))
}

fn is_unlocked(path: &str) -> bool {
    let key = norm(path);
    let mut set = UNLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    match set.get(&key) {
        Some(t) if t.elapsed() < UNLOCK_TTL => true,
        Some(_) => {
            set.remove(&key);
            false
        }
        None => false,
    }
}

/// 是否处于锁定状态（开关启用、存在锁定项、且本次进程尚未解锁）。
pub fn is_locked(path: &str) -> bool {
    if !enabled() {
        return false;
    }
    lock_exists(path) && !is_unlocked(path)
}

/// 当前所有处于锁定状态的路径（供文件列表标记）。
pub fn locked_paths() -> std::collections::HashSet<String> {
    if !enabled() {
        return std::collections::HashSet::new();
    }
    with_file(|f| f.files.keys().cloned().collect::<Vec<_>>())
        .into_iter()
        .map(|k| norm(&k))
        .filter(|k| !is_unlocked(k))
        .collect()
}

/// 该路径之下是否存在仍处于锁定状态的项（目录级操作必须据此拒绝）。
pub fn has_locked_under(path: &str) -> bool {
    if !enabled() {
        return false;
    }
    let base = norm(path);
    if base.is_empty() {
        return false;
    }
    let prefix = format!("{base}/");
    locked_paths().iter().any(|k| k.starts_with(&prefix))
}

/// 标记文件已在本次进程解锁。
pub fn mark_unlocked(path: &str) {
    let mut set = UNLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    set.insert(norm(path), Instant::now());
}

/// 清除解锁标记（重新上锁 / 取消锁定 / 修改密码后调用）。
pub fn mark_locked(path: &str) {
    let mut set = UNLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    set.remove(&norm(path));
}

fn throttle_key(path: &str) -> String {
    let p = norm(path);
    if p.is_empty() {
        "__global__".to_string()
    } else {
        p
    }
}

/// 是否因连续密码错误被临时限流。
pub fn is_throttled(path: &str) -> bool {
    let key = throttle_key(path);
    let mut fails = FAILS.lock().unwrap_or_else(|e| e.into_inner());
    match fails.get(&key) {
        Some((n, first)) if first.elapsed() < FAIL_WINDOW => *n >= MAX_FAILS,
        Some(_) => {
            fails.remove(&key);
            false
        }
        None => false,
    }
}

/// 记录一次密码错误（窗口内达到上限后开始限流）。
pub fn record_failure(path: &str) {
    let key = throttle_key(path);
    let mut fails = FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let e = fails.entry(key).or_insert((0, Instant::now()));
    if e.1.elapsed() >= FAIL_WINDOW {
        *e = (1, Instant::now());
    } else {
        e.0 = e.0.saturating_add(1);
    }
}

/// 密码校验成功后清除错误计数。
pub fn clear_failures(path: &str) {
    let key = throttle_key(path);
    FAILS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
}

fn verify_with(file: &LockFile, path: &str, plain: &str) -> bool {
    if plain.is_empty() {
        return false;
    }
    let key = norm(path);
    if let Some(hash) = file.files.get(&key) {
        if !hash.trim().is_empty() {
            return crate::misc::verify_password_hash(plain, hash);
        }
    }
    let global = file.password.trim();
    if !global.is_empty() {
        return crate::misc::verify_password_hash(plain, global);
    }
    crate::misc::verify_panel_password(plain)
}

/// 校验某个文件的锁密码（独立密码 → 全局锁密码 → 面板登录密码）。
pub fn verify(path: &str, plain: &str) -> bool {
    with_file(|f| verify_with(f, path, plain))
}

/// 校验全局锁密码（用于开关文件锁；未设置锁密码时回退面板登录密码）。
pub fn verify_global(plain: &str) -> bool {
    if plain.is_empty() {
        return false;
    }
    match global_hash() {
        Some(h) => crate::misc::verify_password_hash(plain, &h),
        None => crate::misc::verify_panel_password(plain),
    }
}

/// 设置文件锁密码：plain 为空表示跟随全局锁密码 / 面板登录密码。
pub fn set_file_password(path: &str, plain: &str) -> Result<(), String> {
    let hash = if plain.is_empty() {
        String::new()
    } else {
        crate::misc::hash_password(plain)?
    };
    let key = norm(path);
    update(|f| {
        f.files.insert(key, hash);
        Ok(())
    })?;
    mark_locked(path);
    Ok(())
}

/// 取消文件锁（删除锁定项）。
pub fn remove_file_lock(path: &str) -> Result<(), String> {
    let key = norm(path);
    update(|f| {
        f.files.remove(&key);
        Ok(())
    })
}

/// 设置全局开关。
pub fn set_enabled(on: bool) -> Result<(), String> {
    update(|f| {
        f.enabled = on;
        Ok(())
    })
}

/// 设置全局锁密码：plain 为空表示回退面板登录密码。
pub fn set_global_password(plain: &str) -> Result<(), String> {
    let hash = if plain.is_empty() {
        String::new()
    } else {
        crate::misc::hash_password(plain)?
    };
    update(|f| {
        f.password = hash;
        Ok(())
    })?;
    UNLOCKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    Ok(())
}
