mod common;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebula::runtime::core::model::BuildValue;
use nebula::runtime::core::value::{set_global_var, Value};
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
        min_bytes: 0,
        admit_hits: 1,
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

/// 设置整数配置项；空串回退到默认值。
fn set_int_setting(name: &str, value: &str) {
    set_global_var(name, Value::Str(value.to_string()));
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
fn setting_global_var_refreshes_cache_config_immediately() {
    let _serial = SERIAL.lock().unwrap();
    init();
    compile_cache::set_config(DicCacheConfig::default());

    // 直接通过 API 写全局变量（非 `$全局变量$`）也必须实时刷新缓存配置与驻留状态。
    set_int_setting("DIC_CACHE_MEM_TTL_SECS", "17");
    assert_eq!(compile_cache::get_config().ttl, Duration::from_secs(17));
    set_int_setting("DIC_CACHE_MIN_BYTES", "0");
    set_int_setting("DIC_CACHE_ADMIT_HITS", "1");

    set_memory_cache(true);
    compile_cache::insert(
        "vp_live.n",
        "h",
        "cache",
        Arc::new(BuildValue::new()),
        false,
    );
    assert_eq!(compile_cache::stats().entries(), 1);

    set_memory_cache(false);
    assert_eq!(compile_cache::stats().entries(), 0, "关闭开关应立即释放内存条目");

    set_int_setting("DIC_CACHE_MEM_TTL_SECS", "");
    set_int_setting("DIC_CACHE_MIN_BYTES", "");
    set_int_setting("DIC_CACHE_ADMIT_HITS", "");
    assert_eq!(compile_cache::get_config().ttl, Duration::from_secs(300));
    assert_eq!(compile_cache::get_config().min_bytes, 1536);
    assert_eq!(compile_cache::get_config().admit_hits, 2);
    compile_cache::set_config(DicCacheConfig::default());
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

/// 构造含多个带字节码函数的词库源码。
fn multi_func_src(n: usize) -> String {
    let mut s = String::from("\n[f]main\n分片缓存\n");
    for i in 0..n {
        s.push_str(&format!(
            "\n[函数]功能{0} 参数1\nx:%参数1%\ny:[%x%+{0}]\n%y%\n",
            i
        ));
    }
    s
}

#[test]
fn disk_cache_writes_manifest_and_shards() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", "");
    set_int_setting("DIC_CACHE_DISK_MAX_FILE_BYTES", "");

    let dir = temp_dir("shard");
    let cache_dir = dir.join("cache").to_string_lossy().to_string();
    let dic_path = dir.join("main.n").to_string_lossy().to_string();
    let src = multi_func_src(3);
    let hash = imports::dic_hash_bytes(src.as_bytes());
    let d = NebulaDic::from_text(&dic_path, &src);
    let mut deps = HashMap::new();
    deps.insert(dic_path.clone(), hash.clone());

    imports::save_dic_cache(&cache_dir, &dic_path, &d.data, &deps);
    let manifest = PathBuf::from(imports::dic_cache_path(&cache_dir, &dic_path));
    assert!(manifest.exists(), "应写入库清单");
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert!(
        manifest_json
            .get("shards")
            .and_then(|s| s.as_array())
            .is_some_and(|a| !a.is_empty()),
        "清单应记录分片列表"
    );
    let shard_count = fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".shard"))
        .count();
    assert!(shard_count >= 1, "应写出函数分片文件");
    let keyed = manifest_json
        .get("dic")
        .and_then(|x| x.as_array())
        .and_then(|a| a.iter().find(|d| d.get("key").is_some()))
        .or_else(|| {
            manifest_json
                .get("dic_funcs")
                .and_then(|x| x.as_object())
                .and_then(|o| {
                    o.values().find_map(|v| {
                        v.as_array()?.iter().find(|d| d.get("key").is_some())
                    })
                })
        })
        .expect("清单词条应带内容寻址 key");
    assert!(keyed.get("code").is_none(), "清单不应内联字节码");

    let loaded = imports::load_dic_cache(&cache_dir, &dic_path, &hash).expect("应命中磁盘缓存");
    assert_eq!(loaded.dic.len(), d.data.dic.len());
    assert_eq!(loaded.dic_funcs.len(), d.data.dic_funcs.len());
    let nd = NebulaDic::from_shared(&dic_path, Arc::new(loaded));
    assert_eq!(dic_run(&nd, "main"), "分片缓存");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn disk_cache_respects_total_cap_when_shards_dont_fit() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_int_setting("DIC_CACHE_DISK_MAX_FILE_BYTES", "");

    let dir = temp_dir("shard_cap");
    let cache_dir = dir.join("cache").to_string_lossy().to_string();
    let dic_path = dir.join("cap.n").to_string_lossy().to_string();
    let src = multi_func_src(3);
    let hash = imports::dic_hash_bytes(src.as_bytes());
    let d = NebulaDic::from_text(&dic_path, &src);
    let mut deps = HashMap::new();
    deps.insert(dic_path.clone(), hash.clone());

    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", "");
    imports::save_dic_cache(&cache_dir, &dic_path, &d.data, &deps);
    let manifest = PathBuf::from(imports::dic_cache_path(&cache_dir, &dic_path));
    let manifest_len = fs::metadata(&manifest).unwrap().len();
    let shard_total: u64 = fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("shard"))
        .map(|p| fs::metadata(p).unwrap().len())
        .sum();
    assert!(shard_total > 0, "应生成分片");
    let total = manifest_len + shard_total;

    // 上限压到总大小少 1 字节：分片放不下被跳过，清单仍能命中并惰性编译。
    imports::clear_dic_cache(&cache_dir);
    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", &(total - 1).to_string());
    imports::save_dic_cache(&cache_dir, &dic_path, &d.data, &deps);
    assert!(manifest.exists(), "预算内的清单应保留");
    let shards_after = fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".shard"))
        .count();
    assert_eq!(shards_after, 0, "超出总上限的分片应跳过");
    let loaded =
        imports::load_dic_cache(&cache_dir, &dic_path, &hash).expect("缺分片时清单仍应命中");
    assert_eq!(loaded.dic_funcs.len(), d.data.dic_funcs.len());
    let nd = NebulaDic::from_shared(&dic_path, Arc::new(loaded));
    assert_eq!(dic_run(&nd, "main"), "分片缓存");

    // 上限连清单都放不下时不写任何文件。
    imports::clear_dic_cache(&cache_dir);
    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", "8");
    imports::save_dic_cache(&cache_dir, &dic_path, &d.data, &deps);
    assert!(!manifest.exists(), "清单超限时不应写入");

    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", "");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn disk_cache_prunes_old_files_including_shards() {
    let _serial = SERIAL.lock().unwrap();
    init();

    let dir = temp_dir("prune");
    let cache_dir = dir.to_string_lossy().to_string();
    let old_shard = dir.join("shard_old.shard");
    fs::write(&old_shard, vec![b'x'; 40]).unwrap();
    std::thread::sleep(Duration::from_millis(20));

    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", "100");
    imports::write_dic_cache_file(&cache_dir, "one.n", &vec![b'1'; 40]);
    let p1 = PathBuf::from(imports::dic_cache_path(&cache_dir, "one.n"));
    assert!(p1.exists());
    assert!(old_shard.exists(), "未超限时不应删除旧分片");
    std::thread::sleep(Duration::from_millis(20));
    imports::write_dic_cache_file(&cache_dir, "two.n", &vec![b'2'; 40]);
    let p2 = PathBuf::from(imports::dic_cache_path(&cache_dir, "two.n"));
    assert!(!old_shard.exists(), "超限后应优先删除最旧的分片文件");
    assert!(p1.exists(), "较新的缓存清单应保留");
    assert!(p2.exists(), "刚写入的清单必须保留");

    set_int_setting("DIC_CACHE_DISK_MAX_BYTES", "");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resident_tier_enforces_caps_on_promotion() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(true);
    set_disk_cache(Some(false));

    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig {
        ttl: Duration::from_secs(60),
        mem_max_entries: 16,
        mem_max_bytes: 16 << 20,
        resident_max_entries: 1,
        resident_max_bytes: 32 << 20,
        min_bytes: 0,
        admit_hits: 1,
        promote_hits: 2,
        persist_hits: 100,
        dep_check: Duration::from_secs(1),
    });
    let data = Arc::new(BuildValue::new());
    compile_cache::insert("vp_a.n", "ha", "cache", data.clone(), false);
    compile_cache::insert("vp_b.n", "hb", "cache", data.clone(), false);

    assert!(compile_cache::lookup("vp_a.n", "ha").is_some());
    assert!(compile_cache::lookup("vp_a.n", "ha").is_some());
    assert_eq!(compile_cache::stats().resident_entries, 1, "第 2 次命中应提升常驻");
    assert!(compile_cache::lookup("vp_b.n", "hb").is_some());
    assert!(compile_cache::lookup("vp_b.n", "hb").is_some());
    let s = compile_cache::stats();
    assert_eq!(
        s.resident_entries, 1,
        "提升常驻后应立即按上限回收，不应等下一次写入"
    );
    assert!(s.evictions >= 1, "超出常驻上限应记录淘汰");

    set_disk_cache(None);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
}

