//! 启动文件夹（库形式启动）端到端测试：目录下全部 .n 合并成一个启动词库。
//!
//! 验证「目录包合并」三点：① 兄弟文件里的 `[函数]` 可被 main.n 跨文件直接调用（无需 `$引入`）；
//! ② 多文件的 `[f]初始化` 都在共享作用域按序执行；③ 缺少 `main.n` 时报错。

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::runtime::dict::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_startup_dir_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 启动文件夹下多个 .n 合并：跨文件调用 + 多个初始化都执行。
#[test]
fn startup_dir_merges_all_n_files() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("merge");
    let app = base.join("data");
    std::fs::create_dir_all(&app).unwrap();
    let start_dir = base.join("启动");
    std::fs::create_dir_all(&start_dir).unwrap();

    // main.n：入口，调用兄弟文件里的函数，并写一个初始化标记。
    std::fs::write(
        start_dir.join("main.n"),
        format!(
            "\n[f]初始化\n$写文件 {}/主.txt 主$\n\n[f]main\n$打招呼 世界$\n",
            base.display()
        ),
    )
    .unwrap();
    // 工具.n：兄弟文件，私有函数 + 自己的初始化，都不需要 $引入。
    std::fs::write(
        start_dir.join("工具.n"),
        format!(
            "\n[f]初始化\n$写文件 {}/从.txt 从$\n\n[函数]打招呼 参数1\n你好 %参数1%\n",
            base.display()
        ),
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let out = startup::run_start_dir(&start_dir).expect("启动文件夹执行失败");

    // 跨文件函数调用成功。
    assert!(out.contains("你好 世界"), "跨文件调用应成功，实际输出={out:?}");
    // 两个文件的 [f]初始化 都执行。
    assert!(
        base.join("主.txt").is_file(),
        "main.n 的初始化应执行"
    );
    assert!(
        base.join("从.txt").is_file(),
        "兄弟文件的初始化应执行"
    );

    let _ = std::fs::remove_dir_all(&base);
}

/// 缺少 main.n 时直接报错，不静默跳过。
#[test]
fn startup_dir_requires_main() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("no_main");
    let app = base.join("data");
    std::fs::create_dir_all(&app).unwrap();
    let start_dir = base.join("启动");
    std::fs::create_dir_all(&start_dir).unwrap();
    std::fs::write(start_dir.join("工具.n"), "\n[函数]打招呼 参数1\n你好 %参数1%\n").unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let err = startup::run_start_dir(&start_dir).expect_err("缺少 main.n 应报错");
    assert!(err.to_string().contains("main.n"), "错误应点名 main.n：{err}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 引入不存在的库时启动直接失败，不带着残缺的库继续运行。
#[test]
fn startup_fails_on_missing_import() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("missing_import");
    let app = base.join("data");
    std::fs::create_dir_all(&app).unwrap();
    let start_dir = base.join("启动");
    std::fs::create_dir_all(&start_dir).unwrap();
    std::fs::write(
        start_dir.join("main.n"),
        "$引入 不存在的库$\n\n[f]main\nok\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let err = startup::run_start_dir(&start_dir).expect_err("缺少库应报错");
    let msg = err.to_string();
    assert!(msg.contains("引入失败"), "错误应说明引入失败：{msg}");
    assert!(msg.contains("不存在的库"), "错误应点名缺失的库：{msg}");

    let _ = std::fs::remove_dir_all(&base);
}
