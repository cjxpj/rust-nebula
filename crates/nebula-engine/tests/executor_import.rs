use std::fs;
use std::path::PathBuf;

use nebula_engine::{dic_run, init, NebulaDic};

/// 生成唯一临时目录，避免与其它测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nebula_engine_test_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let _ = fs::create_dir_all(&d);
    d
}

#[test]
fn executor_imports_library() {
    let dir = temp_dir("execimport");
    nebula_engine::layout::set_app_dir(&dir.to_string_lossy());
    nebula_engine::layout::set_program_dir(&dir.to_string_lossy());
    init();

    let lib = nebula_engine::layout::pkg_root().join("工具库");
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[公开函数]打招呼(参数1)\n你好，%参数1%\n",
    )
    .unwrap();

    fs::create_dir_all(dir.join("private")).unwrap();
    fs::write(
        dir.join("private").join("子词库.n"),
        "\n[f]main\n%名字%:$打招呼 世界$\n",
    )
    .unwrap();

    let src = "\n[f]main\ns:$创建执行$\n$s.引入 工具库$\n$s.设置变量 名字 张三$\nr:$s.执行文件 private/子词库.n main$\n$r.结果$\n";
    let d = NebulaDic::from_text("private/入口.n", src);
    assert_eq!(dic_run(&d, "main"), "张三:你好，世界");

    let _ = fs::remove_dir_all(&dir);
}
