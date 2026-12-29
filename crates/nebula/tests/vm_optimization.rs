use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebula::lang::ast::parse_body;
use nebula::lang::compile::compile;
use nebula::runtime::core::model::{BuildDic, BuildValue};
use nebula::runtime::core::value::{set_global_var, Value};
use nebula::runtime::dict::compile_cache::{self, DicCacheConfig};
use nebula::runtime::dict::imports;
use nebula::runtime::exec::{inline_cache, mir};
use nebula::{dic_run, init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn set_memory_cache(on: bool) {
    set_global_var(
        "DIC_CACHE_MEM",
        Value::Str(if on { "开启".to_string() } else { String::new() }),
    );
}

fn run_with_mir(src: &str, enabled: bool) -> String {
    mir::set_enabled(enabled);
    let d = NebulaDic::from_text("vm_diff.n", src);
    let out = dic_run(&d, "main");
    mir::set_enabled(true);
    out
}

/// MIR 前缀执行与纯 VM 解释在常量 / 变量复制 / 表达式 / 输出上逐字节一致。
#[test]
fn mir_prefix_matches_vm_interpreter() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    mir::set_enabled(true);
    let cases = [
        "\n[f]main\na:0\na+:7\na+:3\n%a%",
        "\n[f]main\nx:5\ny:[%x%*2+1]\n%y%",
        "\n[f]main\ns:foo\nt:%s%\n%t%",
        "\n[f]main\na:1\nb:2\nc:[%a%+%b%*3]\n%c%",
        "\n[f]main\na:1.5\nb:[%a%+0.25]\n%b%",
        "\n[f]main\na:007\n%a%",
        "\n[f]main\na:10\nb:[%a%/4]\n%b%",
        "\n[f]main\nj:{\"x\":1}\n%j%",
    ];
    for src in cases {
        let plain = run_with_mir(src, false);
        let with_mir = run_with_mir(src, true);
        assert_eq!(plain, with_mir, "MIR 与解释器输出不一致：{src}");
    }
}

/// 可降级前缀确实生成 MIR 指令，且遇到未支持指令安全停止。
#[test]
fn mir_compile_prefix_covers_supported_ops() {
    init();
    let owned: Vec<String> = vec![
        "a:0".to_string(),
        "b:[%a%+1]".to_string(),
        "%b%".to_string(),
    ];
    let nums: Vec<i64> = (1..=owned.len() as i64).collect();
    let instrs = compile(&parse_body(&owned, &nums));
    let f = mir::compile_prefix(&instrs).expect("应生成 MIR");
    assert!(f.complete);
    assert!(!f.ops.is_empty());

    let owned2: Vec<String> = vec!["a:0".to_string(), "循环:i=2".to_string()];
    let nums2: Vec<i64> = (1..=owned2.len() as i64).collect();
    let instrs2 = compile(&parse_body(&owned2, &nums2));
    if let Some(f2) = mir::compile_prefix(&instrs2) {
        assert!(!f2.complete, "遇到循环等未支持指令应只覆盖前缀");
    }
}

/// 内存编译缓存统计：依赖复核、淘汰计数可观测。
#[test]
fn compile_cache_exposes_stats() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    set_memory_cache(true);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig {
        ttl: Duration::from_secs(60),
        mem_max_entries: 1,
        mem_max_bytes: 1 << 20,
        resident_max_entries: 8,
        resident_max_bytes: 1 << 20,
        min_bytes: 0,
        admit_hits: 1,
        promote_hits: 10,
        persist_hits: 10,
        dep_check: Duration::ZERO,
    });
    let data = Arc::new(BuildValue::new());
    compile_cache::insert("vpath_a.n", "hash_a", "cache", data.clone(), false);
    assert!(compile_cache::lookup("vpath_a.n", "hash_a").is_some());
    let s = compile_cache::stats();
    assert!(s.dep_checks >= 1, "依赖复核应可统计");
    assert!(s.memory_hits >= 1);

    compile_cache::insert("vpath_b.n", "hash_b", "cache", data, false);
    assert!(
        compile_cache::stats().evictions >= 1,
        "超过条目上限应记录淘汰"
    );

    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
}

