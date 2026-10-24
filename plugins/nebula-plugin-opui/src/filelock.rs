//! 文件锁：控制面板「文件管理」按文件上锁。
//!
//! 锁配置存放在数据目录的 `private/system/config.yaml` 的「文件锁」节（两层扁平 YAML）：
//!
//! ```yaml
//! 文件锁:
//!   启用: true
//!   密码: "<全局锁密码 bcrypt 哈希，留空表示使用面板登录密码>"
//!   private/system/config.yaml: "<该文件独立锁密码 bcrypt 哈希，留空表示使用上面的默认密码>"
//! ```
//!
//! - `system/config.yaml` 首次启动时默认写入锁定项（密码留空 → 使用面板登录密码）；
//! - 解锁状态只保留在进程内存中，重启后重新上锁；
//! - 全局开关关闭后所有文件锁失效；关闭开关本身需要锁密码（见 `verify_global`）。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use once_cell::sync::Lazy;

use crate::common::app_dir;

/// config.yaml 中的文件锁节名。
const LOCK_SECTION: &str = "文件锁";
/// 全局开关键。
const KEY_ENABLED: &str = "启用";
/// 全局锁密码哈希键（为空时回退面板登录密码）。
const KEY_PASSWORD: &str = "密码";
/// 默认上锁的文件：控制面板系统配置（含各服务密钥）。
const DEFAULT_LOCKED: &str = "private/system/config.yaml";

/// 本次进程内已解锁的文件（重启后重新上锁）。
static UNLOCKED: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));

fn config_path() -> PathBuf {
    app_dir().join("private").join("system").join("config.yaml")
}

/// 路径归一：统一 `/`，去掉空段与 `.` 段；Windows 下再统一小写。
///
/// 必须与文件系统语义一致，否则 `private/./system/config.yaml`、
/// `private//system/config.yaml`、`Private/System/CONFIG.YAML`（以及 Windows
/// 会忽略的结尾点 / 空格）都会绕过锁定检查。
pub(crate) fn norm(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        // Windows 文件名不允许以点 / 空格结尾，系统会静默去掉，这里同样归一。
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

/// 去引号（与 net.rs 的配置解析保持同一规则）。
fn unquote(s: &str) -> String {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"')
            || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        return s[1..s.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    s.to_string()
}

/// 写值时的引号与转义。
fn quoted(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 解析「文件锁」节（键 → 值）。
fn read_section() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(data) = fs::read_to_string(config_path()) else {
        return out;
    };
    let header = format!("{LOCK_SECTION}:");
    let mut in_section = false;
    for raw in data.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            in_section = trimmed.trim_end() == header;
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(colon) = trimmed.find(':') {
            let key = norm(&unquote(trimmed[..colon].trim()));
            let val = unquote(trimmed[colon + 1..].trim());
            out.insert(key, val);
        }
    }
    out
}

/// 就地写/删「文件锁」节中的一项（保留文件其它内容）。
///
/// `value = None` 表示删除该项；节不存在时自动追加。
fn write_value(key: &str, value: Option<&str>) -> Result<(), String> {
    let path = config_path();
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let header = format!("{LOCK_SECTION}:");
    let kv_line = value.map(|v| format!("  {}: {}", key, quoted(v)));
    let sec_start = lines.iter().position(|l| l.trim_end() == header);

    match sec_start {
        Some(start) => {
            // 节体结束：下一个缩进为 0 的有效行
            let mut sec_end = lines.len();
            for (idx, l) in lines.iter().enumerate().skip(start + 1) {
                if l.trim().is_empty() {
                    continue;
                }
                if l.len() - l.trim_start().len() == 0 {
                    sec_end = idx;
                    break;
                }
            }
            let mut found = false;
            for idx in (start + 1)..sec_end {
                let t = lines[idx].trim_start();
                if let Some(colon) = t.find(':') {
                    if norm(&unquote(t[..colon].trim())) == norm(key) {
                        found = true;
                        match &kv_line {
                            Some(line) => lines[idx] = line.clone(),
                            None => {
                                lines.remove(idx);
                            }
                        }
                        break;
                    }
                }
            }
            if !found {
                if let Some(line) = kv_line {
                    let at = sec_end.min(lines.len());
                    lines.insert(at, line);
                }
            }
        }
        None => {
            if let Some(line) = kv_line {
                while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                    lines.pop();
                }
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push(header);
                lines.push(line);
            }
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&path, out).map_err(|e| e.to_string())
}

/// 首次启动写入默认锁：仅在「文件锁」节不存在时创建，
/// 避免用户手动取消 `config.yaml` 锁定后又被重新加锁。
pub fn ensure_defaults() {
    let Ok(data) = fs::read_to_string(config_path()) else {
        return;
    };
    let header = format!("{LOCK_SECTION}:");
    if data.lines().any(|l| l.trim_end() == header) {
        return;
    }
    let _ = write_value(KEY_ENABLED, Some("true"));
    let _ = write_value(DEFAULT_LOCKED, Some(""));
}

fn parse_bool(v: &str) -> bool {
    matches!(
        v.trim().to_lowercase().as_str(),
        "true" | "1" | "yes" | "on"
    )
}

/// 全局开关（缺省启用）。
pub fn enabled() -> bool {
    read_section()
        .get(KEY_ENABLED)
        .map(|v| parse_bool(v))
        .unwrap_or(true)
}

/// 全局锁密码哈希（未设置为 `None`）。
pub fn global_hash() -> Option<String> {
    read_section()
        .get(KEY_PASSWORD)
        .map(|h| h.clone())
        .filter(|h| !h.is_empty())
}

/// 文件是否配置了锁（不看全局开关与解锁状态）。
pub fn lock_exists(path: &str) -> bool {
    read_section().contains_key(&norm(path))
}

fn is_unlocked(path: &str) -> bool {
    UNLOCKED
        .lock()
        .map(|set| set.contains(&norm(path)))
        .unwrap_or(false)
}

/// 是否处于锁定状态（开关启用、存在锁定项、且本次进程尚未解锁）。
pub fn is_locked(path: &str) -> bool {
    if !enabled() {
        return false;
    }
    lock_exists(path) && !is_unlocked(path)
}

/// 当前所有处于锁定状态的路径（供文件列表标记）。
pub fn locked_paths() -> HashSet<String> {
    if !enabled() {
        return HashSet::new();
    }
    let unlocked = UNLOCKED.lock().map(|s| s.clone()).unwrap_or_default();
    read_section()
        .into_keys()
        .filter(|k| k != KEY_ENABLED && k != KEY_PASSWORD)
        .map(|k| norm(&k))
        .filter(|k| !unlocked.contains(k))
        .collect()
}

/// 该路径之下是否存在仍处于锁定状态的项（目录级操作必须据此拒绝）。
///
/// 否则删除 / 重命名 / 移动一个包含锁定文件的父目录即可绕过文件锁。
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
    if let Ok(mut set) = UNLOCKED.lock() {
        set.insert(norm(path));
    }
}

