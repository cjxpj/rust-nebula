//! `$终端_监听执行$` 传函数指针：常驻终端每输出一行，按 1 个参数回调目标函数。

#[cfg(windows)]
#[test]
fn listens_terminal_lines_with_function_pointer() {
    nebula::init();
    let base = std::env::temp_dir().join(format!(
        "nebula_terminal_listen_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&base).unwrap();
    nebula::layout::set_app_dir(&base.to_string_lossy());

    let out = base.join("out.txt");
    let listener = base.join("listen.n");
    let main = base.join("main.n");
    let text_path = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
    std::fs::write(
        &listener,
        "\n[函数]终端更新 参数1\n$写文件 out.txt %参数1%$\n",
    )
    .unwrap();
    std::fs::write(
        &main,
        format!(
            "\n[f]main\n命:$创建终端 cmd /c echo hello$\n指:$指针 {} 终端更新$\n$终端_监听执行 %命% %指%$\n$延迟 1500$\n",
            text_path(&listener)
        ),
    )
    .unwrap();

    nebula::startup::run_start(&main).expect("启动脚本执行失败");
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&base);
    assert!(text.contains("hello"), "终端回调未收到输出：{text:?}");
}
