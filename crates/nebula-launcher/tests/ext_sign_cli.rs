use std::fs;
use std::path::PathBuf;
use std::process::Command;

use nebula::security::extsign::KeyPair;

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nebula-ext-cli-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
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
fn sign_verify_and_tamper_through_cli() {
    let root = temp_dir("roundtrip");
    let lib_dir = root.join("alice").join("demo");
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    let ext = ext_dir.join("demo.dll");
    fs::write(&ext, b"extension-bytes").unwrap();

    let key = KeyPair::from_seed("alice", &[7u8; 32]).unwrap();
    let key_path = root.join("alice.key.json");
    let key_json = serde_json::json!({
        "version": 1,
        "publisher": "alice",
        "key_id": key.key_id.clone(),
        "public_key": key.public_base64(),
        // base64 of 32 bytes 0x07, matching KeyPair::from_seed above.
        "private_key": "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
    });
    fs::write(&key_path, serde_json::to_vec_pretty(&key_json).unwrap()).unwrap();

    let signed = cli(&[
        "ext-sign",
        ext.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
    ]);
    assert!(signed.status.success(), "{}", text(&signed.stderr));
    assert!(ext_dir.join("demo.dll.sig").is_file());

    let unknown = cli(&[
        "ext-verify",
        ext.to_str().unwrap(),
        "--root",
        root.to_str().unwrap(),
    ]);
    assert!(!unknown.status.success());
    assert!(
        text(&unknown.stderr).contains("不受信任"),
        "{}",
        text(&unknown.stderr)
    );

    let mut keys = serde_json::Map::new();
    keys.insert(
        key.key_id.clone(),
        serde_json::json!({
            "publisher": "alice",
            "public_key": key.public_base64(),
        }),
    );
    let trust = serde_json::json!({
        "version": 1,
        "keys": keys,
    });

    // 安装包目录内的 trusted-keys.json 不能作为信任根。
    fs::write(
        lib_dir.join("trusted-keys.json"),
        serde_json::to_vec_pretty(&trust).unwrap(),
    )
    .unwrap();
    let package_trust = cli(&["ext-verify", ext.to_str().unwrap()]);
    assert!(!package_trust.status.success());
    assert!(
        text(&package_trust.stderr).contains("不受信任"),
        "{}",
        text(&package_trust.stderr)
    );

    fs::write(
        root.join("trusted-keys.json"),
        serde_json::to_vec_pretty(&trust).unwrap(),
    )
    .unwrap();

    // 不传 --root 时从库目录向上找到库根信任文件。
    let ok = cli(&["ext-verify", ext.to_str().unwrap()]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    assert!(text(&ok.stdout).contains("签名有效"));

    fs::write(&ext, b"tampered").unwrap();
    let tampered = cli(&[
        "ext-verify",
        ext.to_str().unwrap(),
        "--root",
        root.to_str().unwrap(),
    ]);
    assert!(!tampered.status.success());
    assert!(
        text(&tampered.stderr).contains("内容与签名不一致"),
        "{}",
        text(&tampered.stderr)
    );

    // 重新签名的默认行为是拒绝覆盖已有旁签。
    let again = cli(&[
        "ext-sign",
        ext.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
    ]);
    assert!(!again.status.success());
    assert!(
        text(&again.stderr).contains("已存在"),
        "{}",
        text(&again.stderr)
    );

    let forced = cli(&[
        "ext-sign",
        ext.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
        "--force",
    ]);
    assert!(forced.status.success(), "{}", text(&forced.stderr));
    let resigned = cli(&[
        "ext-verify",
        ext.to_str().unwrap(),
        "--root",
        root.to_str().unwrap(),
    ]);
    assert!(resigned.status.success(), "{}", text(&resigned.stderr));

    let _ = fs::remove_dir_all(&root);
}