/// 变量函数自引用：MIR 与 VM 都必须由活动 getter 守卫截断递归。
#[test]
fn variable_function_self_reference_terminates() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    let src = "\n[变量]自\n%自%\n\n[f]main\n%自%";
    assert_eq!(run_with_mir(src, false), "%自%");
    assert_eq!(run_with_mir(src, true), "%自%");
}

/// MIR / 内联缓存共享词库产物在并发执行下保持语义一致。
#[test]
fn mir_concurrent_execution_is_consistent() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    mir::set_enabled(true);
    let src = "\n[f]main\na:1\nb:[%a%+2]\nc:[%b%*3]\n%c%";
    let d = Arc::new(NebulaDic::from_text("mir_threads.n", src));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let d = d.clone();
            std::thread::spawn(move || dic_run(&d, "main"))
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().expect("线程不应 panic"), "9");
    }
}

/// 单槽输出内联缓存：循环内重复输出同一值时命中缓存且输出不变。
#[test]
fn out_lower_inline_cache_hits() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    mir::set_enabled(true);
    let before = inline_cache::stats();
    let src = "\n[f]main\nx:7\n循环:i=20\n    %x%\n结尾";
    let d = NebulaDic::from_text("out_ic.n", src);
    assert_eq!(dic_run(&d, "main"), "7".repeat(20));
    assert!(
        inline_cache::stats().out_hits > before.out_hits,
        "重复输出同一标量应命中单槽输出缓存"
    );
}

/// 并发首次加载同一词库复用单飞编译，不重复编译且结果一致。
#[test]
fn concurrent_first_load_single_flight() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    set_memory_cache(true);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig {
        ttl: Duration::from_secs(60),
        mem_max_entries: 16,
        mem_max_bytes: 16 << 20,
        resident_max_entries: 16,
        resident_max_bytes: 16 << 20,
        min_bytes: 0,
        admit_hits: 1,
        promote_hits: 2,
        persist_hits: 2,
        dep_check: Duration::from_secs(1),
    });
    let dir = std::env::temp_dir().join(format!("nebula_vm_opt_sf_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("private")).unwrap();
    let prev = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let file = dir.join("sf.n");
    std::fs::write(&file, "\n[f]main\n并发单飞\n").unwrap();
    let path = file.to_string_lossy().to_string();
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let p = path.clone();
            let b = barrier.clone();
            std::thread::spawn(move || {
                b.wait();
                let d = NebulaDic::from_file(&p).unwrap();
                dic_run(&d, "main")
            })
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().expect("线程不应 panic"), "并发单飞");
    }
    let _ = std::env::set_current_dir(prev);
    let _ = std::fs::remove_dir_all(&dir);
    compile_cache::clear();
    compile_cache::set_config(DicCacheConfig::default());
    set_memory_cache(false);
}

