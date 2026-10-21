//! 词库编译缓存的**并发写入**安全。
//!
//! 单独一个测试文件（**进程级隔离**）：本用例会**显式开启**编译缓存（`set_dic_cache(Some(true))`）
//! 并固定应用数据目录，二者都是进程级全局状态。
//!
//! 覆盖场景：多线程对**同一路径**（`racy.n`）写入**不同内容**并反复编译。
//! 期望：每个线程始终得到自己内容的执行结果（缓存不得「串味」）；缓存写入不得因并发而失败。

use nebula_engine::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!("nebula_{}_{}_{}", tag, std::process::id(), uniq));
    let _ = std::fs::create_dir_all(&p);
    p
}

#[test]
fn concurrent_same_path_compiles_stay_consistent() {
    init();
    let dir = temp_dir("cacheconc");
    nebula_engine::layout::set_app_dir(&dir.to_string_lossy());
    nebula_engine::runner::set_dic_cache(Some(true));

    let threads = 24usize;
    let rounds = 10usize;
    let mut hs = Vec::new();
    for i in 0..threads {
        hs.push(std::thread::spawn(move || {
            let src = format!("\n[f]main\nT{}\n", i);
            for r in 0..rounds {
                let d = NebulaDic::from_text("racy.n", &src);
                let out = dic_run(&d, "main");
                assert_eq!(
                    out.trim(),
                    format!("T{}", i),
                    "第 {r} 轮：缓存串味（线程 {i} 拿到了别的内容）"
                );
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }

    let _ = std::fs::remove_dir_all(&dir);
}
