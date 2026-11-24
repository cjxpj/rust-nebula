//! 库升级时的「彻底覆盖」：`prune_subset` 必须清掉内嵌清单里没有的文件与空目录，
//! 同时不能误伤 `pkg/` 下用户自建的库。

use std::fs;
use std::path::PathBuf;

use nebula_launcher::bundle::{self, Entry};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula-prune-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn entry(name: &str, text: &str) -> Entry {
    Entry {
        name: name.to_string(),
        data: text.as_bytes().to_vec(),
        raw_len: text.len(),
    }
}

#[test]
fn prune_drops_stale_files_and_empty_dirs() {
    let root = temp_dir("stale");
    fs::create_dir_all(root.join("pkg/demo/旧子包")).unwrap();
    fs::create_dir_all(root.join("pkg/自建库")).unwrap();
    fs::write(root.join("pkg/demo/nebula.ini"), "版本 = 1.0.1\n").unwrap();
    fs::write(root.join("pkg/demo/main.n"), "旧").unwrap();
    fs::write(root.join("pkg/demo/旧子包/main.n"), "仅旧版有").unwrap();
    fs::write(root.join("pkg/自建库/main.n"), "用户自己写的").unwrap();

    let entries = vec![
        entry("pkg/demo/nebula.ini", "版本 = 1.0.1\n"),
        entry("pkg/demo/main.n", "新"),
    ];
    let report = bundle::prune_subset(&entries, &root, "pkg/demo").unwrap();

    assert_eq!(report.removed, 1, "删不掉的：{:?}", report.failed);
    assert!(!root.join("pkg/demo/旧子包").exists(), "空目录应被回收");
    assert!(root.join("pkg/demo/main.n").exists(), "同名文件留给释放步骤覆盖");
    assert!(
        root.join("pkg/自建库/main.n").exists(),
        "不在内嵌清单里的库不该被动"
    );

    // 真升级：prune + extract 之后目录内容与内嵌清单一致。
    bundle::ensure_extracted_subset(&entries, &root, "pkg/demo").unwrap();
    assert_eq!(fs::read_to_string(root.join("pkg/demo/main.n")).unwrap(), "新");
    let mut left: Vec<String> = fs::read_dir(root.join("pkg/demo"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["main.n", "nebula.ini"]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prune_keeps_files_listed_in_manifest() {
    let root = temp_dir("keep");
    fs::create_dir_all(root.join("pkg/demo/文档")).unwrap();
    fs::write(root.join("pkg/demo/文档/保留.md"), "留着").unwrap();
    fs::write(root.join("pkg/demo/文档/新增.md"), "本地新加的").unwrap();

    let entries = vec![entry("pkg/demo/文档/保留.md", "留着")];
    let report = bundle::prune_subset(&entries, &root, "pkg/demo").unwrap();

    assert_eq!(report.removed, 1);
    assert!(root.join("pkg/demo/文档/保留.md").exists());
    assert!(!root.join("pkg/demo/文档/新增.md").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prune_missing_subtree_is_noop() {
    let root = temp_dir("missing");
    let report = bundle::prune_subset(&[], &root, "pkg/不存在").unwrap();
    assert_eq!(report.removed, 0);
    assert!(report.failed.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prune_rejects_prefix_escaping_root() {
    let root = temp_dir("escape");
    assert!(bundle::prune_subset(&[], &root, "../外面").is_err());
    assert!(bundle::prune_subset(&[], &root, "pkg").is_ok(), "顶层前缀合法");
    let _ = fs::remove_dir_all(&root);
}