/// 清除解锁标记（重新上锁 / 取消锁定 / 修改密码后调用）。
pub fn mark_locked(path: &str) {
    if let Ok(mut set) = UNLOCKED.lock() {
        set.remove(&norm(path));
    }
}

fn verify_with_section(sec: &BTreeMap<String, String>, path: &str, plain: &str) -> bool {
    if plain.is_empty() {
        return false;
    }
    let file_hash = sec.get(&norm(path)).map(|h| h.as_str()).unwrap_or("");
    if !file_hash.is_empty() {
        return crate::misc::verify_password_hash(plain, file_hash);
    }
    match sec.get(KEY_PASSWORD).map(|h| h.as_str()).filter(|h| !h.is_empty()) {
        Some(h) => crate::misc::verify_password_hash(plain, h),
        None => crate::misc::verify_panel_password(plain),
    }
}

/// 校验某个文件的锁密码（独立密码 → 全局锁密码 → 面板登录密码）。
pub fn verify(path: &str, plain: &str) -> bool {
    verify_with_section(&read_section(), path, plain)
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

/// 设置文件锁密码：`plain` 为空表示跟随全局锁密码 / 面板登录密码。
pub fn set_file_password(path: &str, plain: &str) -> Result<(), String> {
    let hash = if plain.is_empty() {
        String::new()
    } else {
        crate::misc::hash_password(plain)?
    };
    write_value(&norm(path), Some(&hash))
}

/// 取消文件锁（删除锁定项）。
pub fn remove_file_lock(path: &str) -> Result<(), String> {
    write_value(&norm(path), None)
}

/// 设置全局开关。
pub fn set_enabled(on: bool) -> Result<(), String> {
    write_value(KEY_ENABLED, Some(if on { "true" } else { "false" }))
}

/// 设置全局锁密码：`plain` 为空表示回退面板登录密码。
pub fn set_global_password(plain: &str) -> Result<(), String> {
    let hash = if plain.is_empty() {
        String::new()
    } else {
        crate::misc::hash_password(plain)?
    };
    write_value(KEY_PASSWORD, Some(&hash))
}
