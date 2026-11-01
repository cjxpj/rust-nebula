  #[cfg(windows)]
use std::fs;
#[cfg(windows)]
use std::path::PathBuf;

/// 生成唯一临时目录。
#[cfg(windows)]
fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nebula_env_path_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// `$设置工作目录` 与文件路径应展开 `%变量%`，不得创建字面量目录。
#[cfg(windows)]
#[test]
fn expand_env_vars_in_paths() {
    nebula::init();
    let base = temp_dir("workdir");
    let var = format!("NEBULA_TEST_ENV_DIR_{}", std::process::id());
    std::env::set_var(&var, &base);
    let old = std::env::current_dir().unwrap();

    let src = format!("\n[f]main\n$设置工作目录 %{var}%/工作目录$\n$写文件 探针.txt 1$\n");
    let dic = nebula::NebulaDic::from_text("t.n", &src);
    nebula::dic_run(&dic, "main");

    let expanded = base.join("工作目录");
    assert!(
        expanded.join("探针.txt").is_file(),
        "相对文件应落在展开后的工作目录：{}",
        expanded.display()
    );
    let literal = old.join(format!("%{var}%"));
    assert!(
        !literal.exists(),
        "不应创建字面量环境变量目录：{}",
        literal.display()
    );

    std::env::set_current_dir(&old).unwrap();
    std::env::remove_var(&var);
    let _ = fs::remove_dir_all(&base);
}
