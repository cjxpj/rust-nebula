use std::fs;

use nebula::runtime::dict::runner::NebulaDic;

/// 执行一段词库源码的 main 触发词，返回输出。
fn run(src: &str) -> String {
    nebula::init();
    let dic = NebulaDic::from_text("t.n", src);
    nebula::dic_run(&dic, "main")
}

/// ZIP 上限加固后，DSL 的正常解压路径保持不变。
#[test]
fn zip_dsl_extracts_entry_and_archive() {
    let base = std::env::temp_dir().join(format!("nebula-zip-limits-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), "hello").unwrap();
    fs::write(src.join("b.txt"), "world").unwrap();
    let zip = base.join("a.zip");
    let out_entry = base.join("out_entry");
    let out_all = base.join("out_all");

    assert_eq!(
        run(&format!(
            "[f]main\n$ZIP压缩 {} {}$",
            src.display(),
            zip.display()
        ))
        .trim(),
        "true"
    );

    // 单条目解压：目标目录下只出现被点名的条目。
    let got = run(&format!(
        "[f]main\nz:$打开压缩文件 {} r$\n$z.解压 a.txt {}$",
        zip.display(),
        out_entry.display()
    ));
    assert_eq!(got.trim(), "", "{got}");
    assert_eq!(
        fs::read_to_string(out_entry.join("a.txt")).unwrap(),
        "hello"
    );
    assert!(!out_entry.join("b.txt").exists());

    // 全部解压：原有 ZIP解压 快捷函数行为不变。
    assert_eq!(
        run(&format!(
            "[f]main\n$ZIP解压 {} {}$",
            zip.display(),
            out_all.display()
        ))
        .trim(),
        "true"
    );
    assert_eq!(fs::read_to_string(out_all.join("a.txt")).unwrap(), "hello");
    assert_eq!(fs::read_to_string(out_all.join("b.txt")).unwrap(), "world");

    let _ = fs::remove_dir_all(&base);
}
