//! 文件对象：`$打开文件$` 返回的句柄在同一游标上读写、定位、按行读取与关闭。

use nebula::{dic_run, NebulaDic};

fn source(path: &str) -> String {
    format!(
        r#"
[f]main
文件:$打开文件 {path} 写$
w1:$文件.写 甲$
w2:$文件.写行 乙$
w3:$文件.追加 丙$
c1:$文件.关闭$
文件2:$打开文件 {path} 读写$
$文件2.读$
$文件2.定位 0$
$文件2.读行$
$文件2.读行集$
$文件2.已关闭$
$文件2.关闭$
$文件.已关闭$
"#
    )
}

#[test]
fn file_object_keeps_cursor_and_round_trips() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula-file-object-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.txt");
    let raw = path.to_string_lossy().replace('\\', "/");

    let d = NebulaDic::from_text("file_object.n", &source(&raw));
    let out = dic_run(&d, "main");

    assert_eq!(
        out, "甲乙\n丙0甲乙[\"丙\"]falsetruetrue",
        "文件对象输出不对：{out:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "甲乙\n丙");

    let _ = std::fs::remove_dir_all(&dir);
}
