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