/// 磁盘缓存依赖指纹记忆化：依赖内容变化（长度/mtime 变化）必须回退未命中。
#[test]
fn disk_cache_dependency_change_invalidates() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    let dir = std::env::temp_dir().join(format!("nebula_vm_opt_dep_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());

    let main = dir.join("main.n");
    let dep = dir.join("dep.n");
    std::fs::write(&main, "\n[f]main\nok\n").unwrap();
    std::fs::write(&dep, "\n[函数]d\n1\n").unwrap();
    let main_s = main.to_string_lossy().to_string();
    let dep_s = dep.to_string_lossy().to_string();
    let main_hash = imports::dic_hash_bytes(&std::fs::read(&main).unwrap());
    let dep_hash = imports::dic_hash_bytes(&std::fs::read(&dep).unwrap());

    let cache_dir = dir.join("cache").to_string_lossy().to_string();
    let mut value = BuildValue::new();
    value.deps.insert(main_s.clone(), main_hash.clone());
    value.deps.insert(dep_s.clone(), dep_hash.clone());
    imports::save_dic_cache(&cache_dir, &main_s, &value, &value.deps);
    assert!(
        imports::load_dic_cache(&cache_dir, &main_s, &main_hash).is_some(),
        "依赖未变时磁盘缓存应命中"
    );
    // 第二次命中走依赖指纹记忆。
    assert!(imports::load_dic_cache(&cache_dir, &main_s, &main_hash).is_some());
    // 修改依赖内容（长度变化）后必须拒绝旧缓存。
    std::fs::write(&dep, "\n[函数]d\n2\n额外内容\n").unwrap();
    assert!(
        imports::load_dic_cache(&cache_dir, &main_s, &main_hash).is_none(),
        "依赖变化后磁盘缓存必须失效"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 跨进程画像字段随编译产物序列化 / 反序列化保留。
#[test]
fn profile_roundtrips_through_cache_payload() {
    init();
    let mut v = BuildValue::new();
    v.profile.hot_funcs = vec!["热函数".to_string()];
    let bytes = nebula::runtime::dict::imports::marshal_build_value(&v).unwrap();
    let back = nebula::runtime::dict::imports::unmarshal_build_value(&bytes).unwrap();
    assert_eq!(back.profile.hot_funcs, vec!["热函数".to_string()]);
}

/// 调用内联缓存命中并在函数表变更后失效。
#[test]
fn call_inline_cache_hits_and_invalidates() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    mir::set_enabled(true);
    let src = "\n[函数]加一 参数1\nr:[%参数1%+1]\n%r%\n\n[f]main\na:0\n循环:i=20\n    a:$加一 %a%$\n结尾\n%a%";
    let before = inline_cache::stats();
    let mut d = NebulaDic::from_text("ic_test.n", src);
    assert_eq!(dic_run(&d, "main"), "20");
    let after = inline_cache::stats();
    assert!(
        after.call_hits > before.call_hits,
        "重复调用应命中调用内联缓存"
    );

    let mut other = BuildDic::new("加一");
    other.param_rule = "1".to_string();
    other.text = vec!["r:[%参数1%+2]".to_string(), "%r%".to_string()];
    Arc::get_mut(&mut d.data)
        .expect("词库数据未被共享")
        .merge_funcs(&[Arc::new(other)]);
    // 首次匹配仍是旧词条（append 语义），但代次变化必须让缓存失效并重新解析。
    assert_eq!(dic_run(&d, "main"), "20");
    assert!(
        inline_cache::stats().call_invalidations > after.call_invalidations,
        "函数表代次变化应使调用缓存失效"
    );
}

#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
#[test]
fn mir_locals_are_jitted_and_deopt_on_large_input() {
    use nebula::runtime::exec::jit;
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    let src = "\n[函数]算 参数1\nx:[%参数1%+1]\ny:[%x%*2]\nr:[%y%-1]\n%r%\n\n[f]main\na:0\n循环:i=300\n    a:$算 3$\n结尾\na:$算 9223372036854775807$\n%a%";
    let d = NebulaDic::from_text("jit_mir_locals.n", src);
    let hot = dic_run(&d, "main");
    assert!(d.jit_compiled() > 0, "MIR 纯数值函数应被 JIT 编译");
    assert_eq!(
        hot,
        "18446744073709551615",
        "大数参数触发 deopt 后应回到解释器按 BigDecimal 计算"
    );
    jit::set_enabled(false);
    let plain_dic = NebulaDic::from_text("jit_mir_locals_plain.n", src);
    let plain = dic_run(&plain_dic, "main");
    jit::set_enabled(true);
    assert_eq!(hot, plain, "JIT 与纯解释器输出应一致");
    let _ = jit::stats().deopts;

    // 运行期热点函数应进入可持久化画像。
    let bytes = imports::marshal_build_value(&d.data).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let hot_list = json
        .get("profile")
        .and_then(|p| p.get("hot_funcs"))
        .and_then(|a| a.as_array())
        .expect("缓存 JSON 应包含跨进程画像");
    assert!(hot_list.iter().any(|x| x.as_str() == Some("算")));
}
