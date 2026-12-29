use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nebula::{dic_run, init, NebulaDic};
use nebula::runtime::dict::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn setup(tag: &str) -> PathBuf {
    let app = std::env::temp_dir().join(format!(
        "nebula_lib_gate_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("pkg")).unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&app.to_string_lossy());
    init();
    nebula::runtime::state::broadcast::clear();
    nebula::runtime::dict::runner::clear_lib_init_done();
    app
}

fn write_lib(base: &Path, name: &str, main: &str) {
    let dir = base.join("pkg").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.n"), main).unwrap();
}

fn wait_file(path: &Path, timeout: Duration) {
    let start = Instant::now();
    while !path.is_file() {
        assert!(start.elapsed() < timeout, "等待文件超时：{}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 运行期 $引入 正在被其他线程初始化的库时必须等待其就绪，不能提前返回半成品。
#[test]
fn runtime_import_waits_for_concurrent_library_init() {
    let _g = serial();
    let app = setup("wait_ready");
    write_lib(
        &app,
        "SlowReady",
        "\n[f]初始化\n$追加写文件 %库目录%/b.log s$\n$延迟 400$\n值:就绪B\n$追加写文件 %库目录%/b.log d$\n\n[公开函数]取值\n%值%\n",
    );

    let dir = app.join("pkg").join("SlowReady");
    let log_path = dir.join("b.log");
    let start_path = dir.join("b.log");
    let t = std::thread::spawn(|| startup::import_library_runtime("SlowReady"));
    wait_file(&start_path, Duration::from_secs(5));
    let before = Instant::now();

    startup::import_library_runtime("SlowReady").expect("并发引入慢库失败");
    let elapsed = before.elapsed();
    t.join().expect("初始化线程异常").expect("慢库初始化失败");
    assert!(
        elapsed >= Duration::from_millis(250),
        "引入应等待初始化完成，实际耗时 {:?}",
        elapsed
    );
    assert_eq!(
        fs::read_to_string(&log_path).unwrap_or_default(),
        "sd",
        "慢库初始化应完整执行且只执行一次"
    );
    let _ = fs::remove_dir_all(&app);
}

/// 库入口自身初始化前必须先把头部引入的依赖库初始化完。
#[test]
fn library_init_runs_dependencies_first() {
    let _g = serial();
    let app = setup("dep_first");
    write_lib(
        &app,
        "DepBase",
        "\n[f]初始化\n值:来自依赖\n\n[公开函数]取基\n%值%\n",
    );
    write_lib(
        &app,
        "DepMain",
        "*:$引入 DepBase$\n\n[f]初始化\n初始:$取基$\n\n[公开函数]取结果\n%初始%\n",
    );

    startup::import_library_runtime("DepMain").expect("依赖库导入失败");
    let call = NebulaDic::from_text(
        "call.n",
        "*:$引入 DepMain$\n\n[f]main\n$取结果$\n",
    );
    let out = dic_run(&call, "main");
    assert_eq!(out.trim(), "来自依赖", "依赖库初始化应先于本库初始化：{out}");
    let _ = fs::remove_dir_all(&app);
}

/// 两个库并发初始化并互相运行期 $引入 时应报循环依赖，不能死锁。
#[test]
fn concurrent_circular_import_reports_cycle() {
    let _g = serial();
    let app = setup("cycle");
    write_lib(
        &app,
        "CycA",
        "\n[f]初始化\n$追加写文件 %库目录%/started 1$\n$延迟 150$\n$引入 CycB$\n",
    );
    write_lib(
        &app,
        "CycB",
        "\n[f]初始化\n$追加写文件 %库目录%/started 1$\n$延迟 150$\n$引入 CycA$\n",
    );

    let started_a = app.join("pkg").join("CycA").join("started");
    let started_b = app.join("pkg").join("CycB").join("started");
    let (tx, rx) = mpsc::channel();
    let txa = tx.clone();
    let ta = std::thread::spawn(move || {
        let _ = txa.send(startup::import_library_runtime("CycA").map_err(|e| e.message));
    });
    let tb = std::thread::spawn(move || {
        let _ = tx.send(startup::import_library_runtime("CycB").map_err(|e| e.message));
    });
    wait_file(&started_a, Duration::from_secs(5));
    wait_file(&started_b, Duration::from_secs(5));

    let r1 = rx.recv_timeout(Duration::from_secs(8)).expect("CycA 初始化超时（疑似死锁）");
    let r2 = rx.recv_timeout(Duration::from_secs(8)).expect("CycB 初始化超时（疑似死锁）");
    ta.join().unwrap();
    tb.join().unwrap();
    for (name, r) in [("CycA", r1), ("CycB", r2)] {
        let err = r.expect_err(&format!("{} 应报循环依赖", name));
        assert!(err.contains("循环依赖"), "{} 错误信息应说明循环依赖：{}", name, err);
    }
    let _ = fs::remove_dir_all(&app);
}
