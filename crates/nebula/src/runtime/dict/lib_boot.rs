use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Map, Value};

const PANEL_LIB: &str = "管理面板";
const PANEL_WAIT: Duration = Duration::from_secs(30);

static BOOT_LOCK: Mutex<()> = Mutex::new(());

fn parse_on(text: &str) -> bool {
    matches!(
        text.trim().to_lowercase().as_str(),
        "true" | "1" | "是" | "yes" | "on"
    )
}

fn ini_value(text: &str, key: &str) -> Option<String> {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        if raw.starts_with([' ', '\t']) {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() == key {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn json_on(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => parse_on(s),
        _ => false,
    }
}

/// nebula.ini 的 `自启动` 声明为 `null` 时代表该库不支持自启动：忽略配置表，永不自动加载。
fn autostart_unsupported(dir: &Path) -> bool {
    fs::read_to_string(dir.join("nebula.ini"))
        .ok()
        .and_then(|t| ini_value(&t, "自启动"))
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("null"))
}

/// 库管理自启配置文件路径：`<数据目录>/<私有目录>/system/config/库管理.json`。
fn config_path() -> PathBuf {
    let mut path = crate::base::paths::app_dir_path();
    path.push(crate::base::paths::private_dir_name());
    path.push("system");
    path.push("config");
    path.push("库管理.json");
    path
}

fn read_table(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_table(path: &Path, table: &Map<String, Value>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec(&Value::Object(table.clone())) {
        let _ = crate::base::fs::atomic_fs::write_atomic(path, &bytes);
    }
}

/// 扫描 pkg 目录并读取自启配置：缺失项按各库 nebula.ini 的 `自启动` 补默认值。
fn auto_start_libs() -> Vec<String> {
    let root = crate::base::paths::pkg_root();
    let cfg_path = config_path();
    let mut table = read_table(&cfg_path);
    let mut changed = false;
    let mut libs: BTreeSet<String> = BTreeSet::new();
    let Ok(read_dir) = fs::read_dir(&root) else {
        return Vec::new();
    };
    for entry in read_dir.flatten() {
        let dir = entry.path();
        if !dir.is_dir() || !dir.join("main.n").is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if autostart_unsupported(&dir) {
            continue;
        }
        let on = match table.get(&name) {
            Some(v) => json_on(v),
            None => {
                let ini = dir.join("nebula.ini");
                let decl = fs::read_to_string(&ini)
                    .ok()
                    .and_then(|t| ini_value(&t, "自启动"))
                    .unwrap_or_default();
                if decl.trim().is_empty() {
                    false
                } else {
                    let on = parse_on(&decl);
                    table.insert(name.clone(), Value::Bool(on));
                    changed = true;
                    on
                }
            }
        };
        if on && name != PANEL_LIB {
            libs.insert(name);
        }
    }
    if changed {
        let private = crate::base::paths::app_dir_path().join(crate::base::paths::private_dir_name());
        if private.join("system").is_dir() {
            write_table(&cfg_path, &table);
        }
    }
    libs.into_iter().collect()
}

/// 指定库是否启用（库管理勾选，缺省取 nebula.ini 的 `自启动`）。只读，不补写默认值。
/// 与 `auto_start_libs` 同一套合并口径，供词库查询「这个库下次启动会不会被加载」。
pub fn lib_enabled(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    let dir = crate::base::paths::lib_dir(name);
    if !dir.join("main.n").is_file() {
        return false;
    }
    if autostart_unsupported(&dir) {
        return false;
    }
    let table = read_table(&config_path());
    match table.get(name) {
        Some(v) => json_on(v),
        None => {
            let decl = fs::read_to_string(dir.join("nebula.ini"))
                .ok()
                .and_then(|t| ini_value(&t, "自启动"))
                .unwrap_or_default();
            !decl.trim().is_empty() && parse_on(&decl)
        }
    }
}

fn ensure_panel_first() {
    let panel = crate::base::paths::pkg_root().join(PANEL_LIB);
    if !panel.join("main.n").is_file() {
        return;
    }
    if let Err(e) = crate::runtime::dict::startup::import_library_runtime(PANEL_LIB) {
        eprintln!("[库启动] {PANEL_LIB} 初始化失败：{}", e.message);
        return;
    }
    crate::runtime::state::broadcast::wait_startup_owner(PANEL_LIB, PANEL_WAIT);
}

fn spawn_library(name: String) {
    let spawned = std::thread::Builder::new()
        .name(format!("nebula-lib-{name}"))
        .spawn(move || {
            if let Err(e) = crate::runtime::dict::startup::import_library_runtime(&name) {
                eprintln!("[库启动] 库 {name} 初始化失败：{}", e.message);
            }
        });
    if let Err(e) = spawned {
        eprintln!("[库启动] 创建库初始化线程失败：{e}");
    }
}

/// 引擎统一加载 pkg 库：管理面板优先同步就绪并完成启动广播注册，其余自启库各自独立线程异步启动。
pub fn boot_pkg_libraries() {
    let _guard = BOOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_panel_first();
    for name in auto_start_libs() {
        if name == PANEL_LIB || crate::runtime::dict::runner::lib_entry_initialized(&name) {
            continue;
        }
        spawn_library(name);
    }
}
