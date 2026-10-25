//! 内置库改为**启动时落盘**到 `<程序目录>/pkg`（库加载器 `assets::sync`），
//! 运行期 `pkg/` **只读磁盘**，不再回退内存种子。
//!
//! 这里验证引擎侧的读链路：注册的内嵌种子不再直接命中；磁盘上的库正常引入。

use nebula_engine::imports;
use nebula_engine::{dic_run, init, NebulaDic};

#[test]
fn embedded_seed_is_not_read_at_runtime() {
    init();
    let app = std::env::temp_dir().join(format!("nebula_pkg_embed_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(&app).unwrap();
    nebula_engine::layout::set_app_dir(&app.to_string_lossy());
    nebula_engine::layout::set_program_dir(&app.to_string_lossy());

    // 只登记种子、不落盘：运行期不应命中。
    imports::register_resource_dic(
        "pkg/MyLib/main.n",
        "\n[公开函数]模板\n来自种子\n",
    );
    let d = NebulaDic::from_text("user.n", "$引入 MyLib$\n\n[f]main\n$模板$\n");
    assert_eq!(dic_run(&d, "main"), "$模板$", "未落盘的种子不应被读取");

    // 落盘后（等价库加载器启动时释放）正常引入，子库同样来自磁盘。
    let dir = nebula_engine::layout::pkg_root().join("MyLib");
    std::fs::create_dir_all(dir.join("子库")).unwrap();
    std::fs::write(
        dir.join("main.n"),
        "$引入 子库$\n\n[公开函数]模板\n本地\n",
    )
    .unwrap();
    std::fs::write(dir.join("子库").join("main.n"), "\n[公开函数]子\n子库\n").unwrap();
    let d = NebulaDic::from_text("user2.n", "$引入 MyLib$\n\n[f]main\n$子$|$模板$\n");
    assert_eq!(dic_run(&d, "main"), "子库|本地");

    let _ = std::fs::remove_dir_all(&app);
}
