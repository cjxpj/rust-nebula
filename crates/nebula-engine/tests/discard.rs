use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use nebula_engine::runner::{dic_run, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_discard_{}_{}_{}",
        tag,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `_:` 右侧照常执行，但不会把结果保存为 `_` 变量。
#[test]
fn underscore_assignment_executes_but_does_not_store() {
    let _g = serial();
    nebula_engine::init();
    let base = temp_dir("store");
    let app = base.join("data");
    std::fs::create_dir_all(&app).unwrap();
    let target = base.join("written.txt");
    let start = app.join("start.n");
    std::fs::write(
        &start,
        format!(
            "_:$写文件 {} yes$\n\n[f]main\n结果:%_%\n",
            target.display()
        ),
    )
    .unwrap();

    nebula_engine::layout::set_app_dir(&app.to_string_lossy());
    nebula_engine::layout::set_program_dir(&base.to_string_lossy());
    let d = NebulaDic::from_file(&start.to_string_lossy()).expect("词库编译失败");
    let out = dic_run(&d, "");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap_or_default().trim(),
        "yes"
    );
    assert!(
        d.val.get("_").is_none(),
        "`_` 不应保存值，实际为 {:?}",
        d.val.get("_")
    );
    assert!(out.contains("%_%") || !out.contains("结果:yes"));

    let _ = std::fs::remove_dir_all(&base);
}
