use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const INDEX_FILE_NAME: &str = "库索引.json";
pub const INDEX_SCHEMA: u32 = 1;

static INDEX_LOCK: Mutex<()> = Mutex::new(());

/// 本机库索引：`<数据目录>/<私有目录>/库索引.json`。
pub fn local_index_path() -> PathBuf {
    crate::base::paths::app_dir_path()
        .join(crate::base::paths::private_dir_name())
        .join(INDEX_FILE_NAME)
}

/// 解析 `nebula.ini` 的 key = value（含缩进续行）。
fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut m: HashMap<String, String> = HashMap::new();
    let mut last: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        if raw.starts_with([' ', '\t']) {
            if let Some(key) = &last {
                if let Some(v) = m.get_mut(key) {
                    if !v.is_empty() {
                        v.push('\n');
                    }
                    v.push_str(line);
                    continue;
                }
            }
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        m.insert(k.to_string(), v.trim().to_string());
        last = Some(k.to_string());
    }
    m
}

/// 按本地库目录生成索引条目（库名 → 仓库地址与展示元信息）。
pub fn local_entry(name: &str, lib_dir: &Path) -> Option<serde_json::Value> {
    if name.trim().is_empty()
        || !crate::runtime::dict::imports::is_package_dir(&lib_dir.to_string_lossy())
    {
        return None;
    }
    let text = fs::read_to_string(lib_dir.join("nebula.ini")).unwrap_or_default();
    let m = parse_ini(&text);
    let pick = |k: &str| m.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let title = {
        let n = pick("名称");
        if n.is_empty() {
            name.to_string()
        } else {
            n
        }
    };
    let docs = lib_dir.join("管理面板").join("文档").is_dir();
    Some(serde_json::json!({
        "name": name,
        "address": pick("地址").trim_end_matches('/').to_string(),
        "title": title,
        "author": pick("作者"),
        "version": pick("版本"),
        "desc": pick("描述"),
        "icon": pick("图标"),
        "adapt": pick("适配版本"),
        "docs": docs,
    }))
}

/// `$引入` 命中本地库时补录索引：索引里没有该库（或地址为空）就按本地 `nebula.ini` 写入。
pub fn ensure_imported_library_indexed(name: &str, lib_dir: &Path) {
    if name.trim().is_empty() {
        return;
    }
    let pkg_root = crate::runtime::dict::imports::normalize_abs(&crate::base::paths::pkg_root());
    let abs_lib = crate::runtime::dict::imports::normalize_abs(lib_dir);
    if !pkg_root.is_dir() || !abs_lib.starts_with(&pkg_root) {
        return;
    }
    // 静态预检 / LSP 也会解析引入：只有运行时数据目录已初始化（存在私有目录）时才写索引，
    // 避免在任意当前目录下落出 private/。
    if !crate::base::paths::app_dir_path()
        .join(crate::base::paths::private_dir_name())
        .is_dir()
    {
        return;
    }
    let Some(entry) = local_entry(name, &abs_lib) else {
        return;
    };
    let _guard = INDEX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = local_index_path();
    let mut value = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({ "version": INDEX_SCHEMA, "packages": {} }));
    if value.get("version").and_then(|v| v.as_u64()).is_none() {
        value["version"] = serde_json::json!(INDEX_SCHEMA);
    }
    if !value.get("packages").is_some_and(|v| v.is_object()) {
        value["packages"] = serde_json::json!({});
    }
    let existing = value["packages"].get(name);
    if let Some(old) = existing {
        let old_addr = old
            .get("address")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let new_addr = entry
            .get("address")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !old_addr.is_empty() || new_addr.is_empty() {
            return;
        }
    }
    value["packages"][name] = entry;
    if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
        let _ = crate::base::fs::atomic_fs::write_atomic(&path, &bytes);
    }
}
