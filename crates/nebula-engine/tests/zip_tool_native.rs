//! `ZIP工具` 原生类与 `ZIP压缩` / `ZIP解压` 快捷函数（内置库 `ZIP工具.n`）的端到端测试。
//!
//! 覆盖：目录打包 / 全部解压、条目读取与列表、r 模式写入报错、x 模式「文件已存在」、
//! 非法模式报错，以及 x 模式新建后写文本再读回。

use std::fs;

use nebula_engine::runner::NebulaDic;

/// 执行一段词库源码的 `main` 触发词，返回输出。
fn run(src: &str) -> String {
    nebula_engine::init();
    let dic = NebulaDic::from_text("t.n", src);
    nebula_engine::dic_run(&dic, "main")
}

#[test]
fn zip_tool_native_and_shortcuts() {
    let base = std::env::temp_dir().join(format!("nebula-ziptool-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), "hello").unwrap();
    let zip = base.join("a.zip");
    let out = base.join("out");

    // 快捷函数：目录 → zip。
    assert_eq!(
        run(&format!("[f]main\n$ZIP压缩 {} {}$", src.display(), zip.display())).trim(),
        "true"
    );

    // 快捷函数：zip → 目录，内容应还原。
    assert_eq!(
        run(&format!("[f]main\n$ZIP解压 {} {}$", zip.display(), out.display())).trim(),
        "true"
    );
    assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "hello");

    // 原生类：读条目。
    assert_eq!(
        run(&format!(
            "[f]main\nz:$new ZIP工具 {} r$\n$z.读 a.txt$",
            zip.display()
        ))
        .trim(),
        "hello"
    );

    // 原生类：条目名列表。
    let names = run(&format!(
        "[f]main\nz:$new ZIP工具 {} r$\n$z.列表$",
        zip.display()
    ));
    assert!(names.contains("a.txt"), "{names}");

    // r 模式不可写入。
    let err = run(&format!(
        "[f]main\nz:$new ZIP工具 {} r$\n$z.写文本 x.txt X$",
        zip.display()
    ));
    assert!(err.contains("r 模式不可写入"), "{err}");

    // x 模式：目标已存在时报错。
    let err = run(&format!("[f]main\n$new ZIP工具 {} 新建$", zip.display()));
    assert!(err.contains("文件已存在"), "{err}");

    // 非法模式。
    let err = run(&format!("[f]main\n$new ZIP工具 {} zz$", zip.display()));
    assert!(err.contains("模式只能是"), "{err}");

    // x 模式新建 + 写文本 + 读回。
    let b = base.join("b.zip");
    let got = run(&format!(
        "[f]main\no:$new ZIP工具 {} 新建$\n$o.写文本 b.txt B$\n$o.读 b.txt$",
        b.display()
    ));
    assert_eq!(got.trim(), "B");

    let _ = fs::remove_dir_all(&base);
}
