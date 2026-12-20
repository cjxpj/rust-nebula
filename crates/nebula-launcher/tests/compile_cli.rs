//! `nebula compile` 两种编译模式的端到端用例。

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "nebula-compile-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_app(app: &PathBuf) {
    fs::create_dir_all(app.join("start")).unwrap();
    fs::create_dir_all(app.join("pkg/演示库/资源")).unwrap();
    fs::create_dir_all(app.join("pkg/初始化/资源/默认/public")).unwrap();
    fs::write(
        app.join("pkg/演示库/nebula.ini"),
        "名称 = 演示库\n版本 = 1.0.0\n",
    )
    .unwrap();
    fs::write(
        app.join("pkg/演示库/main.n"),
        "\n[公开函数]问候 名字\n你好，%名字%！\n\n[公开函数]读资源\n$读文件 @/资源/说明.txt$\n",
    )
    .unwrap();
    fs::write(app.join("pkg/演示库/资源/说明.txt"), "lib-res").unwrap();
    fs::write(
        app.join("start/main.n"),
        "*:$引入 演示库$\n\n[f]main\na:$问候 世界$\n%a%\nr:$读资源$\n%r%\n",
    )
    .unwrap();
    fs::write(app.join("pkg/初始化/资源/默认/public/readme.txt"), "ok").unwrap();
}

fn run_compile(app: &PathBuf, out: &PathBuf, mode: &str) {
    let launcher = env!("CARGO_BIN_EXE_nebula-launcher");
    let output = Command::new(launcher)
        .args([
            "compile",
            app.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--mode",
            mode,
        ])
        .output()
        .expect("spawn compile");
    assert!(
        output.status.success(),
        "编译失败（{mode}）：stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn run_app(exe: &PathBuf, runpath: &PathBuf) -> String {
    let output = Command::new(exe)
        .args(["--runpath", runpath.to_str().unwrap()])
        .output()
        .expect("spawn compiled app");
    assert!(
        output.status.success(),
        "运行失败：stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn compile_bytecode_and_interpreter_modes() {
    let base = temp_dir("modes");
    let app = base.join("app");
    write_app(&app);

    // 字节码模式：预编译产物直接运行，资源释放到运行目录，@/ 资源根可用。
    let bc_out = base.join("app-bc.exe");
    run_compile(&app, &bc_out, "bytecode");
    let bc_run = base.join("run-bc");
    let stdout = run_app(&bc_out, &bc_run);
    assert!(stdout.contains("你好，世界！"), "stdout={stdout}");
    assert!(stdout.contains("lib-res"), "stdout={stdout}");
    assert!(bc_run.join("pkg/演示库/资源/说明.txt").is_file());

    // 解释器模式：启动器 + pkg/start 内嵌，首次启动释放到运行目录后执行。
    let interp_out = base.join("app-interp.exe");
    run_compile(&app, &interp_out, "interpreter");
    let interp_run = base.join("run-interp");
    let stdout = run_app(&interp_out, &interp_run);
    assert!(stdout.contains("你好，世界！"), "stdout={stdout}");
    assert!(stdout.contains("lib-res"), "stdout={stdout}");
    assert!(interp_run.join("start/main.n").is_file());
    assert!(interp_run.join("pkg/演示库/main.n").is_file());

    let _ = fs::remove_dir_all(&base);
}