#[test]
fn min_size_skips_memory_and_disk_cache() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(true);

    let dir = temp_dir("min_size");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();

    let dicp = dir.join("tiny.n");
    fs::write(&dicp, "\n[f]main\n小词库\n").unwrap();
    let dic_path = dicp.to_string_lossy().to_string();

    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig {
        min_bytes: 1 << 20,
        ..fast_config()
    });
    set_disk_cache(Some(true));

    for _ in 0..5 {
        let d = NebulaDic::from_file(&dic_path).unwrap();
        assert_eq!(dic_run(&d, "main"), "小词库");
    }
    compile_cache::flush_persist();
    assert_eq!(
        compile_cache::stats().entries(),
        0,
        "低于最低大小限制的产物不应驻留内存"
    );
    assert!(
        imports::list_dic_cache().is_empty(),
        "低于最低大小限制的产物不应落盘"
    );

    compile_cache::set_config(DicCacheConfig {
        min_bytes: 0,
        ..fast_config()
    });
    for _ in 0..5 {
        let _ = NebulaDic::from_file(&dic_path).unwrap();
    }
    compile_cache::flush_persist();
    assert_eq!(compile_cache::stats().resident_entries, 1);
    assert_eq!(imports::list_dic_cache().len(), 1);

    compile_cache::set_config(DicCacheConfig {
        min_bytes: 1 << 20,
        ..fast_config()
    });
    assert_eq!(
        compile_cache::stats().entries(),
        0,
        "提高最低大小限制后应回收已有小条目"
    );

    set_disk_cache(None);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
    imports::clear_dic_cache(&imports::dic_cache_dir());
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn once_loaded_dic_not_cached_until_repeated() {
    let _serial = SERIAL.lock().unwrap();
    init();
    set_memory_cache(true);

    let dir = temp_dir("admit");
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();

    let once_path = dir.join("startup.n").to_string_lossy().to_string();
    fs::write(&once_path, "\n[f]main\n启动一次\n").unwrap();
    let hot_path = dir.join("hot.n").to_string_lossy().to_string();
    fs::write(&hot_path, "\n[f]main\n常运行\n").unwrap();

    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig {
        admit_hits: 2,
        ..fast_config()
    });
    set_disk_cache(Some(false));

    let d = NebulaDic::from_file(&once_path).unwrap();
    assert_eq!(dic_run(&d, "main"), "启动一次");
    assert_eq!(
        compile_cache::stats().entries(),
        0,
        "只加载一次的启动词库不应进入缓存"
    );

    let _ = NebulaDic::from_file(&hot_path).unwrap();
    assert_eq!(
        compile_cache::stats().entries(),
        0,
        "首次加载尚未达到缓存门槛"
    );
    let d2 = NebulaDic::from_file(&hot_path).unwrap();
    assert_eq!(dic_run(&d2, "main"), "常运行");
    assert_eq!(
        compile_cache::stats().entries(),
        1,
        "重复加载的常运行词库应进入缓存"
    );
    let before = compile_cache::stats().memory_hits;
    let _ = NebulaDic::from_file(&hot_path).unwrap();
    assert!(
        compile_cache::stats().memory_hits > before,
        "进入缓存后应直接命中内存层"
    );

    // 关闭内存层、仅开磁盘层：一次性词库不落盘，重复加载的才落盘。
    set_memory_cache(false);
    set_disk_cache(Some(true));
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig {
        admit_hits: 2,
        ..fast_config()
    });

    let _ = NebulaDic::from_file(&once_path).unwrap();
    compile_cache::flush_persist();
    assert!(
        imports::list_dic_cache().is_empty(),
        "只加载一次的启动词库不应落盘"
    );
    let _ = NebulaDic::from_file(&hot_path).unwrap();
    compile_cache::flush_persist();
    assert!(
        imports::list_dic_cache().is_empty(),
        "首次加载尚未达到落盘门槛"
    );
    let _ = NebulaDic::from_file(&hot_path).unwrap();
    compile_cache::flush_persist();
    assert_eq!(
        imports::list_dic_cache().len(),
        1,
        "重复加载的常运行词库应落盘"
    );

    set_disk_cache(None);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    imports::clear_dic_cache(&imports::dic_cache_dir());
    let _ = std::env::set_current_dir(prev_cwd);
    let _ = fs::remove_dir_all(&dir);
}
