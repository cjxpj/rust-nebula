use std::path::PathBuf;

use nebula::{dic_run, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_data_dir_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `$系统变量 数据目录 Nebula$` 只改数据根，不切换进程 cwd：
/// 相对路径从 Nebula 下解析，启动目录本身不落文件。
#[test]
fn data_dir_system_var_sets_app_root_without_chdir() {
    nebula::init();
    let base = temp_dir("var");
    let old_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&base).unwrap();

    let src = "\n[f]main\n$系统变量 数据目录 Nebula$\n$写文件 private/数据目录探测.txt 1$\n";
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main");

    assert!(
        base.join("Nebula/private/数据目录探测.txt").is_file(),
        "相对路径应落在 <数据目录>/private"
    );
    assert!(
        !base.join("private/数据目录探测.txt").exists(),
        "启动目录本身不应出现 private 文件"
    );
    assert_eq!(
        std::env::current_dir().unwrap().canonicalize().unwrap(),
        base.canonicalize().unwrap(),
        "数据目录系统变量不应切换进程 cwd"
    );

    // 未显式设置时，读 `$系统变量 数据目录$` 返回默认数据根（进程工作目录）。
    nebula::value::set_system_var("数据目录", nebula::Value::Str(String::new()));
    let d2 = NebulaDic::from_text(
        "t2.n",
        "\n[f]main\n根:$系统变量 数据目录$\n$写文件 默认探测.txt %根%$\n",
    );
    dic_run(&d2, "main");
    assert_eq!(
        std::fs::read_to_string(base.join("默认探测.txt")).unwrap(),
        nebula::layout::app_dir(),
        "未设置时应读到默认数据根"
    );

    nebula::value::set_system_var("数据目录", nebula::Value::Str(String::new()));
    let _ = std::env::set_current_dir(&old_cwd);
    let _ = std::fs::remove_dir_all(&base);
}
