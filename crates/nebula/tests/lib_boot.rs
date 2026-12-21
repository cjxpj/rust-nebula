use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nebula::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_lib_boot_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_lib(base: &PathBuf, name: &str, ini: &str, main: &str) -> PathBuf {
    let dir = base.join("pkg").join(name);
    fs::create_dir_all(&dir).unwrap();
    if !ini.is_empty() {
        fs::write(dir.join("nebula.ini"), ini).unwrap();
    }
    fs::write(dir.join("main.n"), main).unwrap();
    dir
}

fn wait_file(path: &PathBuf, timeout: Duration) {
    let start = Instant::now();
    while !path.is_file() {
        assert!(start.elapsed() < timeout, "等待文件超时：{}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 引擎统一加载 pkg 库：管理面板优先完成初始化与启动广播注册，其余自启库各自独立异步启动，未勾选的不启动。
#[test]
fn engine_boots_panel_first_then_other_libs_async_each() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("boot");
    let app = base.join("data");
    fs::create_dir_all(app.join("private/system/config")).unwrap();

    let panel = write_lib(
        &base,
        "管理面板",
        "名称 = 管理面板\n版本 = 1.0.0\n",
        "\n[f]初始化\n$写文件 %库目录%/panel_init 1$\n\n[广播函数]服务器启动 服务器\n$延迟 300$\n$写文件 %库目录%/panel_ready 1$\n",
    );
    let other_body = "\n[f]初始化\n$写文件 %库目录%/started 1$\n如果:$存在文件 %库目录%/../管理面板/panel_ready$\n    $写文件 %库目录%/saw_panel 1$\n如果尾\n$延迟 500$\n$写文件 %库目录%/done 1$\n";
    let other_b = write_lib(
        &base,
        "OtherB",
        "名称 = OtherB\n版本 = 1.0.0\n自启动 = true\n",
        other_body,
    );
    let other_c = write_lib(
        &base,
        "OtherC",
        "名称 = OtherC\n版本 = 1.0.0\n",
        other_body,
    );
    let disabled = write_lib(
        &base,
        "DisabledD",
        "名称 = DisabledD\n版本 = 1.0.0\n自启动 = false\n",
        "\n[f]初始化\n$写文件 %库目录%/started 1$\n",
    );
    let unsupported = write_lib(
        &base,
        "UnsupportedU",
        "名称 = UnsupportedU\n版本 = 1.0.0\n自启动 = null\n",
        "\n[f]初始化\n$写文件 %库目录%/started 1$\n",
    );
    fs::write(
        app.join("private/system/config/库管理.json"),
        r#"{"OtherC":true,"UnsupportedU":true}"#,
    )
    .unwrap();

    let start = app.join("start.n");
    fs::write(
        &start,
        "$引入 管理面板$\n\n[f]初始化\n服务器:$创建服务器 127.0.0.1:0$\n$服务器.启动$\n\n[f]main\n广播 $服务器启动 %服务器%$\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::broadcast::clear();
    nebula::runner::clear_lib_init_done();

    let t0 = Instant::now();
    startup::run_start(&start).expect("启动词库执行失败");
    let boot_elapsed = t0.elapsed();
    assert!(panel.join("panel_init").is_file(), "管理面板应先完成初始化");
    assert!(
        panel.join("panel_ready").is_file(),
        "管理面板的启动广播注册应先完成后再启动其他库"
    );
    assert!(
        boot_elapsed >= Duration::from_millis(250),
        "启动阶段应等待管理面板启动处理器结束，实际 {:?}",
        boot_elapsed
    );

    wait_file(&other_b.join("started"), Duration::from_secs(3));
    wait_file(&other_c.join("started"), Duration::from_secs(3));
    wait_file(&other_b.join("saw_panel"), Duration::from_secs(3));
    wait_file(&other_c.join("saw_panel"), Duration::from_secs(3));
    let t_other = Instant::now();
    wait_file(&other_b.join("done"), Duration::from_secs(3));
    wait_file(&other_c.join("done"), Duration::from_secs(3));
    assert!(
        t_other.elapsed() < Duration::from_millis(900),
        "其余库应各自并发启动（各自 500ms 延迟，串行会超过 1000ms），实际 {:?}",
        t_other.elapsed()
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !disabled.join("started").is_file(),
        "关闭自启动的库不应被引擎加载"
    );
    assert!(
        !unsupported.join("started").is_file(),
        "自启动 = null 的库不应被引擎加载（即使配置表里写着 true）"
    );
    let table = fs::read_to_string(app.join("private/system/config/库管理.json")).unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&table).unwrap_or_else(|e| panic!("配置无效：{e}：{table}"));
    assert_eq!(v["OtherC"], serde_json::json!(true), "{table}");
    assert_eq!(v["OtherB"], serde_json::json!(true), "缺失项应按 nebula.ini 补默认值：{table}");
    assert_eq!(v["DisabledD"], serde_json::json!(false), "{table}");

    for s in nebula::httpd::all() {
        s.close();
    }
    let _ = fs::remove_dir_all(&base);
}
