use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula_engine::{dic_run, init, NebulaDic};

/// 生成唯一临时目录，避免与其它测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "nebula_engine_test_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = fs::create_dir_all(&d);
    d
}

/// 路径比较（Windows 大小写不敏感；统一成 / 分隔）。
fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let (a, b) = (norm(a), norm(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// 执行 $设置工作目录 <目录>$（内置函数：切 cwd + 冻结数据目录）。
fn set_working_dir(dir: &PathBuf) {
    let src = format!(
        "\n[f]main\n$设置工作目录 {}$\n",
        dir.to_string_lossy().replace('\\', "/")
    );
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main");
}

#[test]
fn set_working_dir_freezes_data_dir() {
    init();
    let base = temp_dir("appdirfreeze");
    let data = base.join("data");
    let program = base.join("program");
    let lib = program.join("pkg").join("MyLib");
    fs::create_dir_all(&lib).unwrap();
    fs::write(lib.join("main.n"), "\n[公开函数]问好\n来自 程序目录\n").unwrap();
    nebula_engine::layout::set_program_dir(&program.to_string_lossy());
    assert!(
        same_path(
            &nebula_engine::layout::pkg_root().to_string_lossy(),
            &program.join("pkg").to_string_lossy()
        ),
        "全局 pkg 根应位于程序目录下"
    );

    let before = nebula_engine::layout::app_dir();
    assert!(!before.is_empty());

    set_working_dir(&data);
    assert!(
        same_path(&nebula_engine::layout::app_dir(), &data.to_string_lossy()),
        "设置工作目录后数据目录应冻结为该绝对路径：{}",
        nebula_engine::layout::app_dir()
    );

    let other = base.join("other");
    fs::create_dir_all(&other).unwrap();
    set_working_dir(&other);
    assert!(
        same_path(&nebula_engine::layout::app_dir(), &other.to_string_lossy()),
        "显式 $设置工作目录 应让数据目录跟随新的工作目录：{}",
        nebula_engine::layout::app_dir()
    );
    let private_file = other.join("private").join("迁移探测.txt");
    let src = format!(
        "\n[f]main\n$设置工作目录 {}$\n$写文件 private/迁移探测.txt 1$\n",
        other.to_string_lossy().replace('\\', "/")
    );
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main");
    assert!(
        private_file.is_file(),
        "private 文件应落在新的工作目录下：{}",
        private_file.display()
    );
    let d = NebulaDic::from_text("private/x.n", "$引入 MyLib$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 程序目录",
        "全局库应始终以程序目录下的 pkg/ 为基准，不随数据目录 / 工作目录漂移"
    );

    nebula_engine::layout::set_app_dir(&data.to_string_lossy());
    assert!(
        same_path(&nebula_engine::layout::app_dir(), &other.to_string_lossy()),
        "set_app_dir 只允许生效一次：{}",
        nebula_engine::layout::app_dir()
    );

    let _ = fs::remove_dir_all(&base);
}
