mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use nebula::runtime::dict::compile_cache::{self, DicCacheConfig};
use nebula::runtime::dict::runner::{disk_cache_enabled, set_disk_cache};
use nebula::{dic_run, init, NebulaDic};
use nebula::runtime::dict::imports;

/// 两个用例都会切换进程工作目录并共享全局缓存，串行执行避免互相干扰。
static SERIAL: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("nebula_cache_{}_{}_{}", tag, std::process::id(), n));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 小阈值配置：2 次命中提升常驻，常驻再命中 2 次落盘。
fn fast_config() -> DicCacheConfig {
    DicCacheConfig {
        ttl: Duration::from_secs(60),
        mem_max_entries: 16,
        mem_max_bytes: 16 << 20,
        resident_max_entries: 16,
        resident_max_bytes: 32 << 20,
        promote_hits: 2,
        persist_hits: 2,
        dep_check: Duration::from_secs(1),
    }
}

/// 开关内存编译缓存（默认关闭）；空串回退到默认值。
fn set_memory_cache(on: bool) {
    let v = if on { "开启" } else { "" };
    nebula::runtime::core::value::set_global_var("DIC_CACHE_MEM", nebula::runtime::core::value::Value::Str(v.to_string()));
}

#[test]
fn dic_cache_roundtrip_and_switch() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(true);

    let dir = temp_dir("roundtrip");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();

    let dicp = dir.join("t.n");
    fs::write(&dicp, "\n[f]main\n缓存测试\n").unwrap();
    let dic_path = dicp.to_string_lossy().to_string();

    compile_cache::clear();
    compile_cache::set_config(fast_config());

    set_disk_cache(Some(false));
    assert!(!disk_cache_enabled());
    let d0 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d0, "main"), "缓存测试");
    assert!(imports::list_dic_cache().is_empty(), "关闭磁盘缓存时不应写盘");
    assert_eq!(compile_cache::stats().entries(), 1, "开启内存缓存后应驻留编译产物");

    // 磁盘关闭时再次加载也应命中内存层：不重新编译、不落盘。
    let d0b = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d0b, "main"), "缓存测试");
    assert!(
        compile_cache::stats().memory_hits >= 1,
        "关闭磁盘缓存仍应命中内存层"
    );
    assert!(imports::list_dic_cache().is_empty(), "关闭磁盘缓存时不应写盘");

    // 打开磁盘缓存：已经进了内存层的条目继续按命中次数升级并落盘。
    set_disk_cache(Some(true));
    assert!(disk_cache_enabled());
    let d1 = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d1, "main"), "缓存测试");
    assert!(
        imports::list_dic_cache().is_empty(),
        "刚命中内存时还不落盘"
    );
    assert_eq!(compile_cache::stats().entries(), 1);

    // 第 2 次命中已提升常驻，常驻层再命中 2 次写盘（落盘在后台线程，等待队列清空）。
    for _ in 0..4 {
        let d = NebulaDic::from_file(&dic_path).unwrap();
        assert_eq!(dic_run(&d, "main"), "缓存测试");
    }
    compile_cache::flush_persist();
    let stats = compile_cache::stats();
    assert_eq!(stats.transient_entries, 0, "频繁使用应提升到常驻层");
    assert_eq!(stats.resident_entries, 1);
    assert!(stats.persisted >= 1, "常驻层变热后应写入磁盘");

    let items = imports::list_dic_cache();
    assert_eq!(items.len(), 1, "开启时应写出 1 个缓存文件");
    assert!(!items[0].dic_path.is_empty(), "缓存应能反推主词库路径");

    imports::clear_dic_cache(&imports::dic_cache_dir());
    compile_cache::clear();
    let leftover = imports::list_dic_cache();
    common::assert_no_leftovers(
        leftover.is_empty(),
        &format!("清理后缓存应清空，实际残留 {} 项", leftover.len()),
    );

    set_disk_cache(None);
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn import_error_build_is_not_cached() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(true);

    let dir = temp_dir("import_err");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());

    let liba = dir.join("pkg").join("liba");
    fs::create_dir_all(&liba).unwrap();
    let main = liba.join("main.n");
    fs::write(&main, "$引入 libb$\n\n[f]main\nok\n").unwrap();
    let path = main.to_string_lossy().to_string();

    compile_cache::clear();
    compile_cache::set_config(fast_config());
    set_disk_cache(Some(false));

    // 缺库时编译出错，但这份结果不能进缓存。
    let bad = NebulaDic::from_file(&path).unwrap();
    assert!(
        bad.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.code == "NEB0010"),
        "应报告缺库：{:?}",
        bad.data.warnings
    );
    assert_eq!(compile_cache::stats().entries(), 0, "引入失败的结果不应缓存");

    // 补装依赖后，同样的 main.n 必须重新编译并恢复干净诊断。
    let libb = dir.join("pkg").join("libb");
    fs::create_dir_all(&libb).unwrap();
    fs::write(libb.join("main.n"), "\n[函数]ping\npong\n").unwrap();
    let good = NebulaDic::from_file(&path).unwrap();
    assert!(
        !good.data.warnings.iter().any(|w| w.level == "error"),
        "补装库后不应再报引入错误：{:?}",
        good.data.warnings
    );

    set_disk_cache(None);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn memory_cache_promotes_then_persists() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(true);

    let dir = temp_dir("tier");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();

    let dicp = dir.join("tier.n");
    fs::write(&dicp, "\n[f]main\n分层缓存\n").unwrap();
    let dic_path = dicp.to_string_lossy().to_string();

    compile_cache::clear();
    compile_cache::set_config(fast_config());
    set_disk_cache(Some(true));

    let d = NebulaDic::from_file(&dic_path).unwrap();
    assert_eq!(dic_run(&d, "main"), "分层缓存");
    let s = compile_cache::stats();
    assert_eq!((s.transient_entries, s.resident_entries), (1, 0));
    assert!(imports::list_dic_cache().is_empty(), "首次编译不落盘");

    let _ = NebulaDic::from_file(&dic_path).unwrap();
    let s = compile_cache::stats();
    assert_eq!((s.transient_entries, s.resident_entries), (1, 0));

    let _ = NebulaDic::from_file(&dic_path).unwrap();
    let s = compile_cache::stats();
    assert_eq!(
        (s.transient_entries, s.resident_entries),
        (0, 1),
        "第 2 次命中提升常驻"
    );
    assert!(imports::list_dic_cache().is_empty(), "刚提升常驻还不落盘");

    let _ = NebulaDic::from_file(&dic_path).unwrap();
    assert!(
        imports::list_dic_cache().is_empty(),
        "常驻第 1 次命中还不落盘"
    );
    let _ = NebulaDic::from_file(&dic_path).unwrap();
    compile_cache::flush_persist();
    assert_eq!(
        imports::list_dic_cache().len(),
        1,
        "常驻第 2 次命中后应写入磁盘"
    );

    let s = compile_cache::stats();
    assert!(s.memory_hits >= 4, "后续加载应全部命中内存层");
    assert!(s.persisted >= 1);

    set_disk_cache(None);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
    imports::clear_dic_cache(&imports::dic_cache_dir());
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn memory_cache_off_by_default() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(false);

    let dir = temp_dir("off");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();

    let dicp = dir.join("off.n");
    fs::write(&dicp, "\n[f]main\n默认关闭\n").unwrap();
    let dic_path = dicp.to_string_lossy().to_string();

    compile_cache::clear();
    compile_cache::set_config(fast_config());
    set_disk_cache(Some(false));

    for _ in 0..3 {
        let d = NebulaDic::from_file(&dic_path).unwrap();
        assert_eq!(dic_run(&d, "main"), "默认关闭");
    }
    let s = compile_cache::stats();
    assert_eq!(s.entries(), 0, "默认关闭时不应驻留编译产物");
    assert_eq!(s.memory_hits, 0);

    set_disk_cache(None);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}
