use std::fs;

use nebula::runner::NebulaDic;

/// 执行一段词库源码的 main 触发词，返回输出。
fn run(src: &str) -> String {
    nebula::init();
    let dic = NebulaDic::from_text("t.n", src);
    nebula::dic_run(&dic, "main")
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

    assert_eq!(
        run(&format!(
            "[f]main\n$ZIP压缩 {} {}$",
            src.display(),
            zip.display()
        ))
        .trim(),
        "true"
    );

    assert_eq!(
        run(&format!(
            "[f]main\n$ZIP解压 {} {}$",
            zip.display(),
            out.display()
        ))
        .trim(),
        "true"
    );
    assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "hello");

    assert_eq!(
        run(&format!(
            "[f]main\nz:$打开压缩文件 {} r$\n$z.读 a.txt$",
            zip.display()
        ))
        .trim(),
        "hello"
    );

    let names = run(&format!(
        "[f]main\nz:$打开压缩文件 {} r$\n$z.列表$",
        zip.display()
    ));
    assert!(names.contains("a.txt"), "{names}");

    let err = run(&format!(
        "[f]main\nz:$打开压缩文件 {} r$\n$z.写文本 x.txt X$",
        zip.display()
    ));
    assert!(err.contains("r 模式不可写入"), "{err}");

    let err = run(&format!("[f]main\n_:$打开压缩文件 {} 新建$", zip.display()));
    assert!(err.contains("文件已存在"), "{err}");

    let err = run(&format!("[f]main\n_:$打开压缩文件 {} zz$", zip.display()));
    assert!(err.contains("模式只能是"), "{err}");

    let b = base.join("b.zip");
    let got = run(&format!(
        "[f]main\no:$打开压缩文件 {} 新建$\n$o.写文本 b.txt B$\n$o.读 b.txt$",
        b.display()
    ));
    assert_eq!(got.trim(), "B");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn open_zip_file_returns_tool_object() {
    let base = std::env::temp_dir().join(format!("nebula-openzip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), "hi").unwrap();
    let zip = base.join("a.zip");
    assert_eq!(
        run(&format!(
            "[f]main\n$ZIP压缩 {} {}$",
            src.display(),
            zip.display()
        ))
        .trim(),
        "true"
    );

    let got = run(&format!(
        "[f]main\nz:$打开压缩文件 {}$\n$z.读 a.txt$",
        zip.display()
    ));
    assert_eq!(got.trim(), "hi");

    let names = run(&format!(
        "[f]main\nz:$打开压缩文件 {}$\n$z.列表$",
        zip.display()
    ));
    assert!(names.contains("a.txt"), "{names}");

    let b = base.join("b.zip");
    let got = run(&format!(
        "[f]main\nz:$打开压缩文件 {} w$\n$z.写文本 b.txt B$\n$z.读 b.txt$",
        b.display()
    ));
    assert_eq!(got.trim(), "B");

    let err = run(&format!("[f]main\n_:new $ZIP工具 {} r$", zip.display()));
    assert!(err.contains("new 构造入口已移除"), "{err}");
    let _ = fs::remove_dir_all(&base);
}
