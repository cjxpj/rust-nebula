use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula_engine::{dic_run, init, NebulaDic};

/// 生成唯一临时目录，避免与其它测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "nebula_appdir_lock_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = fs::create_dir_all(&d);
    d
}

/// 归一化路径比较（Windows 大小写不敏感，统一 / 分隔）。
fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let (a, b) = (norm(a), norm(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// 平台下发并锁定数据目录后，`$设置工作目录` 不得覆盖。
#[test]
fn locked_app_dir_ignores_set_working_dir() {
    init();
    let base = temp_dir("lock");
    let locked = base.join("locked");
    let other = base.join("other");
    fs::create_dir_all(&locked).unwrap();
    fs::create_dir_all(&other).unwrap();

    nebula_engine::layout::lock_app_dir(&locked.to_string_lossy());
    assert!(nebula_engine::layout::app_dir_is_locked());
    assert!(
        same_path(
            &nebula_engine::layout::app_dir(),
            &locked.to_string_lossy()
        ),
        "锁定后数据目录应为平台下发值：{}",
        nebula_engine::layout::app_dir()
    );

    let src = format!(
        "\n[f]main\n$设置工作目录 {}$\n",
        other.to_string_lossy().replace('\\', "/")
    );
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main");
    assert!(
        same_path(
            &nebula_engine::layout::app_dir(),
            &locked.to_string_lossy()
        ),
        "锁定后 $设置工作目录 不应改变数据目录：{}",
        nebula_engine::layout::app_dir()
    );

    let _ = std::env::set_current_dir(&base);
    let _ = fs::remove_dir_all(&base);
}
