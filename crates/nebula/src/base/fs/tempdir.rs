use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, SystemTime};

use rand::rngs::OsRng;
use rand::RngCore;

use crate::base::fs::filelock::{FileLock, LockMode};

const TEMP_DIR_NAME: &str = "tmp";
const LOCK_FILE: &str = ".nebula-temp.lock";
const MAX_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;

fn registry() -> &'static Mutex<HashMap<PathBuf, FileLock>> {
    static R: OnceLock<Mutex<HashMap<PathBuf, FileLock>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sweep_once() -> &'static Once {
    static S: Once = Once::new();
    &S
}

/// 临时目录根：应用私有目录下的 tmp，天然处于沙箱允许范围内。
pub fn root() -> PathBuf {
    let private = crate::base::paths::account_layout().private_dir;
    let mut p = crate::base::paths::app_dir_path();
    if !private.trim().is_empty() {
        p.push(private);
    }
    p.push(TEMP_DIR_NAME);
    p
}

fn validate_prefix(prefix: &str) -> io::Result<String> {
    let p = prefix.trim();
    let p = if p.is_empty() { "任务" } else { p };
    if p.chars().count() > 32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "临时目录前缀不能超过 32 个字符",
        ));
    }
    if p == "."
        || p == ".."
        || p.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "临时目录前缀不能包含路径分隔符或控制字符",
        ));
    }
    Ok(p.to_string())
}

