//! v2 签名（含旁加载依赖）与封存目录的端到端测试。

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use nebula::security::extsign::{
    file_sha256, seal_extension, sign_file, sign_files, verify_file, ExtensionSignature, KeyPair,
    TrustStore, VerifiedExtension, SIG_FORMAT, SIG_FORMAT_V2,
};

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nebula-ext-deps-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn key(seed: u8, publisher: &str) -> KeyPair {
    KeyPair::from_seed(publisher, &[seed; 32]).unwrap()
}

/// 只信任给定密钥的 TrustStore。
fn trust_of(keys: &[&KeyPair]) -> TrustStore {
    let mut store = TrustStore::default();
    for k in keys {
        store.keys.insert(k.key_id.clone(), k.trusted());
    }
    store
}

fn write_sig(ext: &Path, sig: &ExtensionSignature) -> PathBuf {
    nebula::security::extsign::write_signature(ext, sig, true).unwrap()
}

fn sig_json(ext: &Path) -> serde_json::Value {
    let text = fs::read_to_string(nebula::security::extsign::signature_path(ext)).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

#[test]
fn v2_signature_covers_main_and_dependencies() {
    let root = temp_dir("v2-ok");
    fs::write(root.join("demo.dll"), b"MZ-demo-extension").unwrap();
    fs::write(root.join("dep_a.dll"), b"dep-a-bytes").unwrap();
    fs::write(root.join("dep_b.dll"), b"dep-b-bytes").unwrap();
    let ext = root.join("demo.dll");
    let k = key(11, "alice");
    let trust = trust_of(&[&k]);

    let sig = sign_files(&ext, &[root.join("dep_b.dll"), root.join("dep_a.dll")], &k).unwrap();
    assert_eq!(sig.version(), 2);
    let paths: Vec<&str> = sig.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["demo.dll", "dep_a.dll", "dep_b.dll"]);
    assert!(sig.files.iter().any(|f| f.path == "demo.dll"));
    assert_eq!(sig.sha256, file_sha256(&ext).unwrap());

    let sig_path = write_sig(&ext, &sig);
    assert!(sig_path.is_file());
    let json = sig_json(&ext);
    assert_eq!(json["format"], SIG_FORMAT_V2);
    assert_eq!(json["files"].as_array().unwrap().len(), 3);

    let verified = verify_file(&ext, &trust, None).unwrap();
    assert!(!verified.unsigned);
    assert_eq!(verified.files.len(), 3);
    assert_eq!(verified.sha256, sig.sha256);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v2_rejects_tampered_dependency() {
    let root = temp_dir("v2-tamper");
    fs::write(root.join("demo.dll"), b"MZ-demo-extension").unwrap();
    fs::write(root.join("dep.dll"), b"dep-bytes").unwrap();
    let ext = root.join("demo.dll");
    let k = key(12, "alice");
    let trust = trust_of(&[&k]);
    let sig = sign_files(&ext, &[root.join("dep.dll")], &k).unwrap();
    write_sig(&ext, &sig);

    // 未列文件被改动不影响验签。
    fs::write(root.join("stray.dll"), b"stray").unwrap();
    assert!(verify_file(&ext, &trust, None).is_ok());

    fs::write(root.join("dep.dll"), b"dep-bytes-tampered").unwrap();
    let err = verify_file(&ext, &trust, None).unwrap_err();
    assert!(err.contains("扩展依赖与签名不一致"), "{err}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v2_rejects_missing_dependency() {
    let root = temp_dir("v2-missing");
    fs::write(root.join("demo.dll"), b"MZ-demo-extension").unwrap();
    fs::write(root.join("dep.dll"), b"dep-bytes").unwrap();
    let ext = root.join("demo.dll");
    let k = key(13, "alice");
    let trust = trust_of(&[&k]);
    let sig = sign_files(&ext, &[root.join("dep.dll")], &k).unwrap();
    write_sig(&ext, &sig);

    fs::remove_file(root.join("dep.dll")).unwrap();
    // 受限环境会虚拟化删除（文件仍在），无法制造“依赖缺失”，此时跳过断言。
    if !common::deletes_are_virtualized() {
        let err = verify_file(&ext, &trust, None).unwrap_err();
        assert!(err.contains("扩展依赖缺失"), "{err}");

        // 主文件缺失时也不能通过（读哈希阶段报错）。
        fs::remove_file(&ext).unwrap();
        assert!(verify_file(&ext, &trust, None).is_err());
    } else {
        eprintln!("[测试跳过] 当前环境的删除被系统虚拟化，跳过依赖缺失断言");
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v1_signature_still_verifies() {
    let root = temp_dir("v1-compat");
    fs::write(root.join("old.dll"), b"old-extension").unwrap();
    let ext = root.join("old.dll");
    let k = key(14, "bob");
    let trust = trust_of(&[&k]);

    let sig = sign_file(&ext, &k).unwrap();
    assert_eq!(sig.version(), 1);
    assert!(sig.files.is_empty());
    write_sig(&ext, &sig);
    let json = sig_json(&ext);
    assert_eq!(json["format"], SIG_FORMAT);
    assert!(json.get("files").is_none());

    // v1 只覆盖主文件：同目录的其它文件不影响验签。
    fs::write(root.join("extra.dll"), b"extra").unwrap();
    let verified = verify_file(&ext, &trust, None).unwrap();
    assert!(verified.files.is_empty());
    assert_eq!(verified.sha256, sig.sha256);

    fs::write(&ext, b"old-extension-tampered").unwrap();
    let err = verify_file(&ext, &trust, None).unwrap_err();
    assert!(err.contains("扩展内容与签名不一致"), "{err}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn seal_copies_only_signed_files() {
    let root = temp_dir("seal");
    let src = root.join("扩展");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("demo.dll"), b"MZ-demo-extension").unwrap();
    fs::write(src.join("listed.dll"), b"listed-dep").unwrap();
    fs::write(src.join("unlisted.dll"), b"unlisted-dep").unwrap();
    let ext = src.join("demo.dll");
    let k = key(15, "carol");
    let trust = trust_of(&[&k]);
    let sig = sign_files(&ext, &[src.join("listed.dll")], &k).unwrap();
    write_sig(&ext, &sig);
    let verified = verify_file(&ext, &trust, None).unwrap();

    let seal_root = root.join("seal-root");
    let sealed = seal_extension(&ext, &verified, &seal_root).unwrap();
    assert!(sealed.is_file());
    let hex = verified.sha256.strip_prefix("sha256:").unwrap();
    let dir = seal_root.join(&hex[..2]).join(hex);
    assert_eq!(sealed, dir.join("demo.dll"));
    assert_eq!(names_in(&dir), vec!["demo.dll", "listed.dll"]);
    assert_eq!(
        file_sha256(&sealed).unwrap(),
        verified.sha256,
        "封存主文件哈希应与签名一致"
    );
    assert_eq!(
        file_sha256(&dir.join("listed.dll")).unwrap(),
        file_sha256(&src.join("listed.dll")).unwrap()
    );

    // 重复封存复用已有目录，不报错也不改变内容。
    let again = seal_extension(&ext, &verified, &seal_root).unwrap();
    assert_eq!(again, sealed);
    assert_eq!(names_in(&dir), vec!["demo.dll", "listed.dll"]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&sealed).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "封存文件应为 0600");
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "封存目录应为 0700");
    }

    // 未签名（EXT_ALLOW_UNSIGNED 放行）不封存。
    let unsigned = VerifiedExtension {
        publisher: String::new(),
        key_id: String::new(),
        sha256: verified.sha256.clone(),
        unsigned: true,
        files: Vec::new(),
    };
    let err = seal_extension(&ext, &unsigned, &seal_root).unwrap_err();
    assert!(err.contains("未签名扩展不封存"), "{err}");

    // v1 签名没有文件列表，只封存主文件（同目录的其它文件不进封存目录）。
    let single = src.join("old.dll");
    fs::write(&single, b"old-single-file").unwrap();
    let v1 = sign_file(&single, &k).unwrap();
    write_sig(&single, &v1);
    let verified_v1 = verify_file(&single, &trust, None).unwrap();
    let sealed_v1 = seal_extension(&single, &verified_v1, &seal_root).unwrap();
    let hex_v1 = verified_v1.sha256.strip_prefix("sha256:").unwrap();
    let dir_v1 = seal_root.join(&hex_v1[..2]).join(hex_v1);
    assert_eq!(names_in(&dir_v1), vec!["old.dll"]);
    assert_eq!(sealed_v1, dir_v1.join("old.dll"));
    assert_eq!(
        file_sha256(&sealed_v1).unwrap(),
        file_sha256(&single).unwrap()
    );

    let _ = fs::remove_dir_all(&root);
}
