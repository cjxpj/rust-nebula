use std::fs;

use nebula::{dic_run, init, NebulaDic};

/// 执行一段词库源码的 main 触发词，返回输出。
fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("file_hash.n", src);
    dic_run(&dic, "main")
}

/// 文件摘要：SHA-256 / SHA-512 与标准向量一致，且能读回刚写入的字节。
#[test]
fn file_hashes_match_known_vectors() {
    let path = std::env::temp_dir().join(format!("nebula-file-hash-{}.txt", std::process::id()));
    fs::write(&path, b"abc").unwrap();
    let file = path.display().to_string();

    let out = run(&format!(
        "[f]main\n甲:$读文件SHA256 {file}$\n乙:$读文件SHA512 {file}$\n%甲%|%乙%\n"
    ));
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 2, "{out}");
    assert_eq!(
        parts[0], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "读文件SHA256"
    );
    assert_eq!(
        parts[1], "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        "读文件SHA512"
    );

    let _ = fs::remove_file(&path);
}

/// 文件不存在时摘要函数报错，可被 try 捕获。
#[test]
fn file_hash_reports_missing_file() {
    let out = run(r#"[f]main
try=错:
    $读文件SHA256 不存在的文件-9f3a.txt$
结束
%错.信息%
"#);
    assert!(!out.trim().is_empty(), "{out}");
}
