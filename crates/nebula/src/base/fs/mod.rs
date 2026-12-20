//! 文件系统原语：原子写入、文件锁与临时目录。

pub mod atomic_fs;
#[cfg(not(target_arch = "wasm32"))]
pub mod filelock;
#[cfg(not(target_arch = "wasm32"))]
pub mod tempdir;

/// 目录内「创建 → 删除 → 确认不存在」是否正常。
///
/// 某些受限文件系统 / 沙箱环境下 `DeleteFile` 返回成功但目录项仍在，
/// SQLite 会把残留的 rollback journal 当成热日志。探测结果按目录缓存。
#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
pub(crate) fn deletion_is_reliable(dir: &std::path::Path) -> bool {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let key = dir.to_path_buf();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *v;
    }
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe = dir.join(format!(".nebula_unlink_probe_{}_{}", std::process::id(), n));
    let ok = std::fs::write(&probe, b"probe").is_ok()
        && std::fs::remove_file(&probe).is_ok()
        && !probe.exists();
    let _ = std::fs::remove_file(&probe);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, ok);
    ok
}
