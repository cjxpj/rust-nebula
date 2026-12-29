use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nebula::runtime::dict::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_broadcast_{}_{}_{}",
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

/// 两个库的 `[广播函数]服务器启动` 都应被 `广播 $服务器启动 数据$` 异步调用。
#[test]
fn broadcast_calls_all_registered_functions_async() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("emit");
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    for name in ["甲库", "乙库"] {
        let lib = pkg.join(name);
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            lib.join("nebula.ini"),
            format!("名称 = {name}\n版本 = 1.0.0\n"),
        )
        .unwrap();
        std::fs::write(
            lib.join("main.n"),
            "\n[广播函数]服务器启动 数据\n$写文件 %库目录%/got.txt %数据%$\n",
        )
        .unwrap();
    }
    let start = app.join("start.n");
    std::fs::write(
        &start,
        "_:$引入 甲库$\n_:$引入 乙库$\n\n[f]main\n服务:hello\n广播 $服务器启动 %服务%$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");

    let deadline = Instant::now() + Duration::from_secs(3);
    let a = pkg.join("甲库/got.txt");
    let b = pkg.join("乙库/got.txt");
    while Instant::now() < deadline && (!a.is_file() || !b.is_file()) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&a).unwrap_or_default(), "hello");
    assert_eq!(std::fs::read_to_string(&b).unwrap_or_default(), "hello");

    let _ = std::fs::remove_dir_all(&base);
}

/// 启动广播派发后才运行期引入的库，注册的 `[广播函数]服务器启动` 应补发收到服务器参数。
#[test]
fn startup_broadcast_reaches_runtime_imported_library() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("late");
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    let lib = pkg.join("丙库");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 丙库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[广播函数]服务器启动 服务器\n$写文件 %库目录%/got.txt %服务器%$\n",
    )
    .unwrap();
    let start = app.join("start.n");
    std::fs::write(
        &start,
        "\n[f]main\n服务:hello\n广播 $服务器启动 %服务%$\n异步=任务:$引入 丙库$\n_:$任务.执行$\n_:$任务.等待 5000$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");

    let deadline = Instant::now() + Duration::from_secs(3);
    let marker = lib.join("got.txt");
    while Instant::now() < deadline && !marker.is_file() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap_or_default(), "hello");

    let _ = std::fs::remove_dir_all(&base);
}

/// 库内子包文件的广播按整库包执行：能调用同包其他文件的私有函数与 `%函数@名%`。
#[test]
fn library_broadcast_in_subpackage_sees_sibling_files() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("subpkg");
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    let lib = pkg.join("广播子包库");
    let sub = lib.join("子包");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 广播子包库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(lib.join("入口.n"), "$引入 @/子包$\n").unwrap();
    std::fs::write(
        sub.join("入口.n"),
        "\n[广播函数]服务器启动 数据\n私:$探针内部 %数据%$\n回:$探针回调 %数据%$\n$写文件 %库目录%/私.txt %私%$\n$写文件 %库目录%/回.txt %回%$\n",
    )
    .unwrap();
    std::fs::write(
        sub.join("内部.n"),
        "\n[函数]探针内部 值\n返回 私有:%值%\n",
    )
    .unwrap();
    std::fs::write(
        sub.join("回调.n"),
        "\n[公开函数]探针回调 值\n返回 回调:%值%\n",
    )
    .unwrap();
    let start = app.join("start.n");
    std::fs::write(
        &start,
        "_:$引入 广播子包库$\n\n[f]main\n服务:hello\n广播 $服务器启动 %服务%$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    startup::run_start(&start).expect("启动词库执行失败");

    let deadline = Instant::now() + Duration::from_secs(3);
    let marker = lib.join("私.txt");
    let marker2 = lib.join("回.txt");
    while Instant::now() < deadline && (!marker.is_file() || !marker2.is_file()) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap_or_default(),
        "私有:hello"
    );
    assert_eq!(
        std::fs::read_to_string(&marker2).unwrap_or_default(),
        "回调:hello"
    );

    let _ = std::fs::remove_dir_all(&base);
}
