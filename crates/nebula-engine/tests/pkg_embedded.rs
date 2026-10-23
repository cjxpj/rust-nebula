//! 内置库不落盘：`$引入 <库名>$` **本地目录优先**，本地缺失时直接用插件登记的内嵌种子
//! （`pkg/<库名>/<相对路径>`，见 `imports::register_lib_packages` / `register_resource_dic`）。

use nebula_engine::imports;
use nebula_engine::{dic_run, init, NebulaDic};

#[test]
fn embedded_pkg_lib_loads_without_disk_and_local_wins() {
    init();
    let app = std::env::temp_dir().join(format!("nebula_pkg_embed_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(&app).unwrap();
    nebula_engine::layout::set_app_dir(&app.to_string_lossy());

    // 内嵌库种子：入口 + 库内子库 + 资源模板（均取自内存）。
    imports::register_resource_dic(
        "pkg/MyLib/main.n",
        "$引入 子库$\n\n[f]初始化\n忽:1\n\n[公开函数=0]模板\n$读文件 %库目录%/res/tpl.txt$\n",
    );
    imports::register_resource_dic("pkg/MyLib/子库/main.n", "\n[公开函数=0]子\n子库\n");
    imports::register_resource_dic("pkg/MyLib/res/tpl.txt", "模板内容");

    let d = NebulaDic::from_text("user.n", "$引入 MyLib$\n\n[f]main\n$子$|$模板$\n");
    assert_eq!(dic_run(&d, "main"), "子库|模板内容");
    assert!(
        !app.join("pkg").join("MyLib").exists(),
        "内置库不应写入本地目录"
    );

    // 本地目录优先：磁盘上出现同名库入口后，用磁盘内容。
    let dir = app.join("pkg").join("MyLib");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.n"), "\n[公开函数=0]模板\n本地\n").unwrap();
    let d = NebulaDic::from_text("user2.n", "$引入 MyLib$\n\n[f]main\n$模板$\n");
    assert_eq!(dic_run(&d, "main"), "本地");

    let _ = std::fs::remove_dir_all(&app);
}
