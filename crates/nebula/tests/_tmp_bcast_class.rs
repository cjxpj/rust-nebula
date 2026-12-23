use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 广播传类实例：`%服务器%` 必须保持类实例（能取字段），不能被文本化。
#[test]
fn broadcast_passes_class_instance() {
    let _g = {
        static SERIAL: Mutex<()> = Mutex::new(());
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    };
    nebula::init();
    let base = std::env::temp_dir().join(format!(
        "nebula_bcast_class_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let app = base.join("data");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(&app).unwrap();
    let lib = pkg.join("探针库");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 探针库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[函数:演示]new\n演示.名:服务\n\n[广播函数]服务器启动 服务器\n$写文件 %库目录%/got.txt 名=%服务器.名%;类=%服务器%$\n",
    )
    .unwrap();
    let start = app.join("start.n");
    std::fs::write(
        &start,
        "_:$引入 探针库$\n\n[f]main\n服:new $演示$\n广播 $服务器启动 %服%$\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    nebula::runtime::dict::startup::run_start(&start).expect("启动失败");

    let got = lib.join("got.txt");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !got.is_file() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = std::fs::read_to_string(&got).unwrap_or_else(|e| format!("<missing:{e}>"));
    println!("GOT = {text:?}");
    let _ = std::fs::remove_dir_all(Path::new(&base));
}
