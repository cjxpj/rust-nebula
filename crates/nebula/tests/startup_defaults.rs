use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::startup;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_startup_{}_{}_{}",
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

/// 启动词库在 `$设置工作目录` 之后调用 `$初始化.加载默认文件$`：
/// 工作目录缺少 default 文件夹时从 `pkg/cjxpj/初始化/资源/默认` 释放；已存在时不覆盖。
#[test]
fn start_dic_loads_default_files_after_setting_work_dir() {
    let _g = serial();
    nebula::init();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let base = temp_dir("defaults");
    let app = base.join("NebulaData");
    std::fs::create_dir_all(&app).unwrap();
    let old_cwd = std::env::current_dir().unwrap();

    let start = base.join("start.n");
    std::fs::write(
        &start,
        format!(
            "初始化:$引入 初始化$\n_:$设置工作目录 {}$\n$初始化.加载默认文件$\n\n[f]main\n启动完成\n",
            app.display()
        ),
    )
    .unwrap();

    nebula::layout::set_program_dir(&repo.to_string_lossy());
    nebula::layout::set_app_dir(&app.to_string_lossy());
    let out = startup::run_start(&start).expect("启动词库执行失败");
    assert!(
        out.contains("默认文件：已加载"),
        "首次启动应释放默认文件：{out}"
    );

    for rel in [
        "private/system/router.n",
        "private/system/terminal.n",
        "private/system/config.yaml",
        "private/websocket/server.n",
        "public/index.wn",
        "public/404.wn",
        "public/api.n",
        "start.n",
    ] {
        assert!(app.join(rel).is_file(), "默认文件未落到工作目录：{rel}");
    }
    let font = app.join("private/ttf/font.ttf");
    let font_len = std::fs::metadata(&font).expect("默认字体未释放").len();
    assert!(font_len > 1024, "默认字体过小：{font_len}");
    assert!(
        std::fs::read_to_string(app.join("private/system/router.n"))
            .unwrap()
            .contains("404.wn"),
        "router.n 内容与默认模板不一致"
    );

    // 用户改过的文件在下次启动时保留：文件夹存在即跳过。
    let index = app.join("public/index.wn");
    std::fs::write(&index, "用户改动\n").unwrap();
    let out = startup::run_start(&start).expect("二次启动失败");
    assert!(
        out.contains("默认文件：已就绪"),
        "二次启动不应再释放：{out}"
    );
    assert_eq!(std::fs::read_to_string(&index).unwrap(), "用户改动\n");
    assert_eq!(
        std::fs::metadata(app.join("private/ttf/font.ttf"))
            .unwrap()
            .len(),
        font_len
    );

    let _ = std::env::set_current_dir(&old_cwd);
    let _ = std::fs::remove_dir_all(&base);
}

/// `pkg/cjxpj/初始化/资源/默认/start.n` 是 dev 运行时启动词的模板副本：改这里后必须同步，避免释放旧模板。
#[test]
fn default_start_template_matches_dev_runtime_start() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dev = std::fs::read_to_string(repo.join("dev/host-runtime/start.n"))
        .expect("缺少 dev/host-runtime/start.n");
    let template = std::fs::read_to_string(repo.join("pkg/cjxpj/初始化/资源/默认/start.n"))
        .expect("缺少默认 start.n 模板");
    assert_eq!(
        dev, template,
        "pkg/cjxpj/初始化/资源/默认/start.n 与 dev/host-runtime/start.n 不一致，请复制同步"
    );
}
