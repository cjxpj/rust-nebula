use std::fs;
use std::path::PathBuf;

use nebula::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "nebula_import_cycle_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 相互 $引入 的词库必须在编译期被循环检测截断，不能无限递归爆栈。
#[test]
fn mutual_import_cycle_is_reported_not_stack_overflow() {
    let dir = temp_dir("mutual");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    init();

    let a = dir.join("a.n");
    let b = dir.join("b.n");
    fs::write(&a, "\n$引入 b.n$\n\n[f]main\nA\n").unwrap();
    fs::write(&b, "\n$引入 a.n$\n\n[公开函数]B\nB\n").unwrap();

    let d = NebulaDic::from_file(&a.to_string_lossy()).expect("循环引入不应导致词库构建失败");
    assert_eq!(dic_run(&d, "main"), "A");

    let _ = fs::remove_dir_all(&dir);
}
