use std::sync::Mutex;

use nebula::security::sandbox::Sandbox;
use nebula::base::paths as layout;
use nebula::security::sandbox;
use nebula::{dic_run, init, NebulaDic};

/// 沙箱 / 数据目录都是进程级状态，测试内部串行，避免互相污染。
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn sandbox_blocks_denied_file_path() {
    let _guard = lock();
    init();

    let base = std::env::current_dir()
        .unwrap()
        .join("__nebula_sandbox_denied__");
    let target = base.join("secret.txt");
    let target_arg = target.to_string_lossy().replace('\\', "/");

    let mut sb = Sandbox::new();
    sb.enable();
    sb.deny_paths = vec![base.to_string_lossy().to_string()];
    sandbox::set_sandbox(sb);

    let src = format!("\n[f]main\n$读文件 {}$\n", target_arg);
    let d = NebulaDic::from_text("t.n", &src);
    let out = dic_run(&d, "main");

    sandbox::set_sandbox(Sandbox::new());

    assert!(
        out.contains("沙箱模式禁止访问路径"),
        "沙箱未拦截被禁路径，输出={out:?}"
    );
}

/// 数据目录与进程 cwd 分离时（启动器 cwd 是程序目录，start.n 常把数据目录设为
/// `<程序目录>/Nebula`），相对路径必须按数据目录解析：执行器继承沙箱只放行数据目录，
/// 若按 cwd 解析，`public/...` 会被误判成越界（面板读文件即此场景）。
#[test]
fn relative_path_is_resolved_against_app_dir() {
    let _guard = lock();
    init();

    let base = std::env::temp_dir().join(format!(
        "nebula_sandbox_rel_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let app = base.join("Nebula");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(app.join("public/Music")).unwrap();
    std::fs::write(app.join("public/Music/simple.html"), "hello").unwrap();

    let old_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&base).unwrap();
    // 与 Engine 一致：全局放行启动目录，数据目录在其下。
    let mut sb = Sandbox::new();
    sb.enable();
    sb.allow_paths.push(base.to_string_lossy().to_string());
    sandbox::set_sandbox(sb);
    layout::set_app_dir_force(&app.to_string_lossy());

    // sandbox 标记的词库走执行器继承策略（只放行数据目录 / pkg），复现面板读文件。
    let mut d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n$读文件 public/Music/simple.html$\n",
    );
    std::sync::Arc::get_mut(&mut d.data)
        .expect("词库数据未被共享")
        .sandbox = true;
    let out = dic_run(&d, "main");

    sandbox::set_sandbox(Sandbox::new());
    let _ = std::env::set_current_dir(&old_cwd);
    let _ = std::fs::remove_dir_all(&base);

    assert_eq!(out.trim(), "hello", "相对路径应按数据目录解析：{out:?}");
}
