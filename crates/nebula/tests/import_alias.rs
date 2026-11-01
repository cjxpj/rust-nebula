use std::path::PathBuf;
use std::sync::Mutex;

use nebula::{dic_run, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula_alias_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn alias_calls_library_function_as_member() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("member");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(private.join("lib.n"), "\n[公开函数]问候\n来自别名\n").unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "$引入 lib.n 为 工具$\n\n[f]main\n$工具.问候$\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "来自别名");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn alias_passes_arguments() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("args");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(
        private.join("lib.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "$引入 lib.n 为 工具$\n\n[f]main\n$工具.加法 2 3$\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "5");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_alias_reports_diagnostic_before_import() {
    let warns =
        nebula::runner::check_dic("t.n", "$引入 missing.n 为 工.具$\n\n[f]main\nx\n").unwrap();
    assert!(
        warns
            .iter()
            .any(|w| w.code == nebula::diagnostic::code::MODULE_ALIAS),
        "warnings were {warns:?}"
    );
}

#[test]
fn duplicate_alias_reports_diagnostic() {
    let warns = nebula::runner::check_dic(
        "t.n",
        "$引入 missing.n 为 工具$\n$引入 missing2.n 为 工具$\n\n[f]main\nx\n",
    )
    .unwrap();
    assert!(
        warns
            .iter()
            .any(|w| w.code == nebula::diagnostic::code::MODULE_ALIAS),
        "warnings were {warns:?}"
    );
}

/// `$引用 模块.函数$` 取到的函数值可以继续调用。
#[test]
fn dot_reference_works_with_alias() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("ns_ref");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(
        private.join("lib.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(
        &main,
        "$引入 lib.n 为 工具$\n\n[f]main\n回调:$引用 工具.加法$\n$%回调% 4 5$\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "9");
    let _ = std::fs::remove_dir_all(&dir);
}
