use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula_engine::{dic_run, Engine, EngineConfig, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "nebula_engine_cwd_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 宿主配置 dataDir 后，进程 cwd 必须切到该目录：
/// `$写文件 private/...` 等相对路径才会落在 <数据目录>/private，而不是启动时的 cwd。
#[test]
fn engine_run_switches_cwd_to_data_dir() {
    nebula_engine::init();
    let base = temp_dir("run");
    let data = base.join("NebulaData");
    let old = std::env::current_dir().unwrap();

    let mut engine = Engine::new(EngineConfig {
        data_dir: data.to_string_lossy().into_owned(),
        ..Default::default()
    });
    engine.run().expect("engine.run 应成功");
    let now = std::env::current_dir().unwrap();
    assert_eq!(
        now.canonicalize().unwrap(),
        data.canonicalize().unwrap(),
        "Engine::run 后 cwd 应位于数据目录"
    );

    let marker = "engine-cwd-private-marker.txt";
    let d = NebulaDic::from_text(
        "t.n",
        &format!("\n[f]main\n$写文件 private/{marker} 1$\n"),
    );
    dic_run(&d, "main");
    assert!(
        data.join("private").join(marker).is_file(),
        "private 文件应落在数据目录/private：{}",
        data.join("private").display()
    );
    assert!(
        !old.join("private").join(marker).is_file(),
        "private 文件不应落在启动时的 cwd：{}",
        old.join("private").display()
    );

    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}
