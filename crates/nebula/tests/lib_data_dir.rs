//! 文件读写函数的相对路径一律按数据目录解析；只有 `@/` 前缀落到当前执行词库目录。
//!
//! 之前相对路径会落进 `<词库根>/_data/<词库名>/`（`_data` 是「单个词库即插件」的
//! 私有数据目录），导致读写跟着当前执行词库走。

use std::fs;
use std::path::PathBuf;

use nebula::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nebula_filebase_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let _ = fs::create_dir_all(&d);
    d
}

#[test]
fn relative_paths_stay_in_data_dir() {
    let dir = temp_dir("rel");
    fs::create_dir_all(dir.join("pkg/探针库")).unwrap();
    fs::create_dir_all(dir.join("private/数据")).unwrap();
    fs::create_dir_all(dir.join("private/普通")).unwrap();
    fs::write(dir.join("private/数据/甲.txt"), "甲").unwrap();

    nebula::base::paths::set_app_dir(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();

    // 库内：相对路径落数据目录，`@/` 落库根。
    fs::write(
        dir.join("pkg/探针库/子.n"),
        "[公开函数]取值\n子\n",
    )
    .unwrap();
    fs::write(
        dir.join("pkg/探针库/main.n"),
        "[f]main\n列:$文件列表 private/数据$\n读:$读文件 private/数据/甲.txt$\n\
         $写文件 private/数据/乙.txt 乙$\n$写文件 顶层.txt 顶层$\n$读写 丙.json k v$\n\
         $写文件 @/自身.txt 自身$\n$写文件 @/../平级.txt 平级$\n\
         执:$执行词库函数 @/子.n 取值$\n%列%|%读%|%执%\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(dir.join("pkg/探针库/main.n").to_string_lossy().as_ref()).unwrap();
    let out = dic_run(&d, "main");

    assert!(
        out.contains("甲.txt") && out.contains("|甲|子"),
        "库内相对路径应看到数据目录、`@/` 加载子词库：{out}"
    );
    assert!(
        dir.join("private/数据/乙.txt").is_file(),
        "库内 $写文件 应落在数据目录"
    );
    assert!(dir.join("顶层.txt").is_file(), "裸相对路径应落在数据目录");
    assert!(dir.join("丙.json").is_file(), "$读写 应落在数据目录");
    assert!(
        dir.join("pkg/探针库/自身.txt").is_file(),
        "`@/` 前缀才落到当前执行词库目录"
    );
    assert!(
        dir.join("pkg/平级.txt").is_file(),
        "`@/..` 应能解析到 pkg 根"
    );
    assert!(
        !dir.join("pkg/探针库/_data").exists(),
        "库内相对路径不应生成 <库>/_data/<文件名>"
    );

    // 非库词库：相对路径同样落数据目录，`@/` 落当前 .n 所在目录。
    fs::write(
        dir.join("private/普通/main.n"),
        "[f]main\n$写文件 普通.txt 1$\n$写文件 @/本地.txt 2$\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(dir.join("private/普通/main.n").to_string_lossy().as_ref()).unwrap();
    dic_run(&d, "main");

    assert!(dir.join("普通.txt").is_file(), "相对路径应落在数据目录");
    assert!(
        dir.join("private/普通/本地.txt").is_file(),
        "`@/` 前缀才落到当前词库目录"
    );
    assert!(
        !dir.join("private/普通/_data").exists(),
        "相对路径不应生成 <词库根>/_data/<词库名>"
    );

    let _ = fs::remove_dir_all(&dir);
}
