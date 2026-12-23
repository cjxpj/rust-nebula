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

/// 相互 $引入 的库必须在编译期被循环检测截断，不能无限递归爆栈。
#[test]
fn mutual_import_cycle_is_reported_not_stack_overflow() {
    let dir = temp_dir("mutual");
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    init();
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());

    let pkg = dir.join("pkg");
    let a = pkg.join("a");
    let b = pkg.join("b");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::write(a.join("main.n"), "\n$引入 b$\n\n[f]main\nA\n").unwrap();
    fs::write(b.join("main.n"), "\n$引入 a$\n\n[公开函数]B\nB\n").unwrap();

    let d =
        NebulaDic::from_file(a.join("main.n").to_str().unwrap()).expect("循环引入不应导致词库构建失败");
    assert_eq!(dic_run(&d, "main"), "A");

    let _ = fs::remove_dir_all(&dir);
}
