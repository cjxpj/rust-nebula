//! 库内函数的裸名赋值：可写初始化建立的库模块变量，但不会覆盖 `[JSON]` 模板常量。

use std::fs;

use nebula::{dic_run, init, NebulaDic};

#[test]
fn lib_function_writes_module_state_but_not_json_const() {
    let app = std::env::temp_dir().join(format!("nebula_libjson_{}", std::process::id()));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("pkg/StateLib")).unwrap();
    fs::write(
        app.join("pkg/StateLib/main.n"),
        "\n[JSON]模板\n名:原\n\n[f]初始化\n计数:0\n\n[公开函数]写状态\n计数:5\n模板:改后\n\n[公开函数]查看状态\n%计数%|%模板%\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&app.to_string_lossy());
    init();

    let imp = NebulaDic::from_text(
        "imp.n",
        "*:$引入 StateLib$\n\n[f]main\n$写状态$\n$查看状态$\n",
    );
    assert_eq!(dic_run(&imp, "main"), r#"5|{"名":"原"}"#);
    let _ = fs::remove_dir_all(&app);
}
