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

    imports::register_resource_dic(
        "pkg/MyLib/main.n",
        "\n[公开函数]模板\n来自种子\n",
    );
    let d = NebulaDic::from_text("user.n", "$引入 MyLib$\n\n[f]main\n$模板$\n");
    assert_eq!(dic_run(&d, "main"), "$模板$", "未落盘的种子不应被读取");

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
