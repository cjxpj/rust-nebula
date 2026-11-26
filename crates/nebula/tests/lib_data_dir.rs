//! 库内相对路径按数据目录解析，不落 `<库>/_data/<文件名>`。
//!
//! `_data` 是「单个词库即插件」的私有数据目录；库是随启动器分发的整包资源，
//! 升级时整库覆盖（清单外文件会被清掉），同一库的多个文件也各看各的
//! `_data/<文件名>`，互相读不到对方存的账号数据。

use std::fs;
use std::path::PathBuf;

use nebula::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nebula_libdata_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let _ = fs::create_dir_all(&d);
    d
}

#[test]
fn library_relative_paths_stay_in_data_dir() {
    let dir = temp_dir("rel");
    fs::create_dir_all(dir.join("pkg/探针库")).unwrap();
    fs::create_dir_all(dir.join("private/数据")).unwrap();
    fs::write(dir.join("private/数据/甲.txt"), "甲").unwrap();

    nebula::layout::set_app_dir(&dir.to_string_lossy());
    nebula::layout::set_program_dir(&dir.to_string_lossy());
    init();

    fs::write(
        dir.join("pkg/探针库/main.n"),
        "[f]main\n列:$文件列表 private/数据$\n读:$读文件 private/数据/甲.txt$\n$写文件 private/数据/乙.txt 乙$\n%列%|%读%\n",
    )
    .unwrap();

    let d = NebulaDic::from_file(dir.join("pkg/探针库/main.n").to_string_lossy().as_ref()).unwrap();
    let out = dic_run(&d, "main");

    assert!(
        out.contains("甲.txt") && out.contains("|甲"),
        "库内相对路径应看到数据目录：{out}"
    );
    assert!(
        dir.join("private/数据/乙.txt").is_file(),
        "库内 $写文件 应落在数据目录"
    );
    assert!(
        !dir.join("pkg/探针库/_data").exists(),
        "库内相对路径不应生成 <库>/_data/<文件名>"
    );

    let _ = fs::remove_dir_all(&dir);
}
