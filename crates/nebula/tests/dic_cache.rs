mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula::runner::{dic_cache_enabled, set_dic_cache};
use nebula::{dic_run, imports, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("nebula_cache_{}_{}_{}", tag, std::process::id(), n));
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

    set_dic_cache(Some(false));
    assert!(!dic_cache_enabled());
    let d0 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d0, "main"), "缓存测试");
    assert!(imports::list_dic_cache().is_empty(), "关闭时不应写缓存");

    set_dic_cache(Some(true));
    assert!(dic_cache_enabled());
    let d1 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d1, "main"), "缓存测试");
    let items = imports::list_dic_cache();
    assert_eq!(items.len(), 1, "开启时应写出 1 个缓存文件");
    assert!(!items[0].dic_path.is_empty(), "缓存应能反推主词库路径");

    let d2 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d2, "main"), "缓存测试");

    imports::clear_dic_cache(&imports::dic_cache_dir());
    let leftover = imports::list_dic_cache();
    common::assert_no_leftovers(
        leftover.is_empty(),
        &format!("清理后缓存应清空，实际残留 {} 项", leftover.len()),
    );

    set_dic_cache(None);
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}
