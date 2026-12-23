use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

use nebula::{dic_run, init, NebulaDic};

/// 生成唯一临时目录，避免与其它测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nebula_test_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let _ = fs::create_dir_all(&d);
    d
}

/// 同一测试二进制里的用例都会改全局 app 目录，串行执行避免互相覆盖。
fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn setup(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();
    dir
}

#[test]
fn executor_imports_library() {
    let _guard = env_lock();
    let dir = setup("execimport");

    let lib = nebula::base::paths::pkg_root().join("工具库");
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[公开函数]打招呼 参数1\n你好，%参数1%\n",
    )
    .unwrap();

    fs::create_dir_all(dir.join("private")).unwrap();
    fs::write(
        dir.join("private").join("子词库.n"),
        "\n[f]main\n%名字%:$打招呼 世界$\n",
    )
    .unwrap();

    let src = "\n[f]main\ns:$创建执行$\n$s.引入 工具库$\n$s.设置变量 名字 张三$\nr:$s.执行文件 private/子词库.n main$\n$r.结果$\n";
    let d = NebulaDic::from_text("private/入口.n", src);
    assert_eq!(dic_run(&d, "main"), "张三:你好，世界");

    let _ = fs::remove_dir_all(&dir);
}

/// 执行器设置工作目录后，子词库里的 `@/` 应以该目录为根。
#[test]
fn executor_workdir_changes_at_root() {
    let _guard = env_lock();
    let dir = setup("execworkdir");

    fs::create_dir_all(dir.join("private").join("素材")).unwrap();
    fs::write(dir.join("private").join("素材").join("a.txt"), "素材内容").unwrap();
    fs::write(
        dir.join("private").join("子词库.n"),
        "\n[f]main\n$读文件 @/a.txt$\n",
    )
    .unwrap();

    let src = "\n[f]main\ns:$创建执行$\n$s.设置工作目录 private/素材$\nr:$s.执行文件 private/子词库.n main$\n$r.结果$\n";
    let d = NebulaDic::from_text("private/入口.n", src);
    assert_eq!(dic_run(&d, "main"), "素材内容");

    let _ = fs::remove_dir_all(&dir);
}

/// `$临时写文件$` 返回可读的临时文件路径（默认 .n，可指定扩展名）。
#[test]
fn temp_write_file_returns_readable_path() {
    let _guard = env_lock();
    let dir = setup("tempwrite");

    let src = "\n[f]main\np:$临时写文件 你好 n$\n$读文件 %p%$\n";
    let d = NebulaDic::from_text("private/入口.n", src);
    assert_eq!(dic_run(&d, "main"), "你好");

    nebula::base::fs::tempdir::cleanup_all();
    let _ = fs::remove_dir_all(&dir);
}
