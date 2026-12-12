use std::path::PathBuf;

use nebula::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_class_split_{}_{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn class_methods_merge_across_package_files() {
    let base = temp_dir("merge");
    std::fs::create_dir_all(base.join("data")).unwrap();
    nebula::layout::set_app_dir(&base.join("data").to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());
    init();
    let lib = base.join("pkg").join("演示库");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 演示库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[函数:甲]new\n.x:1\n\n[函数:甲]a\nA\n",
    )
    .unwrap();
    std::fs::write(lib.join("乙.n"), "\n[函数:甲]b\nB\n").unwrap();
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 演示库$\n\n[f]main\n对:new $甲$\n$对.a$|$对.b$\n",
    );
    assert_eq!(dic_run(&d, "main"), "A|B");
}
