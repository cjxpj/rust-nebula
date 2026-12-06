use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_watch_{}_{}_{}",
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

fn slash(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `$监视目录$`：监听目录里的新建文件后执行函数值回调，回调能读到相对路径 JSON。
#[test]
fn watch_directory_runs_callback_for_structure_change() {
    nebula::init();
    let base = temp_dir("callback");
    let watched = base.join("watched");
    fs::create_dir_all(&watched).unwrap();
    let out = base.join("events.json");

    let src = format!(
        "\n[函数]监视 事件\n$写文件 {} %事件%$\n\n[f]main\n监视:$监视目录 %函数@监视% {}$\n$延迟 800$\n应用已启动\n",
        slash(&out),
        slash(&watched)
    );
    let dic = nebula::NebulaDic::from_text("watch_main.n", &src);
    let runner = std::thread::spawn(move || nebula::dic_run(&dic, "main"));

    // 等监视注册完成后再建文件，避免事件发生在 watch 之前。
    std::thread::sleep(Duration::from_millis(300));
    fs::write(watched.join("新建.txt"), "x").unwrap();
    let main_out = runner.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !out.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        out.is_file(),
        "目录监视没有触发回调；主词库输出：{main_out:?}"
    );
    let text = fs::read_to_string(&out).unwrap();
    assert!(
        text.contains("新建.txt"),
        "回调事件里没有新文件：{text:?}；主词库输出：{main_out:?}"
    );

    let _ = fs::remove_dir_all(&base);
}
