//! `.dic_cache` 编译缓存开关接线回归。
//!
//! 本文件仅含一个测试，并在测试内切换进程工作目录（`set_current_dir`），
//! 因此单独成一个测试二进制以避免影响其它并行测试。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula_engine::runner::{dic_cache_enabled, set_dic_cache};
use nebula_engine::{dic_run, imports, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "nebula_engine_cache_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn dic_cache_roundtrip_and_switch() {
    init();

    let dir = temp_dir("roundtrip");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();

    let dicp = dir.join("t.n");
    fs::write(&dicp, "\n[f]main\n缓存测试\n").unwrap();
    let dic_path = dicp.to_string_lossy().to_string();

    // 关闭开关：不产生缓存文件。
    set_dic_cache(Some(false));
    assert!(!dic_cache_enabled());
    let d0 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d0, "main"), "缓存测试");
    assert!(imports::list_dic_cache().is_empty(), "关闭时不应写缓存");

    // 打开开关：加载后写出缓存，二次加载仍正确。
    set_dic_cache(Some(true));
    assert!(dic_cache_enabled());
    let d1 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d1, "main"), "缓存测试");
    let items = imports::list_dic_cache();
    assert_eq!(items.len(), 1, "开启时应写出 1 个缓存文件");
    assert!(!items[0].dic_path.is_empty(), "缓存应能反推主词库路径");

    let d2 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d2, "main"), "缓存测试");

    // 清理接口：清空缓存目录。
    imports::clear_dic_cache(&imports::dic_cache_dir());
    assert!(imports::list_dic_cache().is_empty());

    // 复原全局状态与工作目录。
    set_dic_cache(None);
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}