/// 创建一个唯一临时目录（CSPRNG 命名，Unix 下 0700），并在进程退出时清理。
///
/// 目录内持有 .nebula-temp.lock 独占锁：进程存活期间其他进程的陈旧目录清扫
/// 会因拿不到锁而跳过，避免误删长任务目录。
pub fn create(prefix: &str) -> io::Result<PathBuf> {
    let prefix = validate_prefix(prefix)?;
    let root = root();
    fs::create_dir_all(&root)?;
    chmod_private(&root);

    sweep_once().call_once(sweep_stale_dirs);
    ensure_atexit();

    for _ in 0..32 {
        let name = format!(
            "{}-{}-{:016x}",
            prefix,
            std::process::id(),
            OsRng.next_u64()
        );
        let path = root.join(name);
        match fs::create_dir(&path) {
            Ok(()) => {
                chmod_private(&path);
                let lock = match FileLock::acquire(
                    &path.join(LOCK_FILE),
                    LockMode::Exclusive,
                    Duration::ZERO,
                ) {
                    Ok(lock) => lock,
                    Err(e) => {
                        let _ = fs::remove_dir_all(&path);
                        return Err(e);
                    }
                };
                if let Ok(mut r) = registry().lock() {
                    r.insert(path.clone(), lock);
                    return Ok(path);
                }
                drop(lock);
                let _ = fs::remove_dir_all(&path);
                return Err(io::Error::new(io::ErrorKind::Other, "临时目录：登记失败"));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "临时目录：无法生成唯一名称",
    ))
}

/// 删除由创建函数创建且仍在登记表中的目录；未登记的路径一律拒绝。
pub fn remove(path: &Path) -> io::Result<bool> {
    let target = path.to_path_buf();
    let lock = match registry().lock() {
        Ok(mut r) => r.remove(&target),
        Err(e) => e.into_inner().remove(&target),
    };
    let Some(lock) = lock else {
        return Ok(false);
    };
    // 先释放目录内锁文件，Windows 才能删除整个目录。
    drop(lock);
    match fs::remove_dir_all(&target) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

/// 删除所有已登记的临时目录（进程退出时调用）。
pub fn cleanup_all() {
    let pairs: Vec<(PathBuf, FileLock)> = match registry().lock() {
        Ok(mut r) => r.drain().collect(),
        Err(e) => e.into_inner().drain().collect(),
    };
    for (p, lock) in pairs {
        drop(lock);
        let _ = fs::remove_dir_all(&p);
    }
}

fn chmod_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn retention() -> Option<Duration> {
    let secs = crate::host::settings::temp_retention_secs();
    if secs == 0 {
        return None;
    }
    Some(Duration::from_secs(secs.min(MAX_RETENTION_SECS)))
}

fn sweep_stale_dirs() {
    let Some(retention) = retention() else {
        return;
    };
    sweep_dir(&root(), retention);
}

fn sweep_dir(root: &Path, retention: Duration) {
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    let active: HashSet<PathBuf> = registry()
        .lock()
        .map(|r| r.keys().cloned().collect())
        .unwrap_or_default();
    for entry in rd.flatten() {
        let path = entry.path();
        if active.contains(&path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let old = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d >= retention)
            .unwrap_or(false);
        if !old {
            continue;
        }
        // 其他存活进程会持有目录内锁；拿不到锁就不删。
        match FileLock::acquire(&path.join(LOCK_FILE), LockMode::Exclusive, Duration::ZERO) {
            Ok(lock) => {
                drop(lock);
                let _ = fs::remove_dir_all(&path);
            }
            Err(_) => continue,
        }
    }
}

fn ensure_atexit() {
    static REG: Once = Once::new();
    REG.call_once(|| unsafe {
        atexit(cleanup_at_exit);
    });
}

extern "C" fn cleanup_at_exit() {
    let _ = std::panic::catch_unwind(cleanup_all);
}

extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_and_removes_registered_dir() {
        crate::api::test_support::isolated_app_dir();
        let p = create("测试").unwrap();
        assert!(p.is_dir());
        assert!(p.join(LOCK_FILE).is_file());
        assert!(p.file_name().unwrap().to_string_lossy().contains("测试"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        match remove(&p) {
            Ok(true) => {}
            // 受限环境里删除被虚拟化：remove_dir_all 可能因“假删除”残留返回 ENOTEMPTY，
            // 登记表已经从 remove() 摘除，后续断言按环境处理。
            Err(e) if crate::api::test_support::deletes_are_virtualized() => {
                eprintln!("[测试跳过] 当前环境的删除被系统虚拟化：{e:?}");
            }
            other => panic!("删除已登记临时目录失败：{other:?}"),
        }
        crate::api::test_support::assert_removed(&p, "已登记的临时目录");
        assert!(!remove(&p).unwrap());
    }

    #[test]
    fn rejects_path_like_prefix() {
        assert!(create("../escape").is_err());
        assert!(create("a/b").is_err());
        assert!(create("a\\b").is_err());
    }

    #[test]
    fn refuses_unregistered_path() {
        let p = std::env::temp_dir().join(format!(
            "nebula-tempdir-unregistered-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        assert!(!remove(&p).unwrap());
        assert!(p.exists());
        let _ = fs::remove_dir_all(&p);
    }

    #[test]
    fn cleanup_all_empties_registry() {
        crate::api::test_support::isolated_app_dir();
        let a = create("a").unwrap();
        let b = create("b").unwrap();
        cleanup_all();
        crate::api::test_support::assert_removed(&a, "cleanup_all 清理的临时目录");
        crate::api::test_support::assert_removed(&b, "cleanup_all 清理的临时目录");
    }

    #[test]
    fn sweep_skips_locked_dirs_and_removes_stale_ones() {
        let root = std::env::temp_dir().join(format!(
            "nebula-tempdir-sweep-{}-{:016x}",
            std::process::id(),
            OsRng.next_u64()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let active = root.join("active");
        fs::create_dir(&active).unwrap();
        let lock = FileLock::acquire(&active.join(LOCK_FILE), LockMode::Exclusive, Duration::ZERO)
            .unwrap();

        sweep_dir(&root, Duration::ZERO);
        assert!(active.exists(), "被其他进程锁定的目录不应被清扫");

        drop(lock);
        sweep_dir(&root, Duration::ZERO);
        crate::api::test_support::assert_removed(&active, "锁释放后的陈旧目录");
        let _ = fs::remove_dir_all(&root);
    }
}
