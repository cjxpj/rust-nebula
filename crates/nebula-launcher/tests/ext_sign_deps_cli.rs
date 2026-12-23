//! `nebula-cli ext-sign --include` / `ext-verify`：v2 依赖签名与验签。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nebula::security::extsign::{KeyPair, SIG_FORMAT, SIG_FORMAT_V2};

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nebula-ext-deps-cli-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn sig_json(ext: &Path) -> serde_json::Value {
    let text = fs::read_to_string(nebula::security::extsign::signature_path(ext)).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_nebula-launcher"))
        .args(args)
        .output()
        .expect("运行 nebula-cli")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn include_writes_v2_and_verifies() {
    let root = temp_dir("cli-v2");
    let lib_dir = root.join("alice").join("demo");
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    let ext = ext_dir.join("demo.dll");
    fs::write(&ext, b"MZ-demo-extension").unwrap();
    fs::write(ext_dir.join("dep.dll"), b"dep-bytes").unwrap();
    fs::write(ext_dir.join("v1.dll"), b"v1-extension").unwrap();

    let k = KeyPair::from_seed("alice", &[7u8; 32]).unwrap();
    let key_path = root.join("alice.key.json");
    let key_json = serde_json::json!({
        "version": 1,
        "publisher": "alice",
        "key_id": k.key_id.clone(),
        "public_key": k.public_base64(),
        // 32 字节 0x07 的 base64，与 KeyPair::from_seed 一致。
        "private_key": "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
    });
    fs::write(&key_path, serde_json::to_vec_pretty(&key_json).unwrap()).unwrap();

    let mut keys = serde_json::Map::new();
    keys.insert(
        k.key_id.clone(),
        serde_json::json!({ "publisher": "alice", "public_key": k.public_base64() }),
    );
    let trust_json = serde_json::json!({ "version": 1, "keys": keys });
    fs::write(
        root.join("trusted-keys.json"),
        serde_json::to_vec_pretty(&trust_json).unwrap(),
    )
    .unwrap();

    let signed = cli(&[
        "ext-sign",
        ext.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
        "--include",
        ext_dir.join("dep.dll").to_str().unwrap(),
    ]);
    assert!(signed.status.success(), "{}", text(&signed.stderr));
    let stdout = text(&signed.stdout);
    assert!(stdout.contains(SIG_FORMAT_V2), "{stdout}");
    assert!(stdout.contains("文件：demo.dll"), "{stdout}");
    assert!(stdout.contains("文件：dep.dll"), "{stdout}");

    let json = sig_json(&ext);
    assert_eq!(json["format"], SIG_FORMAT_V2);
    let files: Vec<&str> = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, vec!["demo.dll", "dep.dll"]);

    let ok = cli(&[
        "ext-verify",
        ext.to_str().unwrap(),
        "--root",
        root.to_str().unwrap(),
    ]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    let stdout = text(&ok.stdout);
    assert!(stdout.contains("签名有效"), "{stdout}");
    assert!(stdout.contains(SIG_FORMAT_V2), "{stdout}");

    // 依赖被篡改后整体验签失败。
    fs::write(ext_dir.join("dep.dll"), b"dep-bytes-tampered").unwrap();
    let bad = cli(&[
        "ext-verify",
        ext.to_str().unwrap(),
        "--root",
        root.to_str().unwrap(),
    ]);
    assert!(!bad.status.success());
    assert!(
        text(&bad.stderr).contains("扩展依赖与签名不一致"),
        "{}",
        text(&bad.stderr)
    );

    // 不带 --include 时仍生成 v1。
    let v1_ext = ext_dir.join("v1.dll");
    let signed_v1 = cli(&[
        "ext-sign",
        v1_ext.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
    ]);
    assert!(signed_v1.status.success(), "{}", text(&signed_v1.stderr));
    assert!(text(&signed_v1.stdout).contains(SIG_FORMAT));
    let json_v1 = sig_json(&v1_ext);
    assert_eq!(json_v1["format"], SIG_FORMAT);
    assert!(json_v1.get("files").is_none());

    let _ = fs::remove_dir_all(&root);
}
